//! Experimental WebGL subset. Handles belong to a single context and
//! are identified by object identity, never by script-provided indices.
use super::*;
use lumen::embed::WeakObject;
mod bindings;
mod gpu;
mod shader;
mod surface;
use surface::{Surface, Vertex};
type Color = [f32; 4];
type Rect = [i32; 4];
const MAX_ATTRIBUTES: usize = 8;
const MAX_BYTES: usize = 16 << 20;

// Contexts can outlive their canvas through a retained method. Count the
// backing states, not just the wrappers, and keep no strong references here.
#[derive(Default)]
struct Contexts(RefCell<Vec<std::rc::Weak<RefCell<Gl>>>>);
impl Contexts {
    fn allocate(&self, size: [usize; 2]) -> Option<Rc<RefCell<Gl>>> {
        let mut states = self.0.borrow_mut();
        states.retain(|state| state.strong_count() != 0);
        if states.len() >= 4 {
            return None;
        }
        let state = Rc::new(RefCell::new(Gl::new(size)));
        states.push(Rc::downgrade(&state));
        Some(state)
    }
}
const INVALID_ENUM: i32 = 0x500;
const INVALID_VALUE: i32 = 0x501;
const INVALID_OPERATION: i32 = 0x502;
const OUT_OF_MEMORY: i32 = 0x505;

