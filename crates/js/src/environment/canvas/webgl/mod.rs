//! Software WebGL 1. Handles belong to a single context and
//! are identified by object identity, never by script-provided indices.
use super::*;
use lumen::embed::WeakObject;
mod api;
mod bindings;
use api::*;
mod framebuffer;
#[cfg(feature = "experimental-webgl")]
mod gpu;
pub(super) mod lifetime;
mod shader;
mod state;
mod surface;
mod texture;
mod vertex_array;
use surface::{Surface, Vertex};
use vertex_array::VertexArray;
type Color = [f32; 4];
type Rect = [i32; 4];
const MAX_ATTRIBUTES: usize = 8;
const MAX_BYTES: usize = 16 << 20;

// Methods live on the prototype. Resolve their receiver by object identity,
// without retaining a realm or trusting page-visible properties.
struct ContextEntry {
    wrapper: WeakObject,
    canvas: WeakObject,
    state: std::rc::Weak<RefCell<Gl>>,
}
#[derive(Default)]
struct Contexts(RefCell<Vec<ContextEntry>>);
impl Contexts {
    // Keep at most four live software surfaces per realm. Retain the weak
    // registration of lost contexts so isContextLost and restoration work.
    fn make_room(&self, ctx: &mut Ctx) -> Js<()> {
        let victim = {
            let mut states = self.0.borrow_mut();
            states.retain(|entry| entry.state.strong_count() != 0);
            let mut live = 0;
            let mut victim = None;
            for entry in states.iter() {
                let Some(state) = entry.state.upgrade() else {
                    continue;
                };
                if let Ok(gl) = state.try_borrow() {
                    if gl.lost {
                        continue;
                    }
                    if victim.is_none() {
                        victim = Some((
                            entry.canvas.upgrade(),
                            entry.wrapper.upgrade(),
                            state.clone(),
                        ));
                    }
                }
                live += 1;
            }
            if live < 4 {
                return Ok(());
            }
            victim
        };
        let Some((owner, wrapper, state)) = victim else {
            return Err(exception(
                ctx,
                "InvalidStateError",
                "All WebGL contexts are busy",
            ));
        };
        state.borrow_mut().lose(ctx, wrapper)?;
        if let Some(canvas) = owner {
            queue_context_event(ctx, canvas, state, None)?;
        }
        Ok(())
    }
    fn allocate(
        &self,
        ctx: &mut Ctx,
        obj: &Value,
        canvas: &Value,
        size: [usize; 2],
    ) -> Js<Rc<RefCell<Gl>>> {
        self.make_room(ctx)?;
        let state = Rc::new(RefCell::new(Gl::new(size)));
        self.0.borrow_mut().push(ContextEntry {
            wrapper: WeakObject::new(obj).unwrap(),
            canvas: WeakObject::new(canvas).unwrap(),
            state: Rc::downgrade(&state),
        });
        Ok(state)
    }
}

// Recycle slots only after references to the backing resource have gone.
// An unbound framebuffer can keep deleted texture/renderbuffer storage alive.
struct Pool<T>(
    Vec<(Option<WeakObject>, T)>,
    Vec<usize>,
    std::collections::VecDeque<WeakObject>,
);
impl<T> Default for Pool<T> {
    fn default() -> Self {
        Self(Vec::new(), Vec::new(), Default::default())
    }
}
impl<T> Pool<T> {
    fn find(&self, ctx: &Ctx, obj: &Value) -> Option<usize> {
        self.0.iter().position(|(w, _)| {
            w.as_ref()
                .and_then(WeakObject::upgrade)
                .is_some_and(|v| ctx.values_strict_equal(&v, obj))
        })
    }
    fn object(&self, i: Option<usize>) -> Value {
        i.and_then(|i| self.0[i].0.as_ref()?.upgrade())
            .unwrap_or(Null)
    }
    fn deleted(&self, ctx: &Ctx, obj: &Value) -> bool {
        self.2.iter().any(|w| {
            w.upgrade()
                .is_some_and(|v| ctx.values_strict_equal(&v, obj))
        })
    }
    fn remove(&mut self, i: usize)
    where
        T: Default,
    {
        if let Some(w) = self.0[i].0.take() {
            if self.2.len() == 1024 {
                self.2.pop_front();
            }
            self.2.push_back(w);
        }
        self.0[i] = (None, T::default());
        self.1.push(i)
    }
    fn add(&mut self, ctx: &mut Ctx, name: &'static str, data: T, error: &mut i32) -> Js {
        if self.1.is_empty() && self.0.len() >= 1024 {
            if *error == 0 {
                *error = OUT_OF_MEMORY
            }
            return Ok(Null);
        }
        let obj = lifetime::resource(ctx, name)?;
        let entry = (WeakObject::new(&obj), data);
        if let Some(i) = self.1.pop() {
            self.0[i] = entry
        } else {
            self.0.push(entry)
        }
        Ok(obj)
    }
}
impl<T> std::ops::Index<usize> for Pool<T> {
    type Output = T;
    fn index(&self, i: usize) -> &T {
        &self.0[i].1
    }
}
impl<T> std::ops::IndexMut<usize> for Pool<T> {
    fn index_mut(&mut self, i: usize) -> &mut T {
        &mut self.0[i].1
    }
}

#[derive(Default)]
struct Shader {
    deleted: bool,
    vertex: bool,
    source: String,
    compiled: Option<shader::Shader>,
    log: &'static str,
}
#[derive(Default)]
struct Program {
    deleted: bool,
    validated: bool,
    bindings: std::collections::HashMap<String, usize>,
    stages: [Option<usize>; 2],
    linked: Option<shader::Program>,
    log: &'static str,
    generation: u64,
}

