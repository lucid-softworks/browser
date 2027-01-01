//! Per-fragment depth and stencil tests. The context owns the comparison
//! state. Image storage owns the samples, including when shared across FBOs.
use super::*;

#[derive(Clone, Copy)]
struct Face {
    func: i32,
    reference: i32,
    mask: u32,
    write: u32,
    ops: [i32; 3],
}
impl Default for Face {
    fn default() -> Self {
        Self {
            func: ALWAYS,
            reference: 0,
            mask: u32::MAX,
            write: u32::MAX,
            ops: [KEEP; 3],
        }
    }
}
#[derive(Clone, Copy)]
pub(in super::super) struct Tests {
    pub(in super::super) clockwise: bool,
    pub(in super::super) color_mask: [bool; 4],
    pub(in super::super) cull: bool,
    cull_mode: i32,
    pub(in super::super) offset_enabled: bool,
    pub(in super::super) dither: bool,
    pub(in super::super) alpha_coverage: bool,
    pub(in super::super) coverage_enabled: bool,
    pub(in super::super) coverage: f32,
    pub(in super::super) invert: bool,
    pub(in super::super) offset: [f32; 2],
    pub(super) hints: [i32; 2],
    pub(super) line_width: f32,
    pub(in super::super) range: [f32; 2],
    pub(in super::super) stencil: bool,
    pub(in super::super) clear: i32,
    faces: [Face; 2],
    depth_func: i32,
    depth_write: bool,
}
impl Default for Tests {
    fn default() -> Self {
        Self {
            clockwise: false,
            color_mask: [true; 4],
            cull: false,
            cull_mode: BACK,
            offset_enabled: false,
            dither: true,
            alpha_coverage: false,
            coverage_enabled: false,
            coverage: 1.,
            invert: false,
            offset: [0.; 2],
            hints: [0x1100; 2],
            line_width: 1.,
            range: [0., 1.],
            stencil: false,
            clear: 0,
            faces: [Face::default(); 2],
            depth_func: LESS,
            depth_write: true,
        }
    }
}
impl Tests {
    pub(in super::super) fn writes_nearer_depth(self) -> bool {
        self.depth_func == LESS && self.depth_write
    }

    pub(in super::super) fn culled(self, back: bool) -> bool {
        self.cull && (self.cull_mode == FRONT_AND_BACK || (self.cull_mode == BACK) == back)
    }
    pub(in super::super) fn map_depth(self, z: f32) -> f32 {
        self.range[0] + (self.range[1] - self.range[0]) * (z + 1.) * 0.5
    }
    pub(super) fn parameter(self, key: i32) -> Option<Value> {
        let [f, b] = self.faces;
        Some(match key {
            STENCIL_TEST => Bool(self.stencil),
            CULL_FACE => Bool(self.cull),
            0x8037 => Bool(self.offset_enabled),
            0x8038 => Num(self.offset[0].into()),
            0x2a00 => Num(self.offset[1].into()),
            0x0bd0 => Bool(self.dither),
            0x809e => Bool(self.alpha_coverage),
            0x80a0 => Bool(self.coverage_enabled),
            0x80aa => Num(self.coverage.into()),
            0x80ab => Bool(self.invert),
            0x8192 => Num(self.hints[0].into()),
            0x8b8b => Num(self.hints[1].into()),
            0xb21 => Num(self.line_width.into()),
            CULL_FACE_MODE => Num(self.cull_mode.into()),
            STENCIL_CLEAR_VALUE => Num(self.clear.into()),
            DEPTH_WRITEMASK => Bool(self.depth_write),
            DEPTH_FUNC => Num(self.depth_func.into()),
            FRONT_FACE => Num(if self.clockwise { CW } else { CCW } as f64),
            STENCIL_FUNC => Num(f.func.into()),
            STENCIL_BACK_FUNC => Num(b.func.into()),
            STENCIL_REF => Num(f.reference.into()),
            STENCIL_BACK_REF => Num(b.reference.into()),
            STENCIL_VALUE_MASK => Num(f.mask.into()),
            STENCIL_BACK_VALUE_MASK => Num(b.mask.into()),
            STENCIL_WRITEMASK => Num(f.write.into()),
            STENCIL_BACK_WRITEMASK => Num(b.write.into()),
            STENCIL_FAIL => Num(f.ops[0].into()),
            STENCIL_BACK_FAIL => Num(b.ops[0].into()),
            STENCIL_PASS_DEPTH_FAIL => Num(f.ops[1].into()),
            STENCIL_BACK_PASS_DEPTH_FAIL => Num(b.ops[1].into()),
            STENCIL_PASS_DEPTH_PASS => Num(f.ops[2].into()),
            STENCIL_BACK_PASS_DEPTH_PASS => Num(b.ops[2].into()),
            _ => return None,
        })
    }
    pub(in super::super) fn compatible_faces(&self) -> bool {
        let [a, b] = self.faces;
        let effective = |f: Face| (f.write & 255, f.mask & 255, f.reference.clamp(0, 255));
        !self.stencil || effective(a) == effective(b)
    }
}
impl Gl {
    pub(super) fn test_state(&mut self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        let separate = op.ends_with("Separate");
        let face = if separate {
            int(ctx.coerce_number(arg(args, 0))?)
        } else {
            FRONT_AND_BACK
        };
        if !matches!(face, FRONT_AND_BACK | FRONT | BACK) {
            return self.fail(INVALID_ENUM);
        }
        let args = &args[usize::from(separate)..];
        let tests = &mut self.surface.tests;
        if op == "depthMask" {
            tests.depth_write = arg(args, 0).boolean_value(ctx);
            return Ok(Undefined);
        }
        if op == "depthRange" {
            let [near, far] = values(ctx, args)?;
            if near > far {
                return self.fail(INVALID_OPERATION);
            }
            tests.range = [near, far].map(|x| x.clamp(0., 1.) as f32);
            return Ok(Undefined);
        }
        let mut inputs = [0; 3];
        let count = if matches!(
            op,
            "stencilOp" | "stencilOpSeparate" | "stencilFunc" | "stencilFuncSeparate"
        ) {
            3
        } else {
            1
        };
        for (out, v) in inputs.iter_mut().take(count).zip(args) {
            *out = int(ctx.coerce_number(v)?)
        }
        let [a, b, c] = inputs;
        match op {
            "depthFunc" if (NEVER..=ALWAYS).contains(&a) => tests.depth_func = a,
            "cullFace" if matches!(a, FRONT | BACK | FRONT_AND_BACK) => tests.cull_mode = a,
            "frontFace" if matches!(a, CW | CCW) => tests.clockwise = a == CW,
            "clearStencil" => tests.clear = a,
            _ => {
                for (index, f) in tests.faces.iter_mut().enumerate() {
                    if face == FRONT && index == 1 || face == BACK && index == 0 {
                        continue;
                    }
                    match op {
                        "stencilMask" | "stencilMaskSeparate" => f.write = a as u32,
                        "stencilFunc" | "stencilFuncSeparate" if (NEVER..=ALWAYS).contains(&a) => {
                            f.func = a;
                            f.reference = b.clamp(0, 255);
                            f.mask = c as u32;
                        }
                        "stencilOp" | "stencilOpSeparate"
                            if inputs.iter().all(|&x| {
                                matches!(
                                    x,
                                    KEEP | ZERO
                                        | REPLACE
                                        | INCR
                                        | DECR
                                        | INVERT
                                        | INCR_WRAP
                                        | DECR_WRAP
                                )
                            }) =>
                        {
                            f.ops = inputs
                        }
                        _ => return self.fail(INVALID_ENUM),
                    }
                }
            }
        }
        Ok(Undefined)
    }
}

