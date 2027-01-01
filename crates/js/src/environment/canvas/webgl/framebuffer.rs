//! Route framebuffer operations through the same fragment pipeline as the
//! drawing buffer. Texture rows start at the lower left, canvas rows at the top.
use super::*;
#[derive(Default)]
pub(super) struct Frames {
    pub fb: Pool<Frame>,
    pub rb: Pool<Render>,
    pub current: Option<usize>,
    pub render: Option<usize>,
}
#[derive(Default)]
pub(super) struct Frame {
    pub bound: bool,
    attachments: [Option<Attachment>; 4],
}
#[derive(Clone, Copy)]
struct Attachment {
    index: usize,
    target: i32,
}
#[derive(Default)]
pub(super) struct Render {
    pub deleted: bool,
    pub bound: bool,
    size: [usize; 2],
    format: i32,
    color: Vec<u8>,
    depth: Vec<f32>,
    stencil: Vec<u8>,
}
impl Frames {
    pub(super) fn attachment_objects(&self, textures: &texture::Textures) -> Vec<Value> {
        let Some(id) = self.current else {
            return Vec::new();
        };
        self.fb[id]
            .attachments
            .iter()
            .flatten()
            .map(|a| {
                if a.target == RENDERBUFFER {
                    self.rb.object(Some(a.index))
                } else {
                    textures.pool.object(Some(a.index))
                }
            })
            .collect()
    }
    pub fn attached_color(&self, index: usize, target: i32) -> bool {
        self.current
            .and_then(|id| self.fb[id].attachments[0])
            .is_some_and(|a| a.target == target && a.index == index)
    }
    fn attached(&self, index: usize, texture: bool) -> bool {
        self.fb.0.iter().any(|(_, frame)| {
            frame
                .attachments
                .iter()
                .flatten()
                .any(|a| a.index == index && (a.target != RENDERBUFFER) == texture)
        })
    }
    pub fn detach(&mut self, index: usize, texture: bool) -> bool {
        if let Some(id) = self.current {
            for a in &mut self.fb[id].attachments {
                if a.is_some_and(|a| a.index == index && (a.target != RENDERBUFFER) == texture) {
                    *a = None
                }
            }
        }
        self.attached(index, texture)
    }
}
fn component_bits(format: i32) -> [u8; 6] {
    match format {
        RGB => [8, 8, 8, 0, 0, 0],
        RGBA => [8, 8, 8, 8, 0, 0],
        RGBA4 | UNSIGNED_SHORT_4_4_4_4 => [4, 4, 4, 4, 0, 0],
        RGB565 | UNSIGNED_SHORT_5_6_5 => [5, 6, 5, 0, 0, 0],
        RGB5_A1 | UNSIGNED_SHORT_5_5_5_1 => [5, 5, 5, 1, 0, 0],
        DEPTH_COMPONENT16 => [0, 0, 0, 0, 16, 0],
        STENCIL_INDEX8 => [0, 0, 0, 0, 0, 8],
        DEPTH_STENCIL => [0, 0, 0, 0, 24, 8],
        _ => [0; 6],
    }
}
impl Gl {
    pub(super) fn framebuffer_bits(&self) -> [u8; 6] {
        let Some(id) = self.frames.current else {
            return [
                8,
                8,
                8,
                8 * u8::from(self.options.alpha),
                32 * u8::from(self.options.depth),
                8 * u8::from(self.options.stencil),
            ];
        };
        let [color, depth, stencil, combined] = self.frames.fb[id].attachments;
        let bits = |a: Option<Attachment>| match a {
            Some(a) if a.target == RENDERBUFFER => component_bits(self.frames.rb[a.index].format),
            Some(a) => self.textures.pool[a.index]
                .images
                .get(&(a.target, 0))
                .map_or([0; 6], |i| {
                    component_bits(if i.ty == UNSIGNED_BYTE {
                        i.format
                    } else {
                        i.ty
                    })
                }),
            None => [0; 6],
        };
        let mut result = bits(color);
        result[4] = bits(depth.or(combined))[4];
        result[5] = bits(stencil.or(combined))[5];
        result
    }