#[derive(Clone, Copy, Default)]
struct Attribute {
    enabled: bool,
    buffer: Option<usize>,
    components: usize,
    stride: usize,
    offset: usize,
    ty: i32,
    normalized: bool,
    bytes: usize,
    raw_stride: i32,
}
#[derive(Default)]
struct Buffer {
    deleted: bool,
    target: Option<i32>,
    usage: i32,
    bytes: Vec<u8>,
}
struct Gl {
    #[cfg(feature = "experimental-webgl")]
    gpu: Option<Box<gpu::Gpu>>,
    surface: Surface,
    presented: Option<Vec<u8>>,
    lost: bool,
    restore_allowed: bool,
    restore_pending: bool,
    options: Options,
    drawing_space: &'static str,
    unpack_space: &'static str,
    canvas_size: [usize; 2],
    textures: texture::Textures,
    state: state::State,
    frames: framebuffer::Frames,
    constants: [Color; 8],
    scissor: Rect,
    error: i32,
    buffers: Pool<Buffer>,
    element: Option<usize>,
    vao_enabled: bool,
    vao: Option<usize>,
    vaos: Pool<VertexArray>,
    default_vao: VertexArray,
    uint_indices: bool,
    shaders: Pool<Shader>,
    programs: Pool<Program>,
    attrs: [Attribute; MAX_ATTRIBUTES],
    array: Option<usize>,
    current: Option<usize>,
}
impl Gl {
    fn new(size: [usize; 2]) -> Self {
        let surface = Surface::new(size);
        Self {
            #[cfg(feature = "experimental-webgl")]
            gpu: None,
            scissor: surface.viewport,
            surface,
            presented: None,
            lost: false,
            restore_allowed: false,
            restore_pending: false,
            options: Options::default(),
            drawing_space: "srgb",
            unpack_space: "srgb",
            canvas_size: size,
            textures: Default::default(),
            state: Default::default(),
            frames: Default::default(),
            constants: [[0., 0., 0., 1.]; 8],
            error: 0,
            buffers: Pool::default(),
            element: None,
            vao_enabled: false,
            vao: None,
            vaos: Pool::default(),
            default_vao: VertexArray::default(),
            uint_indices: false,
            shaders: Pool::default(),
            programs: Pool::default(),
            attrs: [Attribute {
                components: 4,
                ty: FLOAT,
                bytes: 4,
                ..Default::default()
            }; MAX_ATTRIBUTES],
            array: None,
            current: None,
        }
    }
    fn reject(&mut self, op: &str, error: i32) -> Js {
        self.fail(error)?;
        Ok(match op {
            "getAttribLocation" => Num(-1.),
            "getVertexAttribOffset" | "checkFramebufferStatus" => Num(0.),
            s if s.starts_with("get") => Null,
            _ => Undefined,
        })
    }
    fn fail(&mut self, error: i32) -> Js {
        if self.error == 0 {
            self.error = error
        }
        Ok(Undefined)
    }
    fn link(&mut self, index: usize) {
        let p = &mut self.programs[index];
        p.validated = false;
        p.generation += 1;
        p.linked = None;
        let [Some(v), Some(f)] = p
            .stages
            .map(|id| id.and_then(|i| self.shaders[i].compiled.clone()))
        else {
            p.log = "Missing compiled vertex or fragment shader";
            return;
        };
        match shader::Program::link(v, f, &p.bindings) {
            Ok(linked) => {
                p.linked = Some(linked);
                p.log = "";
            }
            Err(log) => p.log = log,
        }
    }
    fn reset_buffer(&mut self, size: [usize; 2]) {
        self.presented = None;
        self.surface.resize(size);
        #[cfg(feature = "experimental-webgl")]
        if let Some(gpu) = &mut self.gpu {
            gpu.resize(size);
        }
    }