#[derive(Default, Clone)]
pub(in super::super) struct Planes {
    pub(super) size: [usize; 2],
    pub(super) depth: Vec<f32>,
    pub(super) stencil: Vec<u8>,
    pub(in super::super) bits: [i32; 2],
}
pub(super) fn compare<T: PartialOrd>(func: i32, a: T, b: T) -> bool {
    match func {
        NEVER => false,
        LESS => a < b,
        EQUAL => a == b,
        LEQUAL => a <= b,
        GREATER => a > b,
        NOTEQUAL => a != b,
        GEQUAL => a >= b,
        _ => true,
    }
}
impl Planes {
    pub(in super::super) fn depth_at(&self, i: usize) -> f32 {
        self.depth[i]
    }

    pub(in super::super) fn new(size: [usize; 2], d: i32, s: i32) -> Self {
        let count = size[0] * size[1];
        Self {
            size,
            depth: vec![1.; if d > 0 { count } else { 0 }],
            stencil: vec![0; if s > 0 { count } else { 0 }],
            bits: [d, s],
        }
    }
    pub(in super::super) fn resolution(&self) -> f32 {
        if self.bits[0] >= 32 {
            f32::EPSILON
        } else {
            1. / ((1u32 << self.bits[0].max(1)) - 1) as f32
        }
    }
    pub(super) fn quantize(&self, z: f32) -> f32 {
        let z = z.clamp(0., 1.);
        match self.bits[0] {
            16 => (z * 65535.).round() / 65535.,
            24 => (z * 16777215.).round() / 16777215.,
            _ => z,
        }
    }
    pub(in super::super) fn clear(
        &mut self,
        x: i32,
        y: i32,
        d: Option<f32>,
        s: Option<i32>,
        state: Tests,
    ) {
        let i = y as usize * self.size[0] + x as usize;
        if let Some(z) = d.filter(|_| state.depth_write && !self.depth.is_empty()) {
            self.depth[i] = self.quantize(z)
        }
        if let Some(val) = s.filter(|_| !self.stencil.is_empty()) {
            let mask = state.faces[0].write as u8;
            self.stencil[i] = (self.stencil[i] & !mask) | (val as u8 & mask);
        }
    }
    pub(in super::super) fn test(
        &mut self,
        [x, y]: [i32; 2],
        z: f32,
        back: bool,
        state: Tests,
        depth: bool,
    ) -> bool {
        let i = y as usize * self.size[0] + x as usize;
        let depth = depth && !self.depth.is_empty();
        let z = self.quantize(z);
        let depth_pass = !depth || compare(state.depth_func, z, self.depth[i]);
        if state.stencil && !self.stencil.is_empty() {
            let f = state.faces[usize::from(back)];
            let old = self.stencil[i];
            let mask = f.mask as u8;
            let stencil_pass = compare(f.func, f.reference as u8 & mask, old & mask);
            let op = f.ops[if !stencil_pass {
                0
            } else if !depth_pass {
                1
            } else {
                2
            }];
            let new = match op {
                ZERO => 0,
                REPLACE => f.reference as u8,
                INCR => old.saturating_add(1),
                DECR => old.saturating_sub(1),
                INVERT => !old,
                INCR_WRAP => old.wrapping_add(1),
                DECR_WRAP => old.wrapping_sub(1),
                _ => old,
            };
            self.stencil[i] = (old & !(f.write as u8)) | (new & f.write as u8);
            if !stencil_pass {
                return false;
            }
        }
        if depth_pass && depth && state.depth_write {
            self.depth[i] = z
        }
        depth_pass
    }
}
