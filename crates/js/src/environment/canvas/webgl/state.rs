use super::*;
#[derive(Clone, Copy)]
pub(super) struct Stencil {
    pub func: i32,
    pub reference: i32,
    pub read: i32,
    pub write: i32,
    pub ops: [i32; 3],
}
impl Default for Stencil {
    fn default() -> Self {
        Self {
            func: ALWAYS,
            reference: 0,
            read: -1,
            write: -1,
            ops: [KEEP; 3],
        }
    }
}
pub(super) struct State {
    pub line_width: f32,
    pub stencil: [Stencil; 2],
    pub clear_stencil: i32,
    offset: [f32; 2],
    sample: f32,
    invert: bool,
    hint: i32,
    enabled: std::collections::HashSet<i32>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            line_width: 1.,
            stencil: [Stencil::default(); 2],
            clear_stencil: 0,
            offset: [0.; 2],
            sample: 1.,
            invert: false,
            hint: DONT_CARE,
            enabled: [DITHER].into(),
        }
    }
}
impl State {
    pub(super) fn polygon_offset(&self) -> Option<[f32; 2]> {
        self.enabled
            .contains(&POLYGON_OFFSET_FILL)
            .then_some(self.offset)
    }
}
impl Gl {
    pub(super) fn state_parameter(&mut self, ctx: &mut Ctx, key: i32) -> Js {
        let s = &self.surface;
        let t = &self.textures;
        let st = &self.state;
        let [a, b] = st.stencil;
        let n = match key {
            MAX_TEXTURE_SIZE | MAX_CUBE_MAP_TEXTURE_SIZE | MAX_RENDERBUFFER_SIZE => 4096,
            MAX_COMBINED_TEXTURE_IMAGE_UNITS
            | MAX_TEXTURE_IMAGE_UNITS
            | MAX_VERTEX_TEXTURE_IMAGE_UNITS
            | MAX_VARYING_VECTORS => 8,
            MAX_VERTEX_UNIFORM_VECTORS | MAX_FRAGMENT_UNIFORM_VECTORS => 128,
            MAX_VIEWPORT_DIMS => return typed(ctx, "Int32Array", [4096., 4096.]),
            ALIASED_POINT_SIZE_RANGE => return typed(ctx, "Float32Array", [1., 64.]),
            ALIASED_LINE_WIDTH_RANGE => return typed(ctx, "Float32Array", [1., 1.]),
            COMPRESSED_TEXTURE_FORMATS => return typed(ctx, "Uint32Array", []),
            ACTIVE_TEXTURE => TEXTURE0 + t.active as i32,
            TEXTURE_BINDING_2D | TEXTURE_BINDING_CUBE_MAP => {
                return Ok(t
                    .pool
                    .object(t.units[t.active][usize::from(key == TEXTURE_BINDING_CUBE_MAP)]))
            }
            CURRENT_PROGRAM => return Ok(self.programs.object(self.current)),
            ARRAY_BUFFER_BINDING => return Ok(self.buffers.object(self.array)),
            ELEMENT_ARRAY_BUFFER_BINDING => return Ok(self.buffers.object(self.element)),
            FRAMEBUFFER_BINDING => return Ok(self.frames.fb.object(self.frames.current)),
            RENDERBUFFER_BINDING => return Ok(self.frames.rb.object(self.frames.render)),
            PACK_ALIGNMENT => t.pack,
            UNPACK_ALIGNMENT => t.unpack,
            UNPACK_COLORSPACE_CONVERSION_WEBGL => t.colorspace,
            UNPACK_FLIP_Y_WEBGL => return Ok(Bool(t.flip)),
            UNPACK_PREMULTIPLY_ALPHA_WEBGL => return Ok(Bool(t.premultiply)),
            BLEND_SRC_RGB => s.factors[0],
            BLEND_DST_RGB => s.factors[1],
            BLEND_SRC_ALPHA => s.factors[2],
            BLEND_DST_ALPHA => s.factors[3],
            BLEND_EQUATION => s.equation[0],
            BLEND_EQUATION_ALPHA => s.equation[1],
            BLEND_COLOR => return typed(ctx, "Float32Array", s.constant.map(f64::from)),
            COLOR_CLEAR_VALUE => return typed(ctx, "Float32Array", s.clear_color.map(f64::from)),
            COLOR_WRITEMASK => return Ok(ctx.make_array(s.mask.map(Bool).into())),
            DEPTH_RANGE => return typed(ctx, "Float32Array", s.depth_range.map(f64::from)),
            DEPTH_CLEAR_VALUE => return Ok(Num(s.clear_depth.into())),
            DEPTH_WRITEMASK => return Ok(Bool(s.depth_mask)),
            DEPTH_FUNC => s.depth_func,
            LINE_WIDTH => return Ok(Num(st.line_width.into())),
            CULL_FACE_MODE => s.cull_face,
            FRONT_FACE => s.winding,
            SAMPLE_BUFFERS | SAMPLES => 0,
            SUBPIXEL_BITS => 4,
            IMPLEMENTATION_COLOR_READ_TYPE => UNSIGNED_BYTE,
            IMPLEMENTATION_COLOR_READ_FORMAT => RGBA,
            SAMPLE_COVERAGE_VALUE => return Ok(Num(st.sample.into())),
            SAMPLE_COVERAGE_INVERT => return Ok(Bool(st.invert)),
            POLYGON_OFFSET_FACTOR => return Ok(Num(st.offset[0].into())),
            POLYGON_OFFSET_UNITS => return Ok(Num(st.offset[1].into())),
            GENERATE_MIPMAP_HINT => st.hint,
            STENCIL_CLEAR_VALUE => st.clear_stencil,
            STENCIL_FUNC => a.func,
            STENCIL_BACK_FUNC => b.func,
            STENCIL_REF => a.reference,
            STENCIL_BACK_REF => b.reference,
            STENCIL_VALUE_MASK => a.read,
            STENCIL_BACK_VALUE_MASK => b.read,
            STENCIL_WRITEMASK => a.write,
            STENCIL_BACK_WRITEMASK => b.write,
            STENCIL_FAIL => a.ops[0],
            STENCIL_PASS_DEPTH_FAIL => a.ops[1],
            STENCIL_PASS_DEPTH_PASS => a.ops[2],
            STENCIL_BACK_FAIL => b.ops[0],
            STENCIL_BACK_PASS_DEPTH_FAIL => b.ops[1],
            STENCIL_BACK_PASS_DEPTH_PASS => b.ops[2],
            BLEND
            | CULL_FACE
            | DEPTH_TEST
            | SCISSOR_TEST
            | STENCIL_TEST
            | POLYGON_OFFSET_FILL
            | DITHER
            | SAMPLE_COVERAGE
            | SAMPLE_ALPHA_TO_COVERAGE => return Ok(Bool(st.enabled.contains(&key))),
            _ => {
                self.fail(INVALID_ENUM)?;
                return Ok(Null);
            }
        };
        Ok(Num(n.into()))
    }
    pub(super) fn state_call(&mut self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        let n = |ctx: &mut Ctx, i| ctx.coerce_number(arg(args, i)).map(int);
        let s = &mut self.surface;
        let st = &mut self.state;
        match op {
            "flush" | "finish" => (),
            "enable" | "disable" | "isEnabled" => {
                let cap = n(ctx, 0)?;
                let on = op == "enable";
                if !matches!(
                    cap,
                    BLEND
                        | CULL_FACE
                        | DEPTH_TEST
                        | SCISSOR_TEST
                        | STENCIL_TEST
                        | POLYGON_OFFSET_FILL
                        | DITHER
                        | SAMPLE_COVERAGE
                        | SAMPLE_ALPHA_TO_COVERAGE
                ) {
                    self.fail(INVALID_ENUM)?;
                    return Ok(if op == "isEnabled" {
                        Bool(false)
                    } else {
                        Undefined
                    });
                }
                if op == "isEnabled" {
                    return Ok(Bool(st.enabled.contains(&cap)));
                }
                if on {
                    st.enabled.insert(cap);
                } else {
                    st.enabled.remove(&cap);
                }
                match cap {
                    BLEND => s.blend = on,
                    CULL_FACE => s.cull = on,
                    DEPTH_TEST => s.depth_test = on,
                    STENCIL_TEST => s.stencil_test = on,
                    SCISSOR_TEST => s.scissor = on.then_some(self.scissor),
                    _ => (),
                }
            }
            "blendColor" => s.constant = values(ctx, args)?.map(|x| x.clamp(0., 1.) as f32),
            "blendFunc" | "blendFuncSeparate" => {
                let [a, b] = values(ctx, args)?.map(int);
                let f = if op == "blendFunc" {
                    [a, b, a, b]
                } else {
                    values(ctx, args)?.map(int)
                };
                if f.iter().enumerate().any(|(j,&v)|!matches!(v,ONE|ZERO|SRC_COLOR..=ONE_MINUS_DST_COLOR|CONSTANT_COLOR..=ONE_MINUS_CONSTANT_ALPHA)&&!(j%2==0&&v==SRC_ALPHA_SATURATE)){return self.fail(INVALID_ENUM)}
                if matches!(a, CONSTANT_COLOR | ONE_MINUS_CONSTANT_COLOR)
                    && matches!(b, CONSTANT_ALPHA | ONE_MINUS_CONSTANT_ALPHA)
                    || matches!(b, CONSTANT_COLOR | ONE_MINUS_CONSTANT_COLOR)
                        && matches!(a, CONSTANT_ALPHA | ONE_MINUS_CONSTANT_ALPHA)
                {
                    return self.fail(INVALID_OPERATION);
                }
                s.factors = f
            }
            "blendEquation" | "blendEquationSeparate" => {
                let f = if op == "blendEquation" {
                    [n(ctx, 0)?; 2]
                } else {
                    values(ctx, args)?.map(int)
                };
                if f.iter()
                    .any(|&x| !matches!(x, FUNC_ADD | FUNC_SUBTRACT | FUNC_REVERSE_SUBTRACT))
                {
                    return self.fail(INVALID_ENUM);
                }
                s.equation = f
            }
            "colorMask" => s.mask = std::array::from_fn(|j| args[j].boolean_value(ctx)),
            "depthMask" => s.depth_mask = args[0].boolean_value(ctx),
            "depthFunc" => {
                let v = n(ctx, 0)?;
                if !(NEVER..=ALWAYS).contains(&v) {
                    return self.fail(INVALID_ENUM);
                }
                s.depth_func = v
            }
            "depthRange" => {
                let [a, b] = values(ctx, args)?;
                if a > b {
                    return self.fail(INVALID_OPERATION);
                }
                s.depth_range = [a, b].map(|v| v.clamp(0., 1.) as f32)
            }
            "frontFace" => {
                let v = n(ctx, 0)?;
                if !matches!(v, CW | CCW) {
                    return self.fail(INVALID_ENUM);
                }
                s.winding = v
            }
            "cullFace" => {
                let v = n(ctx, 0)?;
                if !matches!(v, FRONT | BACK | FRONT_AND_BACK) {
                    return self.fail(INVALID_ENUM);
                }
                s.cull_face = v
            }
            "lineWidth" => {
                let v = ctx.coerce_number(&args[0])? as f32;
                if v <= 0. || v.is_nan() {
                    return self.fail(INVALID_VALUE);
                }
                st.line_width = v
            }
            "polygonOffset" => st.offset = values(ctx, args)?.map(|v| v as f32),
            "sampleCoverage" => {
                st.sample = ctx.coerce_number(&args[0])?.clamp(0., 1.) as f32;
                st.invert = args[1].boolean_value(ctx)
            }
            "hint" => {
                let v = n(ctx, 1)?;
                if n(ctx, 0)? != GENERATE_MIPMAP_HINT || !matches!(v, FASTEST | NICEST | DONT_CARE)
                {
                    return self.fail(INVALID_ENUM);
                }
                st.hint = v
            }
            "clearStencil" => st.clear_stencil = n(ctx, 0)?,
            op if op.starts_with("stencil") => {
                let k = usize::from(op.ends_with("Separate"));
                let face = if k == 1 { n(ctx, 0)? } else { FRONT_AND_BACK };
                if !matches!(face, FRONT | BACK | FRONT_AND_BACK) {
                    return self.fail(INVALID_ENUM);
                }
                let mut next = st.stencil;
                for (i, v) in next.iter_mut().enumerate() {
                    if face == [BACK, FRONT][i] {
                        continue;
                    }
                    if op.starts_with("stencilMask") {
                        v.write = n(ctx, k)?
                    } else if op.starts_with("stencilFunc") {
                        v.func = n(ctx, k)?;
                        if !(NEVER..=ALWAYS).contains(&v.func) {
                            return self.fail(INVALID_ENUM);
                        }
                        v.reference = n(ctx, k + 1)?.clamp(0, 255);
                        v.read = n(ctx, k + 2)?;
                    } else {
                        v.ops = values(ctx, &args[k..])?.map(int);
                        if v.ops.iter().any(|&v| {
                            !matches!(
                                v,
                                KEEP | REPLACE
                                    | ZERO
                                    | INCR
                                    | DECR
                                    | INVERT
                                    | INCR_WRAP
                                    | DECR_WRAP
                            )
                        }) {
                            return self.fail(INVALID_ENUM);
                        }
                    }
                }
                st.stencil = next;
            }
            "getShaderPrecisionFormat" => {
                let p = n(ctx, 1)?;
                if !matches!(n(ctx, 0)?, VERTEX_SHADER | FRAGMENT_SHADER)
                    || !(LOW_FLOAT..=HIGH_INT).contains(&p)
                {
                    self.fail(INVALID_ENUM)?;
                    return Ok(Null);
                }
                let o = instance(ctx, "WebGLShaderPrecisionFormat")?;
                let [lo, hi, bits] = if p <= HIGH_FLOAT {
                    [127., 127., 23.]
                } else {
                    [31., 30., 0.]
                };
                for (key, v) in [("rangeMin", lo), ("rangeMax", hi), ("precision", bits)] {
                    readonly(ctx, &o, key, Num(v))?
                }
                return Ok(o);
            }
            "getVertexAttrib" | "getVertexAttribOffset" => {
                let i = n(ctx, 0)? as usize;
                let Some(a) = self.attrs.get(i) else {
                    return self.reject(op, INVALID_VALUE);
                };
                let key = n(ctx, 1)?;
                if op == "getVertexAttribOffset" {
                    if key != VERTEX_ATTRIB_ARRAY_POINTER {
                        return self.reject(op, INVALID_ENUM);
                    }
                    return Ok(Num(a.offset as f64));
                }
                return Ok(match key {
                    VERTEX_ATTRIB_ARRAY_ENABLED => Bool(a.enabled),
                    VERTEX_ATTRIB_ARRAY_SIZE => Num(a.components as f64),
                    VERTEX_ATTRIB_ARRAY_STRIDE => Num(a.raw_stride.into()),
                    VERTEX_ATTRIB_ARRAY_TYPE => Num(a.ty.into()),
                    VERTEX_ATTRIB_ARRAY_NORMALIZED => Bool(a.normalized),
                    VERTEX_ATTRIB_ARRAY_BUFFER_BINDING => self.buffers.object(a.buffer),
                    CURRENT_VERTEX_ATTRIB => {
                        return typed(ctx, "Float32Array", self.constants[i].map(f64::from))
                    }
                    _ => return self.reject(op, INVALID_ENUM),
                });
            }
            op if op.starts_with("vertexAttrib") => {
                let index = n(ctx, 0)? as usize;
                if index >= MAX_ATTRIBUTES {
                    return self.fail(INVALID_VALUE);
                }
                let count = (op.as_bytes()[12] - b'0') as usize;
                let mut v = [0., 0., 0., 1.];
                let list = op.ends_with('v');
                if list && number(ctx, &args[1], "length")? < count as f64 {
                    return self.fail(INVALID_VALUE);
                }
                for j in 0..count {
                    v[j] = if list {
                        number(ctx, &args[1], &j.to_string())?
                    } else {
                        ctx.coerce_number(&args[j + 1])?
                    } as f32
                }
                self.constants[index] = v
            }
            _ => return self.fail(INVALID_OPERATION),
        }
        Ok(Undefined)
    }
}