    // readPixels and framebuffer copies expose stored channel values.
    // Only consumers interpreting the bitmap as an image need conversion.
    fn present_in(&self, space: &str) -> std::borrow::Cow<'_, [u8]> {
        let mut pixels = self.surface.present();
        if space != self.drawing_space {
            bitmap::convert(pixels.to_mut(), self.drawing_space, space);
        }
        pixels
    }

    // The compositor may request a frame repeatedly between draws. Keep the
    // submitted image separate from the cleared, script-visible back buffer.
    fn submit(&mut self) -> String {
        if self.options.preserve {
            return primitives::base64_encode(&self.present_in("srgb"));
        }
        if self.presented.is_none() {
            self.presented = Some(self.present_in("srgb").into_owned());
            self.surface.resize(self.surface.size);
            #[cfg(feature = "experimental-webgl")]
            if let Some(gpu) = &mut self.gpu {
                gpu.resize(self.surface.size);
            }
        }
        primitives::base64_encode(self.presented.as_deref().unwrap())
    }

    fn draw(&mut self, mode: i32, first: i64, count: i32, index_bytes: Option<usize>) -> Js {
        if !(0..=u32::MAX as i64).contains(&first) || count < 0 {
            return self.fail(INVALID_VALUE);
        }
        if index_bytes.is_some() && self.element.is_none() {
            return self.fail(INVALID_OPERATION);
        }
        let Some(p) = self.current.and_then(|i| self.programs[i].linked.as_ref()) else {
            return self.fail(INVALID_OPERATION);
        };
        // Validate the effective eight-bit stencil state at draw time,
        // including draws with zero vertices. Attachments can change between
        // stencil setup and the draw.
        if self.surface.stencil_test && self.surface.has_stencil {
            let [front, back] = self.state.stencil;
            if front.reference != back.reference
                || front.read as u8 != back.read as u8
                || front.write as u8 != back.write as u8
            {
                return self.fail(INVALID_OPERATION);
            }
        }
        if count == 0 {
            return Ok(Undefined);
        }
        let first = first as usize;
        let count = count as usize;
        // Decode the indices once, then validate the largest referenced vertex
        // against all enabled arrays before dereferencing any vertex pointer.
        let mut indices: Vec<usize> = if let Some(width) = index_bytes {
            let Some(i) = self.element else {
                return self.fail(INVALID_OPERATION);
            };
            if !first.is_multiple_of(width) {
                return self.fail(INVALID_OPERATION);
            }
            let Some(data) = self.buffers[i]
                .bytes
                .get(first..)
                .and_then(|tail| tail.get(..count.checked_mul(width)?))
            else {
                return self.fail(INVALID_OPERATION);
            };
            if count > 1 << 20 {
                return self.fail(OUT_OF_MEMORY);
            }
            data.chunks_exact(width)
                .map(|chunk| match width {
                    1 => chunk[0] as usize,
                    2 => u16::from_ne_bytes(chunk.try_into().unwrap()) as usize,
                    _ => u32::from_ne_bytes(chunk.try_into().unwrap()) as usize,
                })
                .collect()
        } else {
            if count > 65536 {
                return self.fail(OUT_OF_MEMORY);
            }
            (first..first + count).collect()
        };
        let max = *indices.iter().max().unwrap();
        let attrs = &self.attrs;
        let mut samplers = [0; 8];
        for (u, value) in p.uniforms.iter().zip(&p.data) {
            if matches!(u.ty, SAMPLER_2D | SAMPLER_CUBE) && !(0.0..8.0).contains(&value[0]) {
                return self.fail(INVALID_OPERATION);
            }
            if matches!(u.ty, SAMPLER_2D | SAMPLER_CUBE) {
                let slot = &mut samplers[value[0] as usize];
                if *slot != 0 && *slot != u.ty {
                    return self.fail(INVALID_OPERATION);
                }
                *slot = u.ty
            }
        }
        // Validate every enabled input before drawing even the first pixel.
        for (index, attr) in attrs.iter().enumerate().filter(|(_, a)| a.enabled) {
            let Some(buffer) = attr.buffer else {
                return self.fail(INVALID_OPERATION);
            };
            if !p.vertex.used[index] {
                continue;
            }
            let last = max
                .checked_mul(attr.stride)
                .and_then(|x| x.checked_add(attr.offset + attr.components * attr.bytes));
            if last.is_none_or(|n| n > self.buffers[buffer].bytes.len()) {
                return self.fail(INVALID_OPERATION);
            }
        }
        self.surface.stencil_state = self.state.stencil;
        self.surface.polygon_offset = self.state.polygon_offset();
        let mut regs = Vec::new();
        let attributes = |index: usize| {
            let mut inputs = self.constants;
            for (i, (input, attr)) in inputs.iter_mut().zip(attrs).enumerate() {
                if !attr.enabled || !p.vertex.used[i] {
                    continue;
                }
                *input = [0., 0., 0., 1.];
                let offset = attr.offset + index * attr.stride;
                let buf = &self.buffers[attr.buffer.unwrap()].bytes[offset..];
                for (v, chunk) in input
                    .iter_mut()
                    .take(attr.components)
                    .zip(buf.chunks_exact(attr.bytes))
                {
                    let (x, scale) = match attr.ty {
                        BYTE => (chunk[0] as i8 as f32, 127.),
                        UNSIGNED_BYTE => (chunk[0] as f32, 255.),
                        SHORT => (i16::from_ne_bytes(chunk.try_into().unwrap()) as f32, 32767.),
                        UNSIGNED_SHORT => {
                            (u16::from_ne_bytes(chunk.try_into().unwrap()) as f32, 65535.)
                        }
                        _ => (f32::from_ne_bytes(chunk.try_into().unwrap()), 1.),
                    };
                    *v = if attr.normalized && attr.ty != FLOAT {
                        (x / scale).max(-1.)
                    } else {
                        x
                    };
                }
            }
            inputs
        };
        let vertex = |inputs: &shader::Varyings, regs: &mut Vec<shader::Data>| {
            let position = p.vertex.run(
                inputs,
                &p.data,
                &self.textures,
                self.surface.depth_range,
                regs,
            );
            Vertex {
                position,
                color: p.vertex.outputs(regs),
                point_size: p.vertex.point_size(regs),
            }
        };
        if self.frames.current.is_none() {
            self.presented = None;
        }
        // An element array may contain many more entries than there are
        // vertex shader invocations. Keep primitive order while caching the
        // transformed vertices, even for sparse 32-bit index arrays.
        let cached = index_bytes.is_some() && count > 32;
        let mut vertices = Vec::with_capacity(count.min(65536));
        let mut slots = std::collections::HashMap::new();
        // With long loops, even a non-indexed mesh benefits from sharing
        // transformed vertices. Within one draw the shader's other inputs are
        // fixed. Compare exact attribute bits, including the sign of zero.
        let vertex_limit = (128usize << 20) / p.vertex.cost().max(1);
        let mut transformed = std::collections::HashMap::new();
        for index in &mut indices {
            if cached {
                if let Some(&slot) = slots.get(index) {
                    *index = slot;
                    continue;
                }
                if vertices.len() == 65536 {
                    return self.fail(OUT_OF_MEMORY);
                }
                slots.insert(*index, vertices.len());
            }
            let inputs = attributes(*index);
            let v = if count > vertex_limit {
                let key = inputs.map(|v| v.map(f32::to_bits));
                if let Some(&v) = transformed.get(&key) {
                    v
                } else {
                    if transformed.len() >= vertex_limit {
                        return self.fail(OUT_OF_MEMORY);
                    }
                    let v = vertex(&inputs, &mut regs);
                    transformed.insert(key, v);
                    v
                }
            } else {
                vertex(&inputs, &mut regs)
            };
            *index = vertices.len();
            vertices.push(v);
        }
        let at = |i: usize| vertices[indices[i]];
        let mut fragment_regs = Vec::new();
        // Uniform fragment results can be shared even when geometry, depth,
        // stencil or blending require individual coverage and writes. Charge
        // only raster work to the pixel budget in that case.
        let fixed = p.fragment.constant_across_draw(&p.data, &self.textures);
        let mut color = None;
        if fixed {
            let value = p.fragment.run(
                &vertices[0].color,
                &p.data,
                &self.textures,
                self.surface.depth_range,
                &mut fragment_regs,
            );
            if p.fragment.discarded(&fragment_regs) {
                return Ok(Undefined);
            }

            color = Some(value);
        }
        #[cfg(feature = "experimental-webgl")]
        if let Some(gpu) = self
            .gpu
            .as_mut()
            .filter(|gpu| gpu.active && self.frames.current.is_none())
        {
            if gpu.try_draw(
                &self.surface,
                mode,
                &vertices,
                &indices,
                color,
                p.fragment.direct_varying(),
            ) {
                return Ok(Undefined);
            }
            if !gpu.fallback(&mut self.surface) {
                return Ok(Undefined);
            }
        }
        if let Some(value) = color {
            if !cached && self.surface.covers_viewport(mode, &vertices) {
                self.surface.fill_viewport(value);
                return Ok(Undefined);
            }
        }
        let mut budget = surface::DrawBudget::new();
        let mut remaining = Some(128usize << 20);
        let mut shade = |v: &shader::Varyings, coord, grad: &shader::Gradients| {
            if color.is_some() {
                return color;
            }
            let available = remaining?;
            let (value, work) =
                p.fragment
                    .evaluate(v, &p.data, &self.textures, coord, &mut fragment_regs, grad);
            remaining = available.checked_sub(work);
            remaining?;
            (!p.fragment.discarded(&fragment_regs)).then_some(value)
        };
        // Only replacement writes are idempotent. With blending, depth or
        // stencil enabled, every occurrence can change subsequent fragments.
        let skip = (mode == TRIANGLES
            && count >= 96
            && !self.surface.blend
            && !self.surface.depth_test
            && !self.surface.stencil_test)
            .then(|| surface::redundant_triangles(&vertices, &indices));
        for j in 0..count {
            let tri = match mode {
                TRIANGLES if j % 3 == 2 && skip.as_ref().is_none_or(|s| !s[j / 3]) => {
                    [j - 2, j - 1, j]
                }
                TRIANGLE_STRIP if j >= 2 => [j - 2 + j % 2, j - 1 - j % 2, j],
                TRIANGLE_FAN if j >= 2 => [0, j - 1, j],
                POINTS => {
                    if !self.surface.point(at(j), &mut budget, &mut shade) {
                        return self.fail(OUT_OF_MEMORY);
                    }
                    continue;
                }
                LINES if j % 2 == 1 => [j - 1, j, j],
                LINE_STRIP | LINE_LOOP if j > 0 => [j - 1, j, j],
                LINE_LOOP if count > 1 => [count - 1, 0, 0],
                _ => continue,
            };
            let ok = if mode <= LINE_STRIP {
                self.surface.line(
                    at(tri[0]),
                    at(j),
                    self.state.line_width,
                    &mut budget,
                    &mut shade,
                )
            } else {
                self.surface.draw(tri.map(at), &mut budget, &mut shade)
            };
            if !ok {
                return self.fail(OUT_OF_MEMORY);
            }
        }
        if remaining.is_none() {
            return self.fail(OUT_OF_MEMORY);
        }
        Ok(Undefined)
    }
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    ctx.set_realm_resource_for_host(&ctx.global_this(), Rc::new(Contexts::default()));
    lifetime::install(ctx)?;
    let api = wrappers::Interfaces::new(ctx)?;
    api.install(ctx, "WebGLObject", None, true)?;
    for name in [
        "WebGLRenderingContext",
        "WebGLTexture",
        "WebGLFramebuffer",
        "WebGLRenderbuffer",
        "WebGLActiveInfo",
        "WebGLShaderPrecisionFormat",
        "WebGLShader",
        "WebGLProgram",
        "WebGLBuffer",
        "WebGLVertexArrayObjectOES",
        "WebGLUniformLocation",
    ] {
        let parent = matches!(
            name,
            "WebGLShader"
                | "WebGLProgram"
                | "WebGLBuffer"
                | "WebGLVertexArrayObjectOES"
                | "WebGLTexture"
                | "WebGLFramebuffer"
                | "WebGLRenderbuffer"
        )
        .then_some("WebGLObject");
        api.install(ctx, name, parent, true)?;
    }
    lifetime::install_label(ctx)?;
    let proto = prototype(ctx, "WebGLRenderingContext")?;
    for name in [
        "drawingBufferFormat",
        "drawingBufferColorSpace",
        "unpackColorSpace",
    ] {
        let get = ctx.new_native_fn(
            name,
            0,
            Rc::new(move |ctx, this, _| {
                let state = lookup(ctx, &this)
                    .ok_or_else(|| ctx.make_error("TypeError", "Invalid WebGL receiver"))?;
                let gl = state.try_borrow().map_err(|_| {
                    exception(ctx, "InvalidStateError", "Reentrant WebGL operation")
                })?;
                Ok(match name {
                    "drawingBufferFormat" => Num(if gl.lost {
                        0.
                    } else if gl.options.alpha {
                        RGBA8.into()
                    } else {
                        RGB8.into()
                    }),
                    "drawingBufferColorSpace" => Value::str(gl.drawing_space),
                    _ => Value::str(gl.unpack_space),
                })
            }),
        );
        let set = (name != "drawingBufferFormat").then(|| {
            ctx.new_native_fn(
                name,
                1,
                Rc::new(move |ctx, this, args| {
                    let state = lookup(ctx, &this)
                        .ok_or_else(|| ctx.make_error("TypeError", "Invalid WebGL receiver"))?;
                    let space = match ctx.coerce_string(arg(args, 0))?.as_ref() {
                        "srgb" => "srgb",
                        "display-p3" => "display-p3",
                        _ => return Err(ctx.make_error("TypeError", "Invalid WebGL color space")),
                    };
                    let mut gl = state.try_borrow_mut().map_err(|_| {
                        exception(ctx, "InvalidStateError", "Reentrant WebGL operation")
                    })?;
                    if !gl.lost {
                        if name == "unpackColorSpace" {
                            gl.unpack_space = space;
                        } else if gl.drawing_space != space {
                            gl.drawing_space = space;
                            let size = gl.surface.size;
                            gl.reset_buffer(size);
                        }
                    }
                    Ok(Undefined)
                }),
            )
        });
        ctx.define_accessor_value(&proto, name, Some(get), set, true);
    }
    let ctor = global(ctx, "WebGLRenderingContext")?;
    for &(key, n) in CONSTANTS {
        readonly(ctx, &proto, key, Num(n.into()))?;
        readonly(ctx, &ctor, key, Num(n.into()))?;
    }
    for &(name, n) in METHODS {
        let f = ctx.new_native_fn(
            name,
            n,
            Rc::new(move |ctx, this, args| {
                if args.len() < n {
                    let ctor = global(ctx, "TypeError")?;
                    return Err(ctx.construct_value(ctor, &[Value::str("Missing WebGL argument")])?);
                }
                let state = resolve(ctx, &this, name != "__list")
                    .ok_or_else(|| ctx.make_error("TypeError", "Invalid WebGL receiver"))?;
                lifetime::validate(ctx, name, args)?;
                let mut gl = state.try_borrow_mut().map_err(|_| {
                    exception(ctx, "InvalidStateError", "Reentrant WebGL operation")
                })?;
                #[cfg(feature = "experimental-webgl")]
                if gl.gpu.as_ref().is_some_and(|gpu| gpu.poll_loss())
                    || (matches!(
                        name,
                        "__list"
                            | "readPixels"
                            | "copyTexImage2D"
                            | "copyTexSubImage2D"
                            | "texImage2D"
                            | "texSubImage2D"
                    ) && !gl.sync_gpu())
                {
                    let canvas = ctx.member_get(&this, "canvas")?;
                    gl.lose(ctx, Some(this.clone()))?;
                    queue_context_event(ctx, canvas, state.clone(), None)?;
                }
                if gl.lost && name != "getError" {
                    return Ok(match name {
                        "isContextLost" => Bool(true),
                        "drawingBufferWidth" | "drawingBufferHeight" | "getVertexAttribOffset" => {
                            Num(0.)
                        }
                        "getAttribLocation" => Num(-1.),
                        "checkFramebufferStatus" => Num(FRAMEBUFFER_UNSUPPORTED.into()),
                        "__list" => ctx.make_array(vec![]),
                        s if s.starts_with("is") => Bool(false),
                        // Lost contexts create inert wrappers. None is registered in a pool.
                        "createBuffer" => lifetime::resource(ctx, "WebGLBuffer")?,
                        "createShader" => lifetime::resource(ctx, "WebGLShader")?,
                        "createProgram" => lifetime::resource(ctx, "WebGLProgram")?,
                        "createFramebuffer" => lifetime::resource(ctx, "WebGLFramebuffer")?,
                        "createRenderbuffer" => lifetime::resource(ctx, "WebGLRenderbuffer")?,
                        "createTexture" => lifetime::resource(ctx, "WebGLTexture")?,
                        s if s.starts_with("get") => Null,
                        _ => Undefined,
                    });
                }
                let canvas = ctx.member_get(&this, "canvas")?;
                let size = size(ctx, &canvas)?;
                if gl.canvas_size != size {
                    gl.canvas_size = size;
                    gl.reset_buffer(size);
                }
                let size = gl.surface.size;
                match name {
                    "drawingBufferWidth" => Ok(Num(size[0] as f64)),
                    "drawingBufferHeight" => Ok(Num(size[1] as f64)),
                    "__list" => {
                        let cmd = object(
                            ctx,
                            &[
                                ("op", Value::str("putImageData")),
                                ("iw", Num(size[0] as f64)),
                                ("ih", Num(size[1] as f64)),
                                ("dx", Num(0.)),
                                ("dy", Num(0.)),
                                ("b64", Value::str(gl.submit())),
                            ],
                        )?;
                        Ok(ctx.make_array(vec![cmd]))
                    }
                    "getExtension" => {
                        let name = ctx.coerce_string(arg(args, 0))?;
                        if name.eq_ignore_ascii_case("WEBGL_lose_context") {
                            return ctx.member_get(&this, "__loss");
                        }
                        if name.eq_ignore_ascii_case("OES_texture_float") {
                            if !gl.textures.float {
                                let ext = object(ctx, &[])?;
                                hidden(ctx, &this, "__floatTextures", ext)?;
                                gl.textures.float = true;
                            }
                            return ctx.member_get(&this, "__floatTextures");
                        }
                        if name.eq_ignore_ascii_case("OES_vertex_array_object") {
                            if !gl.vao_enabled {
                                let ext = vertex_array::extension(ctx, &this)?;
                                hidden(ctx, &this, "__vertexArray", ext)?;
                                gl.vao_enabled = true;
                            }
                            return ctx.member_get(&this, "__vertexArray");
                        }
                        if !name.eq_ignore_ascii_case("OES_element_index_uint") {
                            return Ok(Null);
                        }
                        gl.uint_indices = true;
                        ctx.member_get(&this, "__uintIndices")
                    }
                    _ => gl.invoke_webgl(ctx, &this, name, args),
                }
            }),
        );
        if matches!(
            name,
            "__list" | "drawingBufferWidth" | "drawingBufferHeight"
        ) {
            ctx.define_accessor_value(&proto, name, Some(f), None, name != "__list");
        } else {
            ctx.member_set(&proto, name, f)?;
        }
    }
    Ok(())
}