    pub(super) fn collect_attachments(&mut self) {
        for i in 0..self.textures.pool.0.len() {
            if self.textures.pool[i].deleted && !self.frames.attached(i, true) {
                self.textures.pool.remove(i)
            }
        }
        for i in 0..self.frames.rb.0.len() {
            if self.frames.rb[i].deleted && !self.frames.attached(i, false) {
                self.frames.rb.remove(i)
            }
        }
    }
    fn frame_size(&self, id: usize) -> Result<[usize; 2], i32> {
        let mut size = None;
        let attachments = self.frames.fb[id].attachments;
        if attachments[1..].iter().flatten().count() > 1 {
            return Err(FRAMEBUFFER_UNSUPPORTED);
        }
        for (k, a) in attachments.iter().enumerate() {
            let Some(a) = a else { continue };
            let (dims, format) = if a.target == RENDERBUFFER {
                let rb = &self.frames.rb[a.index];
                (rb.size, rb.format)
            } else {
                if a.target != TEXTURE_2D && !self.textures.pool[a.index].cube_complete() {
                    return Err(FRAMEBUFFER_INCOMPLETE_ATTACHMENT);
                }
                let Some(img) = self.textures.pool[a.index].images.get(&(a.target, 0)) else {
                    return Err(FRAMEBUFFER_INCOMPLETE_ATTACHMENT);
                };
                // OES_texture_float permits sampling. Floating-point render
                // targets require the separate WEBGL_color_buffer_float.
                if img.ty == FLOAT {
                    return Err(FRAMEBUFFER_INCOMPLETE_ATTACHMENT);
                }
                ([img.w, img.h], img.format)
            };
            if dims.contains(&0)
                || !matches!(
                    (k, format),
                    (0, RGBA | RGB | RGBA4 | RGB565 | RGB5_A1)
                        | (1, DEPTH_COMPONENT16)
                        | (2, STENCIL_INDEX8)
                        | (3, DEPTH_STENCIL)
                )
            {
                return Err(FRAMEBUFFER_INCOMPLETE_ATTACHMENT);
            }
            if size.is_some_and(|d| d != dims) {
                return Err(FRAMEBUFFER_INCOMPLETE_DIMENSIONS);
            }
            size = Some(dims);
        }
        size.ok_or(FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT)
    }
    pub(super) fn framebuffer(&mut self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        let f = &mut self.frames;
        let n = |ctx: &mut Ctx, i| ctx.coerce_number(arg(args, i)).map(int);
        match op {
            "createFramebuffer" => {
                return f
                    .fb
                    .add(ctx, "WebGLFramebuffer", Frame::default(), &mut self.error)
            }
            "createRenderbuffer" => {
                return f
                    .rb
                    .add(ctx, "WebGLRenderbuffer", Render::default(), &mut self.error)
            }
            _ => (),
        }
        let render = matches!(
            op,
            "bindRenderbuffer" | "renderbufferStorage" | "getRenderbufferParameter"
        );
        if n(ctx, 0)? != if render { RENDERBUFFER } else { FRAMEBUFFER } {
            return self.reject(op, INVALID_ENUM);
        }
        let b = arg(args, 1);
        match op {
            "bindFramebuffer" => {
                f.current = if matches!(b, Null | Undefined) {
                    None
                } else if let Some(i) = f.fb.find(ctx, b) {
                    f.fb[i].bound = true;
                    Some(i)
                } else {
                    return self.reject(op, INVALID_OPERATION);
                }
            }
            "bindRenderbuffer" => {
                f.render = if matches!(b, Null | Undefined) {
                    None
                } else if let Some(i) = f.rb.find(ctx, b).filter(|i| !f.rb[*i].deleted) {
                    f.rb[i].bound = true;
                    Some(i)
                } else {
                    return self.reject(op, INVALID_OPERATION);
                }
            }
            "checkFramebufferStatus" => {
                let status = f
                    .current
                    .and_then(|i| self.frame_size(i).err())
                    .unwrap_or(FRAMEBUFFER_COMPLETE);
                return Ok(Num(status.into()));
            }
            "renderbufferStorage" | "getRenderbufferParameter" => {
                let Some(i) = f.render else {
                    return self.reject(op, INVALID_OPERATION);
                };
                let key = n(ctx, 1)?;
                if op == "getRenderbufferParameter" {
                    let r = &f.rb[i];
                    let bits = component_bits(r.format);
                    return Ok(Num(match key {
                        RENDERBUFFER_WIDTH => r.size[0] as i32,
                        RENDERBUFFER_HEIGHT => r.size[1] as i32,
                        RENDERBUFFER_INTERNAL_FORMAT => r.format,
                        RENDERBUFFER_RED_SIZE..=RENDERBUFFER_STENCIL_SIZE => {
                            bits[(key - RENDERBUFFER_RED_SIZE) as usize] as i32
                        }
                        _ => return self.reject(op, INVALID_ENUM),
                    } as f64));
                }
                if !matches!(
                    key,
                    RGBA4 | RGB565 | RGB5_A1 | DEPTH_COMPONENT16 | STENCIL_INDEX8 | DEPTH_STENCIL
                ) {
                    return self.reject(op, INVALID_ENUM);
                }
                let Some(size) = bounded_size([n(ctx, 2)?, n(ctx, 3)?]) else {
                    return self.reject(op, INVALID_VALUE);
                };
                let count = size[0] * size[1];
                if f.rb
                    .0
                    .iter()
                    .map(|(_, r)| r.size[0] * r.size[1])
                    .sum::<usize>()
                    - f.rb[i].size[0] * f.rb[i].size[1]
                    + count
                    > 16 << 20
                {
                    return self.reject(op, OUT_OF_MEMORY);
                }
                let mut r = Render {
                    size,
                    format: key,
                    bound: true,
                    ..Default::default()
                };
                if matches!(key, DEPTH_COMPONENT16 | DEPTH_STENCIL) {
                    r.depth = vec![1.; count]
                }
                if matches!(key, STENCIL_INDEX8 | DEPTH_STENCIL) {
                    r.stencil = vec![0; count]
                }
                if matches!(key, RGB565 | RGBA4 | RGB5_A1) {
                    r.color = vec![0; 4 * count]
                }
                f.rb[i] = r;
            }
            _ => {
                let Some(i) = f.current else {
                    return self.reject(op, INVALID_OPERATION);
                };
                let k = match n(ctx, 1)? {
                    COLOR_ATTACHMENT0 => 0,
                    DEPTH_ATTACHMENT => 1,
                    STENCIL_ATTACHMENT => 2,
                    DEPTH_STENCIL_ATTACHMENT => 3,
                    _ => return self.reject(op, INVALID_ENUM),
                };
                let target = n(ctx, 2)?;
                let slot = &mut f.fb[i].attachments[k];
                if op == "getFramebufferAttachmentParameter" {
                    let Some(a) = *slot else {
                        if target == FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE {
                            return Ok(Num(0.));
                        }
                        return self.reject(op, INVALID_ENUM);
                    };
                    let rb = a.target == RENDERBUFFER;
                    return Ok(match target {
                        FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE => {
                            Num(if rb { RENDERBUFFER } else { TEXTURE } as f64)
                        }
                        FRAMEBUFFER_ATTACHMENT_OBJECT_NAME => {
                            if rb {
                                f.rb.object(Some(a.index))
                            } else {
                                self.textures.pool.object(Some(a.index))
                            }
                        }
                        FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL if !rb => Num(0.),
                        FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE if !rb => {
                            Num(if a.target == TEXTURE_2D { 0 } else { a.target } as f64)
                        }
                        _ => return self.reject(op, INVALID_ENUM),
                    });
                }
                let obj = arg(args, 3);
                let index = if op == "framebufferRenderbuffer" {
                    if target != RENDERBUFFER {
                        return self.reject(op, INVALID_ENUM);
                    }
                    f.rb.find(ctx, obj)
                        .filter(|i| f.rb[*i].bound && !f.rb[*i].deleted)
                } else {
                    if !matches!(
                        target,
                        TEXTURE_2D | TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z
                    ) {
                        return self.reject(op, INVALID_ENUM);
                    }
                    if n(ctx, 4)? != 0 {
                        return self.reject(op, INVALID_VALUE);
                    }
                    self.textures.pool.find(ctx, obj).filter(|j| {
                        !self.textures.pool[*j].deleted
                            && self.textures.pool[*j].target
                                == if target == TEXTURE_2D {
                                    target
                                } else {
                                    TEXTURE_CUBE_MAP
                                }
                    })
                };
                *slot = if matches!(obj, Null | Undefined) {
                    None
                } else if let Some(index) = index {
                    Some(Attachment { index, target })
                } else {
                    return self.reject(op, INVALID_OPERATION);
                };
                self.collect_attachments();
            }
        }
        Ok(Undefined)
    }
    fn swap_color(&mut self, a: Attachment) {
        let s = &mut self.surface;
        if a.target == RENDERBUFFER {
            std::mem::swap(&mut s.rgba, &mut self.frames.rb[a.index].color)
        } else {
            let img = self.textures.pool[a.index]
                .images
                .get_mut(&(a.target, 0))
                .unwrap();
            let row = 4 * img.w;
            for (dst, src) in s
                .rgba
                .chunks_exact_mut(row)
                .zip(img.pixels.rchunks_exact_mut(row))
            {
                dst.swap_with_slice(src)
            }
        }
    }
    pub(super) fn dispatch(&mut self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        let Some(id) = self.frames.current.filter(|_| {
            matches!(
                op,
                "clear"
                    | "readPixels"
                    | "drawArrays"
                    | "drawElements"
                    | "copyTexImage2D"
                    | "copyTexSubImage2D"
            )
        }) else {
            return self.call(ctx, op, args);
        };
        let Ok(size) = self.frame_size(id) else {
            return self.fail(INVALID_FRAMEBUFFER_OPERATION);
        };
        let [color, depth, stencil, combined] = self.frames.fb[id].attachments;
        if color.is_none() && matches!(op, "readPixels" | "copyTexImage2D" | "copyTexSubImage2D") {
            return self.fail(INVALID_OPERATION);
        }
        if let (Some(a), Some(p)) = (
            color.filter(|a| a.target != RENDERBUFFER && op.starts_with("draw")),
            self.current.and_then(|i| self.programs[i].linked.as_ref()),
        ) {
            for (u, v) in p.uniforms.iter().zip(&p.data) {
                if matches!(u.ty, SAMPLER_2D | SAMPLER_CUBE)
                    && self.textures.units[v[0] as usize][usize::from(u.ty == SAMPLER_CUBE)]
                        == Some(a.index)
                    && self.textures.pool[a.index].complete(a.target)
                {
                    return self.fail(INVALID_OPERATION);
                }
            }
        }
        let old_size = std::mem::replace(&mut self.surface.size, size);
        let old_color = std::mem::replace(&mut self.surface.rgba, vec![0; 4 * size[0] * size[1]]);
        if let Some(a) = color {
            self.swap_color(a)
        }
        let bits = self.framebuffer_bits();
        let previous_bits = std::mem::replace(&mut self.surface.bits, bits);
        let alpha = bits[3] != 0;
        self.surface.alpha = alpha;
        if !alpha {
            for c in self.surface.rgba.as_chunks_mut::<4>().0 {
                c[3] = 255
            }
        }
        self.surface.has_depth = depth.or(combined).is_some();
        self.surface.has_stencil = stencil.or(combined).is_some();
        let swap = |gl: &mut Gl| {
            if let Some(a) = depth.or(combined) {
                std::mem::swap(&mut gl.surface.depth, &mut gl.frames.rb[a.index].depth)
            }
            if let Some(a) = stencil.or(combined) {
                std::mem::swap(&mut gl.surface.stencil, &mut gl.frames.rb[a.index].stencil)
            }
        };
        swap(self);
        let result = self.call(ctx, op, args);
        swap(self);
        self.surface.bits = previous_bits;
        self.surface.alpha = self.options.alpha;
        self.surface.has_depth = self.options.depth;
        self.surface.has_stencil = self.options.stencil;
        if let Some(a) = color {
            self.swap_color(a)
        }
        self.surface.size = old_size;
        self.surface.rgba = old_color;
        result
    }
}