struct Pool<T>(Vec<(WeakObject, T)>);
impl<T> Default for Pool<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}
impl<T> Pool<T> {
    fn find(&self, ctx: &Ctx, obj: &Value) -> Option<usize> {
        self.0.iter().position(|(w, _)| {
            w.upgrade()
                .is_some_and(|v| ctx.values_strict_equal(&v, obj))
        })
    }
    fn add(&mut self, ctx: &mut Ctx, name: &str, data: T, error: &mut i32) -> Js {
        if self.0.len() >= 1024 {
            if *error == 0 {
                *error = OUT_OF_MEMORY
            }
            return Ok(Null);
        }
        let obj = instance(ctx, name)?;
        self.0.push((WeakObject::new(&obj).unwrap(), data));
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
    vertex: bool,
    source: String,
    compiled: Option<shader::Shader>,
    log: &'static str,
}
#[derive(Default)]
struct Program {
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
}
#[derive(Default)]
struct Buffer {
    target: Option<i32>,
    bytes: Vec<u8>,
}
struct Gl {
    surface: Surface,
    lost: bool,
    scissor: Rect,
    error: i32,
    buffers: Pool<Buffer>,
    element: Option<usize>,
    uint_indices: bool,
    shaders: Pool<Shader>,
    programs: Pool<Program>,
    locations: Pool<(usize, u64)>,
    attrs: [Attribute; MAX_ATTRIBUTES],
    array: Option<usize>,
    current: Option<usize>,
}
impl Gl {
    fn new(size: [usize; 2]) -> Self {
        let surface = Surface::new(size, gpu::Gpu::new(size).map(Box::new));
        if surface.gpu.is_none() && gpu::diagnostics() {
            eprintln!("WebGL CPU rasterizer");
        }
        Self {
            scissor: surface.viewport,
            surface,
            lost: false,
            error: 0,
            buffers: Pool::default(),
            element: None,
            uint_indices: false,
            shaders: Pool::default(),
            programs: Pool::default(),
            locations: Pool::default(),
            attrs: [Attribute::default(); MAX_ATTRIBUTES],
            array: None,
            current: None,
        }
    }
    fn check_loss(&mut self) -> bool {
        if self.surface.gpu.as_ref().is_some_and(|gpu| gpu.poll_loss()) {
            self.lose();
        }
        self.lost
    }
    fn lose(&mut self) {
        self.surface.gpu = None;
        self.surface.rgba.fill(0);
        self.lost = true;
        self.error = bindings::CONTEXT_LOST_WEBGL;
    }
    fn fail(&mut self, error: i32) -> Js {
        if self.error == 0 {
            self.error = error
        }
        Ok(Undefined)
    }
    fn link(&mut self, index: usize) {
        let p = &mut self.programs[index];
        p.generation += 1;
        p.linked = None;
        let [Some(v), Some(f)] = p
            .stages
            .map(|id| id.and_then(|i| self.shaders[i].compiled.clone()))
        else {
            p.log = "Missing compiled vertex or fragment shader";
            return;
        };
        match shader::Program::link(v, f) {
            Ok(linked) => {
                p.linked = Some(linked);
                p.log = "";
            }
            Err(log) => p.log = log,
        }
    }
    fn draw(&mut self, first: i32, count: i32, index_bytes: Option<usize>) -> Js {
        if first < 0 || count < 0 {
            return self.fail(INVALID_VALUE);
        }
        if count > 65536 {
            return self.fail(OUT_OF_MEMORY);
        }
        let Some(p) = self.current.and_then(|i| self.programs[i].linked.as_ref()) else {
            return self.fail(INVALID_OPERATION);
        };
        if count == 0 {
            return Ok(Undefined);
        }
        let first = first as usize;
        let count = count as usize;
        // Decode the indices once, then validate the largest referenced vertex
        // against all enabled arrays before dereferencing any vertex pointer.
        let indices: Vec<usize> = if let Some(width) = index_bytes {
            let Some(i) = self.element else {
                return self.fail(INVALID_OPERATION);
            };
            if !first.is_multiple_of(width) {
                return self.fail(INVALID_OPERATION);
            }
            let Some(data) = self.buffers[i].bytes.get(first..first + count * width) else {
                return self.fail(INVALID_OPERATION);
            };
            data.chunks_exact(width)
                .map(|chunk| match width {
                    1 => chunk[0] as usize,
                    2 => u16::from_ne_bytes(chunk.try_into().unwrap()) as usize,
                    _ => u32::from_ne_bytes(chunk.try_into().unwrap()) as usize,
                })
                .collect()
        } else {
            (first..first + count).collect()
        };
        let max = *indices.iter().max().unwrap();
        let attrs = &self.attrs[..p.vertex.attributes.len()];
        // Validate every enabled input before drawing even the first pixel.
        for attr in attrs.iter().filter(|a| a.enabled) {
            let Some(buffer) = attr.buffer else {
                return self.fail(INVALID_OPERATION);
            };
            let last = max
                .checked_mul(attr.stride)
                .and_then(|x| x.checked_add(attr.offset + attr.components * 4));
            if last.is_none_or(|n| n > self.buffers[buffer].bytes.len()) {
                return self.fail(INVALID_OPERATION);
            }
        }
        let mut budget = 16 << 20;
        let accelerated = self.surface.gpu.is_some();
        let mut batch = Vec::with_capacity(if accelerated { count } else { 0 });
        let mut exhausted = false;
        for triangle in indices.as_chunks::<3>().0 {
            let inputs = triangle.map(|index| {
                let mut inputs = [[0., 0., 0., 1.]; MAX_ATTRIBUTES];
                for (input, attr) in inputs.iter_mut().zip(attrs).filter(|(_, a)| a.enabled) {
                    let offset = attr.offset + index * attr.stride;
                    let buffer = &self.buffers[attr.buffer.unwrap()].bytes[offset..];
                    for (slot, bytes) in input
                        .iter_mut()
                        .take(attr.components)
                        .zip(buffer.as_chunks::<4>().0)
                    {
                        *slot = f32::from_ne_bytes(*bytes);
                    }
                }
                inputs
            });
            let vertices = inputs.map(|inputs| {
                let eval = |expr: &shader::Expr| expr.eval(&inputs, [0.; 4], [0.; 4]);
                let position = eval(&p.vertex.output);
                if accelerated {
                    // Positions alone are needed for the shared draw budget.
                    return Vertex {
                        position,
                        color: [0.; 4],
                    };
                }
                let varying = p.vertex.varying_out.as_ref().map_or([0.; 4], eval);
                // The supported fragment expressions are linear in the varying.
                let color = p.fragment.output.eval(&inputs, varying, p.uniform);
                Vertex { position, color }
            });
            let before = budget;
            if !self.surface.draw(vertices, &mut budget) {
                exhausted = true;
                break;
            }
            if accelerated && before != budget {
                batch.extend_from_slice(&inputs);
            }
        }
        let bounds = self.surface.bounds();
        if let Some(gpu) = &mut self.surface.gpu {
            gpu.draw(
                p,
                &batch,
                self.surface.viewport,
                bounds,
                self.surface.depth_test,
            );
        }
        if exhausted {
            return self.fail(OUT_OF_MEMORY);
        }
        Ok(Undefined)
    }
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    ctx.set_realm_resource_for_host(&ctx.global_this(), Rc::new(Contexts::default()));
    let api = wrappers::Interfaces::new(ctx)?;
    for name in [
        "WebGLRenderingContext",
        "WebGLShader",
        "WebGLProgram",
        "WebGLBuffer",
        "WebGLUniformLocation",
    ] {
        api.install(ctx, name, None, true)?;
    }
    let proto = prototype(ctx, "WebGLRenderingContext")?;
    let ctor = global(ctx, "WebGLRenderingContext")?;
    for &(key, n) in bindings::CONSTANTS {
        readonly(ctx, &proto, key, Num(n.into()))?;
        readonly(ctx, &ctor, key, Num(n.into()))?;
    }
    Ok(())
}

fn size(ctx: &mut Ctx, el: &Value) -> Js<Option<[usize; 2]>> {
    Ok(bounded_size(dimensions(ctx, el)?))
}
pub(super) fn bounded_size(size: [i32; 2]) -> Option<[usize; 2]> {
    let [w, h] = size.map(|x| x as usize);
    (w <= 4096 && h <= 4096 && w * h <= MAX_BYTES / 4).then_some([w, h])
}

pub(super) fn create(ctx: &mut Ctx, el: &Value) -> Js {
    if flag(ctx, el, "__ctx2d")? || flag(ctx, el, "__transferred")? {
        return Ok(Null);
    }
    let saved = ctx.member_get(el, "__webgl")?;
    if saved.boolean_value(ctx) {
        return Ok(saved);
    }
    let Some(initial) = size(ctx, el)? else {
        return Ok(Null);
    };
    let node = ctx.member_get(el, "__node")?.as_num_opt().unwrap_or(-1.);
    let obj = instance(ctx, "WebGLRenderingContext")?;
    readonly(ctx, &obj, "canvas", el.clone())?;
    let extension = object(ctx, &[])?;
    hidden(ctx, &obj, "__uintIndices", extension)?;
    hidden(ctx, &obj, "__nodeId", Num(node))?;
    let Some(contexts) = ctx.realm_resource_for_host::<Contexts>(&ctx.global_this()) else {
        return Ok(Null);
    };
    let Some(shared) = contexts.allocate(initial) else {
        return Ok(Null);
    };
    for &(name, n) in bindings::METHODS {
        let state = shared.clone();
        let owner = WeakObject::new(&obj).unwrap();
        let f = ctx.new_native_fn(
            name,
            n,
            Rc::new(move |ctx, this, args| {
                if args.len() < n {
                    let ctor = global(ctx, "TypeError")?;
                    return Err(ctx.construct_value(ctor, &[Value::str("Missing WebGL argument")])?);
                }
                if !owner
                    .upgrade()
                    .is_some_and(|v| ctx.values_strict_equal(&v, &this))
                {
                    return Err(exception(ctx, "TypeError", "Invalid WebGL receiver"));
                }
                let mut gl = state.try_borrow_mut().map_err(|_| {
                    exception(ctx, "InvalidStateError", "Reentrant WebGL operation")
                })?;
                let canvas = ctx.member_get(&this, "canvas")?;
                let size = size(ctx, &canvas)?.unwrap_or([0, 0]);
                if gl.check_loss() {
                    return Ok(match name {
                        "isContextLost" => Bool(true),
                        "getError" => Num(std::mem::take(&mut gl.error).into()),
                        "__list" => ctx.make_array(vec![]),
                        "drawingBufferWidth" | "drawingBufferHeight" => Num(0.),
                        "getAttribLocation" => Num(-1.),
                        n if n.starts_with("get") || n.starts_with("create") => Null,
                        _ => Undefined,
                    });
                }
                if gl.surface.size != size {
                    gl.surface.resize(size);
                }
                match name {
                    "drawingBufferWidth" => Ok(Num(size[0] as f64)),
                    "drawingBufferHeight" => Ok(Num(size[1] as f64)),
                    "__list" => {
                        if !gl.surface.sync() {
                            gl.lose();
                            return Ok(ctx.make_array(vec![]));
                        }
                        let cmd = object(
                            ctx,
                            &[
                                ("op", Value::str("putImageData")),
                                ("iw", Num(size[0] as f64)),
                                ("ih", Num(size[1] as f64)),
                                ("dx", Num(0.)),
                                ("dy", Num(0.)),
                                (
                                    "b64",
                                    Value::str(primitives::base64_encode(&gl.surface.rgba)),
                                ),
                            ],
                        )?;
                        Ok(ctx.make_array(vec![cmd]))
                    }
                    "getExtension" => {
                        if !ctx
                            .coerce_string(arg(args, 0))?
                            .eq_ignore_ascii_case("OES_element_index_uint")
                        {
                            return Ok(Null);
                        }
                        gl.uint_indices = true;
                        ctx.member_get(&this, "__uintIndices")
                    }
                    _ => gl.call(ctx, name, args),
                }
            }),
        );
        if matches!(
            name,
            "__list" | "drawingBufferWidth" | "drawingBufferHeight"
        ) {
            ctx.define_accessor_value(&obj, name, Some(f), None, false);
        } else {
            hidden(ctx, &obj, name, f)?;
        }
    }
    hidden(ctx, el, "__webgl", obj.clone())?;
    register(ctx, obj, node)
}