// Drawing buffers may be smaller than their canvas. Preserve the aspect
// ratio while satisfying both the per-axis and total allocation budgets.
// Explicit texture and renderbuffer dimensions still require exact sizes.
fn size(ctx: &mut Ctx, el: &Value) -> Js<[usize; 2]> {
    let w = number(ctx, el, "width")?.clamp(1., u32::MAX as f64);
    let h = number(ctx, el, "height")?.clamp(1., u32::MAX as f64);
    Ok(drawing_size(w, h))
}
fn drawing_size(w: f64, h: f64) -> [usize; 2] {
    let scale = (4096.0 / w.max(h))
        .min(((MAX_BYTES / 4) as f64 / (w * h)).sqrt())
        .min(1.);
    [w, h].map(|n| ((n * scale).floor() as usize).clamp(1, 4096))
}

pub(super) fn submitted_size(ctx: &Ctx, context: &Value) -> Option<[usize; 2]> {
    let state = resolve(ctx, context, false)?;
    let gl = state.try_borrow().ok()?;
    (!gl.lost).then_some(gl.surface.size)
}
pub(super) fn bounded_size(size: [i32; 2]) -> Option<[usize; 2]> {
    let [w, h] = size.map(|x| x as usize);
    (w <= 4096 && h <= 4096 && w * h <= MAX_BYTES / 4).then_some([w, h])
}

#[derive(Clone, Copy)]
struct Options {
    alpha: bool,
    depth: bool,
    stencil: bool,
    premultiplied: bool,
    preserve: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            alpha: true,
            depth: true,
            stencil: false,
            premultiplied: true,
            preserve: false,
        }
    }
}
impl Gl {
    fn lose(&mut self, ctx: &mut Ctx, wrapper: Option<Value>) -> Js<()> {
        self.release_edges(ctx, wrapper)?;
        *self = Gl::new([0, 0]);
        self.lost = true;
        self.error = CONTEXT_LOST_WEBGL;
        Ok(())
    }
    fn configure(&mut self, opts: Options) {
        self.surface.premultiplied = opts.premultiplied;
        self.options = opts;
        self.surface.alpha = opts.alpha;
        self.surface.has_depth = opts.depth;
        self.surface.has_stencil = opts.stencil;
        self.surface.resize(self.canvas_size);
        #[cfg(feature = "experimental-webgl")]
        {
            if opts.alpha {
                self.gpu = gpu::Gpu::new(self.canvas_size).map(Box::new);
            }
            if self.gpu.is_none() && gpu::diagnostics() {
                eprintln!("WebGL CPU rasterizer");
            }
        }
    }
}
pub(super) fn create(ctx: &mut Ctx, el: &Value, opts: &Value, offscreen: bool) -> Js {
    if flag(ctx, el, "__ctx2d")? || flag(ctx, el, "__transferred")? {
        return Ok(Null);
    }
    let saved = ctx.member_get(el, "__webgl")?;
    if saved.boolean_value(ctx) {
        return Ok(if lookup(ctx, &saved).is_some() {
            saved
        } else {
            Null
        });
    }
    let mut options = Options::default();
    if !matches!(opts, Null | Undefined) {
        for (key, dest) in [
            ("alpha", &mut options.alpha),
            ("depth", &mut options.depth),
            ("stencil", &mut options.stencil),
            ("premultipliedAlpha", &mut options.premultiplied),
            ("preserveDrawingBuffer", &mut options.preserve),
        ] {
            let v = ctx.member_get(opts, key)?;
            if !matches!(v, Undefined) {
                *dest = v.boolean_value(ctx)
            }
        }
        if flag(ctx, opts, "failIfMajorPerformanceCaveat")? {
            return Ok(Null);
        }
        let saved = ctx.member_get(el, "__webgl")?;
        if saved.boolean_value(ctx) {
            return Ok(if lookup(ctx, &saved).is_some() {
                saved
            } else {
                Null
            });
        }
        if flag(ctx, el, "__ctx2d")? {
            return Ok(Null);
        }
    }
    let initial = size(ctx, el)?;
    let node = ctx
        .member_get(
            el,
            if offscreen {
                "__placeholderNode"
            } else {
                "__node"
            },
        )?
        .as_num_opt()
        .unwrap_or(-1.);
    let obj = instance(ctx, "WebGLRenderingContext")?;
    readonly(ctx, &obj, "canvas", el.clone())?;
    let extension = object(ctx, &[])?;
    hidden(ctx, &obj, "__uintIndices", extension)?;
    hidden(ctx, &obj, "__nodeId", Num(node))?;
    let Some(contexts) = ctx.realm_resource_for_host::<Contexts>(&ctx.global_this()) else {
        return Ok(Null);
    };
    let shared = contexts.allocate(ctx, &obj, el, initial)?;
    shared.borrow_mut().configure(options);
    let loss = object(ctx, &[])?;
    for (method, lose) in [("loseContext", true), ("restoreContext", false)] {
        let state = shared.clone();
        let owner = WeakObject::new(el).unwrap();
        let wrapper = WeakObject::new(&obj).unwrap();
        let f = ctx.new_native_fn(
            method,
            0,
            Rc::new(move |ctx, _, _| {
                let Some(canvas) = owner.upgrade() else {
                    return Ok(Undefined);
                };
                let mut gl = state.try_borrow_mut().map_err(|_| {
                    exception(ctx, "InvalidStateError", "Reentrant WebGL operation")
                })?;
                if gl.lost == lose || !lose && !gl.restore_allowed {
                    return gl.fail(INVALID_OPERATION);
                }
                if lose {
                    gl.lose(ctx, wrapper.upgrade())?;
                } else if gl.restore_pending {
                    return Ok(Undefined);
                } else {
                    gl.restore_pending = true
                }
                drop(gl);
                queue_context_event(ctx, canvas, state.clone(), (!lose).then_some(options))?;
                Ok(Undefined)
            }),
        );
        hidden(ctx, &loss, method, f)?;
    }
    hidden(ctx, &obj, "__loss", loss)?;
    hidden(ctx, el, "__webgl", obj.clone())?;
    register(ctx, obj, node)
}

fn queue_context_event(
    ctx: &mut Ctx,
    canvas: Value,
    shared: Rc<RefCell<Gl>>,
    restore: Option<Options>,
) -> Js<()> {
    let task = ctx.new_native_fn(
        "",
        0,
        Rc::new(move |ctx, canvas, _| {
            let lose = restore.is_none();
            if let Some(options) = restore {
                if let Some(contexts) = ctx.realm_resource_for_host::<Contexts>(&ctx.global_this())
                {
                    contexts.make_room(ctx)?;
                }
                let size = size(ctx, &canvas)?;
                let mut gl = Gl::new(size);
                gl.configure(options);
                *shared.borrow_mut() = gl;
                let obj = ctx.member_get(&canvas, "__webgl")?;
                let ext = object(ctx, &[])?;
                hidden(ctx, &obj, "__uintIndices", ext)?;
            }
            let ev = event(
                ctx,
                "WebGLContextEvent",
                if lose {
                    "webglcontextlost"
                } else {
                    "webglcontextrestored"
                },
                &[("cancelable", Bool(lose))],
            )?;
            invoke(ctx, &canvas, "dispatchEvent", std::slice::from_ref(&ev))?;
            if lose {
                let canceled = flag(ctx, &ev, "defaultPrevented")?;
                shared.borrow_mut().restore_allowed = canceled;
            }
            Ok(Undefined)
        }),
    );
    let callback = bind(ctx, task, &[canvas])?;
    crate::timers::queue_task(ctx, callback)?;
    Ok(())
}

fn typed(ctx: &mut Ctx, name: &str, data: impl IntoIterator<Item = f64>) -> Js {
    let ctor = global(ctx, name)?;
    let items = array(ctx, data);
    ctx.construct_value(ctor, &[items])
}
impl Gl {
    fn release_shaders(&mut self) {
        for i in 0..self.shaders.0.len() {
            if self.shaders[i].deleted
                && !self
                    .programs
                    .0
                    .iter()
                    .any(|(_, p)| p.stages.contains(&Some(i)))
            {
                self.shaders.remove(i)
            }
        }
    }
    fn switch(&mut self, next: Option<usize>) {
        let old = self.current;
        self.current = next;
        if let Some(i) = old.filter(|&i| old != next && self.programs[i].deleted) {
            self.release_program(i)
        }
    }
    fn release_program(&mut self, i: usize) {
        self.programs.remove(i);
        self.release_shaders()
    }
    fn resource(&mut self, ctx: &mut Ctx, op: &str, obj: &Value) -> Js {
        let delete = op.starts_with("delete");
        let kind = &op[if delete { 6 } else { 2 }..];
        macro_rules! handle {
            ($pool:expr,$valid:expr) => {{
                let Some(i) = $pool.find(ctx, obj) else {
                    if delete && !matches!(obj, Null | Undefined) && !$pool.deleted(ctx, obj) {
                        return self.fail(INVALID_OPERATION);
                    }
                    return Ok(if delete { Undefined } else { Bool(false) });
                };
                if !delete {
                    return Ok(Bool(($valid)(&$pool[i])));
                }
                i
            }};
        }
        match kind {
            "Shader" => {
                let i = handle!(self.shaders, |_: &Shader| true);
                self.shaders[i].deleted = true;
                self.release_shaders()
            }
            "Program" => {
                let i = handle!(self.programs, |_: &Program| true);
                self.programs[i].deleted = true;
                if self.current != Some(i) {
                    self.release_program(i)
                }
            }
            "Buffer" => {
                let i = handle!(self.buffers, |b: &Buffer| b.target.is_some() && !b.deleted);
                if self.buffers[i].deleted {
                    return Ok(Undefined);
                }
                self.buffers[i].deleted = true;
                if self.array == Some(i) {
                    self.array = None
                }
                if self.element == Some(i) {
                    self.element = None
                }
                for a in &mut self.attrs {
                    if a.buffer == Some(i) {
                        a.buffer = None
                    }
                }
                self.collect_buffers()
            }
            "Texture" => {
                let i = handle!(self.textures.pool, |t: &texture::Texture| t.target != 0
                    && !t.deleted);
                if self.textures.pool[i].deleted {
                    return Ok(Undefined);
                }
                for slot in self.textures.units.iter_mut().flatten() {
                    if *slot == Some(i) {
                        *slot = None
                    }
                }
                if self.frames.detach(i, true) {
                    self.textures.pool[i].deleted = true
                } else {
                    self.textures.pool.remove(i)
                }
            }
            "Framebuffer" => {
                let i = handle!(self.frames.fb, |f: &framebuffer::Frame| f.bound);
                if self.frames.current == Some(i) {
                    self.frames.current = None
                }
                self.frames.fb.remove(i);
                self.collect_attachments()
            }
            "Renderbuffer" => {
                let i = handle!(self.frames.rb, |r: &framebuffer::Render| r.bound
                    && !r.deleted);
                if self.frames.rb[i].deleted {
                    return Ok(Undefined);
                }
                if self.frames.render == Some(i) {
                    self.frames.render = None
                }
                if self.frames.detach(i, false) {
                    self.frames.rb[i].deleted = true
                } else {
                    self.frames.rb.remove(i)
                }
            }
            _ => return self.fail(INVALID_ENUM),
        }
        Ok(Undefined)
    }
}

fn resolve(ctx: &Ctx, this: &Value, touch: bool) -> Option<Rc<RefCell<Gl>>> {
    let contexts = ctx.realm_resource_for_host::<Contexts>(&ctx.global_this())?;
    let mut entries = contexts.0.borrow_mut();
    let index = entries.iter().rposition(|entry| {
        entry
            .wrapper
            .upgrade()
            .is_some_and(|v| ctx.values_strict_equal(&v, this))
    })?;
    let state = entries[index].state.upgrade();
    // Compositing isn't page activity. Otherwise DOM order would determine
    // which context loses its resources under memory pressure.
    if touch && index + 1 != entries.len() {
        let entry = entries.remove(index);
        entries.push(entry);
    }
    state
}
fn lookup(ctx: &Ctx, this: &Value) -> Option<Rc<RefCell<Gl>>> {
    resolve(ctx, this, true)
}
pub(super) fn discard(ctx: &Ctx, obj: &Value) {
    if let Some(state) = lookup(ctx, obj) {
        if let Ok(mut gl) = state.try_borrow_mut() {
            let size = gl.surface.size;
            gl.reset_buffer(size)
        }
    }
}

impl Surface {
    pub fn present(&self) -> std::borrow::Cow<'_, [u8]> {
        let data = &self.rgba;
        if !self.premultiplied || !self.alpha {
            return std::borrow::Cow::Borrowed(data);
        }
        let mut out = data.clone();
        for pixel in out.as_chunks_mut::<4>().0 {
            let alpha = pixel[3] as u32;
            if alpha > 0 && alpha < 255 {
                for c in &mut pixel[..3] {
                    *c = (((*c as u32 * 255) + alpha / 2) / alpha).min(255) as u8
                }
            }
        }
        std::borrow::Cow::Owned(out)
    }
}
pub(super) fn snapshot(ctx: &mut Ctx, canvas: &Value) -> Js<Option<Vec<u8>>> {
    snapshot_in(ctx, canvas, "srgb")
}
pub(super) fn snapshot_in(ctx: &mut Ctx, canvas: &Value, space: &str) -> Js<Option<Vec<u8>>> {
    let obj = ctx.member_get(canvas, "__webgl")?;
    let Some(state) = lookup(ctx, &obj) else {
        #[cfg(feature = "experimental-webgl")]
        if obj.as_obj().is_some() {
            let dims = [
                int(number(ctx, canvas, "width")?),
                int(number(ctx, canvas, "height")?),
            ];
            if let Some((mut data, source)) = webgl2::snapshot(ctx, &obj, dims) {
                bitmap::convert(&mut data, source, space);
                return Ok(Some(data));
            }
        }
        return Ok(None);
    };
    let size = size(ctx, canvas)?;
    let mut gl = state
        .try_borrow_mut()
        .map_err(|_| ctx.make_error("TypeError", "Reentrant WebGL snapshot"))?;
    if gl.lost {
        return Ok(Some(vec![]));
    }
    if gl.canvas_size != size {
        gl.canvas_size = size;
        gl.reset_buffer(size)
    }
    #[cfg(feature = "experimental-webgl")]
    if !gl.sync_gpu() {
        return Ok(Some(vec![]));
    }
    Ok(Some(gl.present_in(space).into_owned()))
}
