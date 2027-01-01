//! Software WebGL 2 renderer. Handles belong to a single context and
//! are identified by object identity, never by script-provided indices.
use super::*;
use lumen::embed::WeakObject;
mod arguments;
use arguments::list_length;
mod bindings;
mod shader;
mod surface;
mod uniforms;
mod version2;
use surface::{Fragment, Surface, Vertex};
type Color = [f32; 4];
type Rect = [i32; 4];
const MAX_POINT_SIZE: f32 = 64.;
const MAX_ATTRIBUTES: usize = 32;
const MAX_DRAW_VERTICES: usize = 1 << 16;
const MAX_DRAW_INDICES: usize = 1 << 20;
const MAX_BYTES: usize = 16 << 20;

// Contexts can outlive their canvas through a retained method. Count the
// backing states, not just the wrappers, and keep no strong references here.
#[derive(Default)]
struct Contexts {
    entries: RefCell<Vec<ContextEntry>>,
    results: RefCell<std::collections::HashMap<usize, QueryResult>>,
    pixels: Rc<std::cell::Cell<usize>>,
}

// Reserve a small drawing buffer for every WebGL 2 slot. Charge the
// remainder against a shared pool, without resizing any other canvas.
const REALM_PIXELS: usize = 12 * (MAX_BYTES / 4);
const WEBGL2_CONTEXTS: usize = 64;
const MIN_RESERVE: usize = 64 * 64;
const SHARED_PIXELS: usize = REALM_PIXELS - WEBGL2_CONTEXTS * MIN_RESERVE;
struct DrawingAllocation {
    total: Rc<std::cell::Cell<usize>>,
    pixels: usize,
    requested: [usize; 2],
    reserved: usize,
}
impl DrawingAllocation {
    fn reserve(&mut self, size: [usize; 2], allow_smaller: bool) -> Option<[usize; 2]> {
        self.reserve_format(size, allow_smaller, false)
    }
    fn reserve_format(
        &mut self,
        size: [usize; 2],
        allow_smaller: bool,
        float: bool,
    ) -> Option<[usize; 2]> {
        // The half-float canvas has a byte plane and four full-width
        // working channels. Account for both in the shared allocation.
        let units = if float { 5 } else { 1 };
        let others = self.total.get() - self.pixels;
        let available = (SHARED_PIXELS - others + self.reserved) / units;
        let [w, h] = size;
        let actual = if w * h <= available {
            size
        } else if allow_smaller {
            let scale = (available as f64 / (w * h) as f64).sqrt();
            // A thin canvas may have one dimension rounded up to one.
            let [w, h] = size.map(|d| ((d as f64 * scale) as usize).clamp(1, available));
            [w, h.min(available / w)]
        } else {
            return None;
        };
        self.requested = size;
        self.pixels = (actual[0] * actual[1] * units).saturating_sub(self.reserved);
        self.total.set(others + self.pixels);
        Some(actual)
    }
}
impl Drop for DrawingAllocation {
    fn drop(&mut self) {
        self.total.set(self.total.get() - self.pixels)
    }
}
struct ContextEntry {
    owner: WeakObject,
    canvas: WeakObject,
    state: std::rc::Weak<RefCell<Gl>>,
}
impl Contexts {
    fn lookup(&self, ctx: &Ctx, obj: &Value) -> Option<Rc<RefCell<Gl>>> {
        self.resolve(ctx, obj).map(|(state, _)| state)
    }
    // Accessing canvas is legal during argument conversion, including
    // while a GL command holds a mutable borrow of the rendering state.
    fn resolve(&self, ctx: &Ctx, obj: &Value) -> Option<(Rc<RefCell<Gl>>, Value)> {
        let entries = self.entries.borrow();
        let entry = entries.iter().find(|entry| {
            entry
                .owner
                .upgrade()
                .is_some_and(|v| ctx.values_strict_equal(&v, obj))
        })?;
        Some((entry.state.upgrade()?, entry.canvas.upgrade()?))
    }
    fn allocate(
        &self,
        owner: &Value,
        canvas: &Value,
        size: [usize; 2],
        allow_smaller: bool,
    ) -> Option<Rc<RefCell<Gl>>> {
        let mut states = self.entries.borrow_mut();
        states.retain(|state| state.state.strong_count() != 0);
        if states.len() >= WEBGL2_CONTEXTS {
            return None;
        }
        let mut allocation = DrawingAllocation {
            total: self.pixels.clone(),
            pixels: 0,
            requested: [0; 2],
            reserved: MIN_RESERVE,
        };
        let size = allocation.reserve(size, allow_smaller)?;
        let state = Rc::new(RefCell::new(Gl::new(size, allocation)));
        states.push(ContextEntry {
            owner: WeakObject::new(owner)?,
            canvas: WeakObject::new(canvas)?,
            state: Rc::downgrade(&state),
        });
        Some(state)
    }
}
fn valid_glsl_name(name: &str) -> bool {
    name.len() <= 1024
        && name.bytes().all(|b| {
            matches!(b,b'\t'..=b'\r'|b' '..=b'~')
                && !matches!(b, b'"' | b'$' | b'`' | b'@' | b'\\' | b'\'')
        })
}
const INVALID_ENUM: i32 = 0x500;
const INVALID_VALUE: i32 = 0x501;
const INVALID_OPERATION: i32 = 0x502;
const OUT_OF_MEMORY: i32 = 0x505;

// Bindings, attachments and VAOs refer to these slots by index. Keep the
// original wrapper alive while referenced so queries retain object identity
// even when the application drops its last reference after a bind.
struct Pool<T>(Vec<(Value, T)>);
impl<T> Default for Pool<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}
impl<T> Pool<T> {
    fn find(&self, ctx: &Ctx, obj: &Value) -> Option<usize> {
        obj.as_obj()?;
        self.0
            .iter()
            .position(|(wrapper, _)| ctx.values_strict_equal(wrapper, obj))
    }
    // For slots with no native references, release our own strong
    // reference before checking if the script still owns the wrapper.
    fn unreferenced(&mut self, i: usize) -> bool {
        let wrapper = &mut self.0[i].0;
        let owner = WeakObject::new(wrapper);
        *wrapper = Undefined;
        if let Some(obj) = owner.as_ref().and_then(WeakObject::upgrade) {
            *wrapper = obj;
            false
        } else {
            true
        }
    }
    // Native bindings and in-flight sessions can outlive the last reference
    // in script. Only recycle a slot once neither side can observe its owner.
    fn add_reusing(
        &mut self,
        ctx: &mut Ctx,
        name: &'static str,
        data: T,
        error: &mut i32,
        pinned: impl Fn(usize, &T) -> bool,
    ) -> Js {
        for i in 0..self.0.len() {
            if !pinned(i, &self[i]) && self.unreferenced(i) {
                let wrapper = instance(ctx, name)?;
                self.0[i] = (wrapper.clone(), data);
                return Ok(wrapper);
            }
        }
        self.add(ctx, name, data, error)
    }

    fn add(&mut self, ctx: &mut Ctx, name: &'static str, data: T, error: &mut i32) -> Js {
        if self.0.len() >= 1024 {
            if *error == 0 {
                *error = OUT_OF_MEMORY
            }
            return Ok(Null);
        }
        let obj = instance(ctx, name)?;
        self.0.push((obj.clone(), data));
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
    selection: version2::feedback::Selection,
    deleted: bool,
    validated: bool,
    bindings: std::collections::HashMap<String, usize>,
    stages: [Option<usize>; 2],
    // Draws borrow the linked executable through a shared handle. The
    // uniform setters normally retain exclusive ownership between draws.
    linked: Option<Rc<shader::Program>>,
    log: &'static str,
    generation: u64,
}

#[derive(Clone, Copy, Default)]
struct Attribute {
    enabled: bool,
    divisor: usize,
    normalized: bool,
    format: i32,
    integer: Option<bool>,
    raw_stride: i32,
    buffer: Option<usize>,
    components: usize,
    stride: usize,
    offset: usize,
}
#[derive(Default)]
struct Buffer {
    owner: Option<WeakObject>,
    usage: i32,
    deleted: bool,
    target: Option<i32>,
    bytes: Vec<u8>,
}
trait Owned {
    fn owner(&self) -> Option<&WeakObject>;
}
impl<T: Owned> Pool<T> {
    fn locate(&mut self, ctx: &Ctx, obj: &Value) -> Option<usize> {
        obj.as_obj()?;
        for (i, (wrapper, image)) in self.0.iter_mut().enumerate() {
            if ctx.values_strict_equal(wrapper, obj) {
                return Some(i);
            }
            if matches!(wrapper, Undefined)
                && image
                    .owner()
                    .and_then(WeakObject::upgrade)
                    .is_some_and(|w| ctx.values_strict_equal(&w, obj))
            {
                *wrapper = obj.clone();
                return Some(i);
            }
        }
        None
    }
}

impl Owned for Buffer {
    fn owner(&self) -> Option<&WeakObject> {
        self.owner.as_ref()
    }
}
struct Gl {
    v2: Option<Box<version2::State>>,
    surface: Surface,
    canvas_size: [usize; 2],
    allocation: DrawingAllocation,
    preserve: bool,
    canvas_node: Option<::dom::NodeId>,
    presented: Option<Vec<u8>>,
    scissor: Rect,
    error: i32,
    buffers: Pool<Buffer>,
    element: Option<usize>,
    uint_indices: bool,
    shaders: Pool<Shader>,
    programs: Pool<Program>,
    locations: uniforms::Locations,
    attrs: [Attribute; MAX_ATTRIBUTES],
    array: Option<usize>,
    current: Option<usize>,
    constants: [[f64; 4]; MAX_ATTRIBUTES],
    constant_types: [Option<bool>; MAX_ATTRIBUTES],
}
impl Gl {
    fn resize_canvas(&mut self, size: [usize; 2]) -> bool {
        let Some(size) = self.allocation.reserve_format(
            size,
            self.v2.is_some(),
            self.surface.class == version2::formats::Class::Float,
        ) else {
            return false;
        };
        self.canvas_size = self.allocation.requested;
        self.presented = None;
        self.surface.resize(size);
        true
    }
    fn new(size: [usize; 2], allocation: DrawingAllocation) -> Self {
        let surface = Surface::new(size);
        Self {
            v2: Some(Box::default()),
            scissor: surface.viewport,
            surface,
            canvas_size: allocation.requested,
            allocation,
            preserve: true,
            canvas_node: None,
            presented: None,
            error: 0,
            buffers: Pool::default(),
            element: None,
            uint_indices: true,
            shaders: Pool::default(),
            programs: Pool::default(),
            locations: uniforms::Locations::default(),
            attrs: [Attribute::default(); MAX_ATTRIBUTES],
            array: None,
            current: None,
            constants: [[0., 0., 0., 1.]; MAX_ATTRIBUTES],
            constant_types: [None; MAX_ATTRIBUTES],
        }
    }
    fn attribute_limit(&self) -> usize {
        if self.v2.is_some() {
            MAX_ATTRIBUTES
        } else {
            8
        }
    }
    fn fail(&mut self, error: i32) -> Js {
        if self.error == 0 {
            self.error = error
        }
        Ok(Undefined)
    }
    fn collect_programs(&mut self) {
        for i in 0..self.programs.0.len() {
            if self.current != Some(i) && !self.program_captured(i) && self.programs.unreferenced(i)
            {
                self.programs[i].deleted = true;
                self.release_program(i);
            }
        }
    }
    fn new_program(&mut self, ctx: &mut Ctx) -> Js {
        self.collect_programs();
        if let Some((wrapper, program)) = self
            .programs
            .0
            .iter_mut()
            .find(|(v, _)| matches!(v, Undefined))
        {
            let obj = instance(ctx, "WebGLProgram")?;
            *wrapper = obj.clone();
            // Keep the generation monotonic across slot reuse so stale
            // uniform locations cannot identify this program.
            program.deleted = false;
            return Ok(obj);
        }
        self.programs
            .add(ctx, "WebGLProgram", Program::default(), &mut self.error)
    }
    fn new_shader(&mut self, ctx: &mut Ctx, vertex: bool) -> Js {
        self.collect_programs();
        let mut attached = [false; 1024];
        for (_, p) in &self.programs.0 {
            for i in p.stages.iter().flatten() {
                attached[*i] = true;
            }
        }
        let mut slot = None;
        for (i, pinned) in attached.iter().enumerate().take(self.shaders.0.len()) {
            if !pinned && self.shaders.unreferenced(i) {
                self.shaders[i] = Shader::default();
                slot = Some(i);
            }
        }
        let shader = Shader {
            vertex,
            ..Default::default()
        };
        if let Some(i) = slot {
            let obj = instance(ctx, "WebGLShader")?;
            self.shaders.0[i] = (obj.clone(), shader);
            return Ok(obj);
        }
        self.shaders
            .add(ctx, "WebGLShader", shader, &mut self.error)
    }
    fn program_live(&self, i: usize) -> bool {
        !self.programs[i].deleted || self.current == Some(i)
    }
    fn shader_live(&self, i: usize) -> bool {
        !self.shaders[i].deleted
            || self
                .programs
                .0
                .iter()
                .any(|(_, p)| p.stages.contains(&Some(i)))
    }
    fn release_shader(&mut self, i: usize) {
        if !self.shader_live(i) {
            self.shaders[i].source = String::new();
            self.shaders[i].compiled = None
        }
    }
    fn release_program(&mut self, i: usize) {
        if self.program_live(i) {
            return;
        }
        let generation = self.programs[i].generation;
        let old = std::mem::replace(
            &mut self.programs[i],
            Program {
                generation,
                deleted: true,
                ..Default::default()
            },
        );
        for j in old.stages.into_iter().flatten() {
            self.release_shader(j)
        }
    }
    fn switch_program(&mut self, next: Option<usize>) {
        if let Some(i) = std::mem::replace(&mut self.current, next) {
            self.release_program(i)
        }
    }
    fn link(&mut self, index: usize) {
        let p = &mut self.programs[index];
        p.generation += 1;
        p.validated = false;
        p.linked = None;
        let [Some(v), Some(f)] = p
            .stages
            .map(|id| id.and_then(|i| self.shaders[i].compiled.clone()))
        else {
            p.log = "Missing compiled vertex or fragment shader";
            return;
        };
        match shader::Program::link(v, f, &p.bindings) {
            Ok(mut linked) => {
                if !p.selection.apply(&mut linked) {
                    p.log = "Invalid transform feedback varying";
                    return;
                }
                p.linked = Some(Rc::new(linked));
                p.log = "";
            }
            Err(log) => p.log = log,
        }
    }
    fn draw(
        &mut self,
        mode: i32,
        first: i32,
        count: i32,
        index_bytes: Option<usize>,
        instances: i32,
    ) -> Js {
        if !self.surface.tests.compatible_faces() && self.attachment_bits()[1] != 0 {
            return self.fail(INVALID_OPERATION);
        }
        if first < 0 || count < 0 || instances < 0 {
            return self.fail(INVALID_VALUE);
        }
        if let Some(width) = index_bytes.filter(|_| self.v2.is_some()) {
            let Some(i) = self.element else {
                return self.fail(INVALID_OPERATION);
            };
            if !(first as usize).is_multiple_of(width)
                || count > 0
                    && first as u64 + count as u64 * width as u64
                        > self.buffers[i].bytes.len() as u64
            {
                return self.fail(INVALID_OPERATION);
            }
        }
        let submitted = i64::from(count) * i64::from(instances);
        let remap =
            self.v2.is_some() && index_bytes.is_some() && submitted > MAX_DRAW_VERTICES as i64;
        // Independent primitives can be streamed in complete batches.
        // Strips and fans need connectivity across batch boundaries.
        let stream = self.v2.is_some()
            && matches!(mode, 0 | 1 | 4)
            && index_bytes.is_none()
            && !self.capturing();
        let limit = if stream || (remap && count as usize <= MAX_DRAW_INDICES) {
            1 << 22
        } else {
            MAX_DRAW_VERTICES
        };
        if submitted > limit as i64 {
            return self.fail(if self.capturing() {
                INVALID_OPERATION
            } else {
                OUT_OF_MEMORY
            });
        }
        let Some(p) = self.current.and_then(|i| self.programs[i].linked.clone()) else {
            return self.fail(INVALID_OPERATION);
        };
        if index_bytes.is_some() && self.capturing() {
            return self.fail(INVALID_OPERATION);
        }
        if submitted == 0 && self.v2.is_none() {
            return Ok(Undefined);
        }
        let first = first as usize;
        let count = count as usize;
        if self.v2.is_some() && self.attrs.iter().any(|a| a.enabled && a.buffer.is_none()) {
            return self.fail(INVALID_OPERATION);
        }
        let mut arrays = p.locations.map(|location| self.attrs[location]);
        for (index, array) in arrays
            .iter_mut()
            .enumerate()
            .take(p.vertex.attributes.len())
        {
            if !p.vertex.active[index] {
                array.enabled = false;
                continue;
            }
            let kind = if array.enabled {
                array.integer
            } else {
                self.constant_types[p.locations[index]]
            };
            if kind != p.vertex.integer[index] {
                return self.fail(INVALID_OPERATION);
            }
        }
        let attrs = &arrays[..p.vertex.attributes.len()];
        let Some(blocks) = version2::uniform_data(self, &p) else {
            return self.fail(INVALID_OPERATION);
        };
        let textures = match self.textures(&p) {
            Ok(t) => t,
            Err(code) => return self.fail(code),
        };
        let mut capture = match self.prepare_capture(
            &p,
            mode,
            count,
            instances as usize,
            index_bytes.is_some(),
        ) {
            Ok(c) => c,
            Err(e) => return self.fail(e),
        };
        let targets = self.draw_targets();
        let discard = self.v2.as_ref().is_some_and(|v| v.discard());
        if !discard
            && self.surface.tests.color_mask.iter().any(|v| *v)
            && targets.iter().enumerate().any(|(slot, enabled)| {
                if !enabled {
                    return false;
                }
                let kind = p.fragment.color_types[slot];
                p.fragment_expr(slot).is_none()
                    || self.draw_surface(slot).is_some_and(|s| match s.class {
                        version2::formats::Class::Signed => kind != shader::Kind::Int,
                        version2::formats::Class::Unsigned => kind != shader::Kind::Uint,
                        _ => kind != shader::Kind::Float,
                    })
            })
        {
            return self.fail(INVALID_OPERATION);
        }
        // Empty WebGL 2 draws still validate program, VAO, buffer bindings
        // and framebuffer state. Only vertex fetch and rasterization disappear.
        // Do not allocate count indices when the instance count is zero.
        if submitted == 0 {
            return Ok(Undefined);
        }
        // Decode the indices once, then validate the largest referenced vertex
        // against all enabled arrays before dereferencing any vertex pointer.
        let mut indices: Vec<usize> = if let Some(width) = index_bytes {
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
        // Fixed-index restart is always active for indexed WebGL 2 draws.
        let mut restart = index_bytes
            .filter(|_| self.v2.is_some())
            .map(|width| (u32::MAX >> (32 - width * 8)) as usize);
        let Some(max) = indices
            .iter()
            .copied()
            .filter(|&i| Some(i) != restart)
            .max()
        else {
            return Ok(Undefined);
        };
        // Validate every enabled input before drawing even the first pixel.
        for attr in attrs.iter().filter(|a| a.enabled) {
            let Some(buffer) = attr.buffer else {
                return self.fail(INVALID_OPERATION);
            };
            let last = (instances as usize - 1)
                .checked_div(attr.divisor)
                .unwrap_or(max)
                .checked_mul(attr.stride)
                .and_then(|x| x.checked_add(attr.offset + attr.byte_size()));
            if last.is_none_or(|n| n > self.buffers[buffer].bytes.len()) {
                return self.fail(INVALID_OPERATION);
            }
        }
        let last = targets.iter().rposition(|&enabled| enabled).unwrap_or(0);
        let mut budget = 16 << 20;
        // Large element buffers often reuse a small set of vertices. Shade
        // each distinct index once per instance and keep restart markers
        // in the primitive stream. Indexed capture was rejected above.
        let mut order = Vec::new();
        // If no per-instance input changes, an opaque redraw is idempotent.
        // Retain exactly the instances at which any divisor advances.
        let collapse = remap
            && instances > 1
            && !p.vertex.builtins.contains(&"gl_InstanceID")
            && !self.surface.blend.enabled
            && !self.surface.depth_test
            && !self.surface.tests.stencil;
        let mut instance_ids = Vec::new();
        if collapse {
            let mut i = 0;
            while i < instances as usize {
                instance_ids.push(i);
                i = attrs
                    .iter()
                    .filter(|a| a.enabled && a.divisor != 0)
                    .map(|a| i.saturating_add(a.divisor - i % a.divisor))
                    .min()
                    .unwrap_or(instances as usize);
            }
        }
        let runs = if collapse {
            instance_ids.len()
        } else {
            instances as usize
        };
        if remap {
            let mut slots = std::collections::HashMap::new();
            let mut unique = Vec::new();
            for index in &mut indices {
                if Some(*index) == restart {
                    *index = usize::MAX;
                    continue;
                }
                *index = *slots.entry(*index).or_insert_with(|| {
                    unique.push(*index);
                    unique.len() - 1
                });
                // The same vertex storage is reused for each instance.
                if unique.len() > MAX_DRAW_VERTICES {
                    return self.fail(OUT_OF_MEMORY);
                }
            }
            order = std::mem::replace(&mut indices, unique);
            restart = None;
        }
        let mut vertices = Vec::with_capacity(indices.len().min(MAX_DRAW_VERTICES));
        let mut samples = shader::sample_buffer();
        let mut registers = Vec::new();
        let batch_size = if stream && mode == 4 && indices.len() > MAX_DRAW_VERTICES {
            MAX_DRAW_VERTICES / 3 * 3
        } else {
            MAX_DRAW_VERTICES
        };
        for run in 0..runs {
            let instance = if collapse { instance_ids[run] } else { run };
            for group in indices
                .split(|&i| Some(i) == restart)
                .flat_map(|group| group.chunks(batch_size))
            {
                vertices.clear();
                for &vertex in group {
                    let mut inputs = p.locations.map(|i| self.constants[i]);
                    for (input, attr) in inputs.iter_mut().zip(attrs).filter(|(_, a)| a.enabled) {
                        let index = instance.checked_div(attr.divisor).unwrap_or(vertex);
                        let offset = attr.offset + index * attr.stride;
                        *input = attr.read(&self.buffers[attr.buffer.unwrap()].bytes[offset..]);
                    }
                    let sample =
                        |unit, op, coord, lod, ty| textures.lookup(unit, op, coord, lod, ty);
                    let stage =
                        shader::Inputs::vertex(&inputs, &p.uniforms, &blocks[0], instance, vertex)
                            .with_depth_range(self.surface.tests.range)
                            .sample(&p.vertex, None, &mut samples, &sample);
                    stage.run_vertex(&p.vertex, &mut registers);
                    let eval =
                        |expr: &shader::Expr, kind| stage.eval_output(expr, kind, &registers);
                    if let Some(c) = &mut capture {
                        self.capture_vertex(c, &p, vertices.len(), eval)
                    }
                    let position = eval(&p.vertex.output, shader::Kind::Float);
                    let mut varyings = shader::Varyings::default();
                    for (slot, kind, expr) in &p.vertex.varying_out {
                        varyings[*slot] = eval(expr, *kind);
                    }
                    let point_size = if mode == 0 {
                        p.vertex
                            .point_size
                            .as_ref()
                            .map_or(1., |expr| eval(expr, shader::Kind::Float)[0])
                    } else {
                        1.
                    };
                    vertices.push(Vertex {
                        point_size,
                        position,
                        varyings,
                    });
                }
                if discard {
                    continue;
                }
                // Transform feedback above still observes every submitted vertex.
                if self.v2.is_some()
                    && mode == 4
                    && !remap
                    && vertices.len() >= 1024
                    && p.vertex.varying_out.is_empty()
                {
                    self.surface.compact_opaque_triangles(&mut vertices);
                }
                if !remap {
                    order.clear();
                    order.extend(0..vertices.len());
                }
                // Evaluate the fragment expression after perspective-correct
                // interpolation, including nonlinear operations on varyings.
                let full_quad =
                    self.v2.is_some() && mode == 4 && !remap && Surface::covers_viewport(&vertices);
                let dense = self.v2.is_some() && mode == 4 && !remap && vertices.len() >= 1024;
                let mut passed = false;
                for (slot, enabled) in targets.iter().enumerate().take(last + 1) {
                    // Keep a depth-only pass even when all color writes are disabled.
                    if !enabled && slot != last {
                        continue;
                    }
                    let solid = if full_quad || dense {
                        p.constant_color(slot, &blocks[1], |unit| textures.constant_2d(unit))
                    } else {
                        None
                    };
                    let mut shade = |varying: [shader::Interpolants<'_>; 3], position| {
                        p.shade(
                            slot,
                            varying,
                            position,
                            &blocks[1],
                            &mut samples,
                            |unit, op, coord, lod, ty| textures.lookup(unit, op, coord, lod, ty),
                        )
                    };
                    if !self.rasterize(slot, slot == last, |s| {
                        s.passed = false;
                        s.flat = p.vertex.flat;
                        if dense {
                            if let Some(ok) = solid
                                .and_then(|color| s.solid_triangles(&vertices, color, &mut budget))
                            {
                                passed |= s.passed;
                                return ok;
                            }
                        }
                        if full_quad
                            && solid.is_some_and(|color| s.fill_viewport(color, &mut budget))
                        {
                            passed |= s.passed;
                            return true;
                        }
                        let ok = order.split(|&i| i == usize::MAX).all(|group| {
                            s.primitives(mode, &vertices, group, &mut budget, &mut shade)
                        });
                        passed |= s.passed;
                        ok
                    }) {
                        return self.fail(OUT_OF_MEMORY);
                    }
                }
                if passed {
                    self.sample_passed()
                }
            }
        }
        if let Some(c) = capture {
            self.finish_capture(c)
        }
        Ok(Undefined)
    }
}

const RESOURCE_TYPES: &[&str] = &[
    "WebGLVertexArrayObject",
    "WebGLSampler",
    "WebGLSync",
    "WebGLTransformFeedback",
    "WebGLQuery",
    "WebGLTexture",
    "WebGLFramebuffer",
    "WebGLRenderbuffer",
    "WebGLShader",
    "WebGLProgram",
    "WebGLBuffer",
];

fn instance(ctx: &mut Ctx, name: &'static str) -> Js {
    let value = super::instance(ctx, name)?;
    if RESOURCE_TYPES.contains(&name) || name == "WebGLUniformLocation" {
        webgl::lifetime::mark(ctx, &value, name);
    }
    Ok(value)
}

// Reflection objects are snapshots. They can outlive both the program
// and the context without keeping either alive.
struct QueryResult {
    owner: WeakObject,
    interface: &'static str,
    fields: [Value; 3],
}

fn query_result(ctx: &mut Ctx, interface: &'static str, fields: [Value; 3]) -> Js {
    let obj = instance(ctx, interface)?;
    let contexts = ctx
        .realm_resource_for_host::<Contexts>(&ctx.global_this())
        .unwrap();
    let mut results = contexts.results.borrow_mut();
    if results.len() == results.capacity() {
        results.retain(|_, result| result.owner.upgrade().is_some());
    }
    results.insert(
        ctx.object_addr(&obj).unwrap(),
        QueryResult {
            owner: WeakObject::new(&obj).unwrap(),
            interface,
            fields,
        },
    );
    Ok(obj)
}

fn active_info(ctx: &mut Ctx, name: &str, size: usize, ty: i32) -> Js {
    query_result(
        ctx,
        "WebGLActiveInfo",
        [Value::str(name), Num(size as f64), Num(ty.into())],
    )
}

fn install_query_results(ctx: &mut Ctx) -> Js<()> {
    for (interface, fields) in [
        ("WebGLActiveInfo", ["name", "size", "type"]),
        (
            "WebGLShaderPrecisionFormat",
            ["rangeMin", "rangeMax", "precision"],
        ),
    ] {
        let proto = prototype(ctx, interface)?;
        for (i, field) in fields.into_iter().enumerate() {
            let get = ctx.new_native_fn(
                &format!("get {field}"),
                0,
                Rc::new(move |ctx, this, _| {
                    ctx.realm_resource_for_host::<Contexts>(&ctx.global_this())
                        .and_then(|contexts| {
                            let key = ctx.object_addr(&this)?;
                            let results = contexts.results.borrow();
                            let result = results.get(&key)?;
                            (result.interface == interface).then(|| result.fields[i].clone())
                        })
                        .ok_or_else(|| {
                            ctx.make_error("TypeError", "Invalid WebGL query result receiver")
                        })
                }),
            );
            ctx.define_accessor_value(&proto, field, Some(get), None, true);
        }
    }
    Ok(())
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    ctx.set_realm_resource_for_host(&ctx.global_this(), Rc::new(Contexts::default()));
    let data_view = prototype(ctx, "DataView")?;
    let u8 = prototype(ctx, "Uint8Array")?;
    let typed = ctx.prototype_of(&u8);
    let object = global(ctx, "Object")?;
    let descriptor = ctx.member_get(&object, "getOwnPropertyDescriptor")?;
    let symbol = global(ctx, "Symbol")?;
    let tag = ctx.member_get(&symbol, "toStringTag")?;
    for (proto, field, key) in [
        (&data_view, Value::str("buffer"), "webgl.view.buffer"),
        (&data_view, Value::str("byteOffset"), "webgl.view.offset"),
        (&data_view, Value::str("byteLength"), "webgl.view.length"),
        (&typed, Value::str("buffer"), "webgl.typed.buffer"),
        (&typed, Value::str("byteOffset"), "webgl.typed.offset"),
        (&typed, Value::str("byteLength"), "webgl.typed.bytes"),
        (&typed, Value::str("length"), "webgl.typed.length"),
        (&typed, tag, "webgl.typed.tag"),
    ] {
        let desc = ctx.invoke(descriptor.clone(), Undefined, &[proto.clone(), field])?;
        let get = ctx.member_get(&desc, "get")?;
        ctx.set_realm_value_for_host(&ctx.global_this(), key, get);
    }
    let api = wrappers::Interfaces::new(ctx)?;
    let interface = "WebGL2RenderingContext";
    api.install(ctx, interface, None, true)?;
    install_query_results(ctx)?;
    for name in [
        "WebGLVertexArrayObject",
        "WebGLSampler",
        "WebGLSync",
        "WebGLTransformFeedback",
        "WebGLQuery",
    ] {
        api.install(ctx, name, Some("WebGLObject"), true)?;
    }
    let proto = prototype(ctx, interface)?;
    install_methods(ctx, &proto, None)?;
    api.constants(ctx, interface, &[("INVALID_INDEX", u32::MAX)])?;
    api.constants(ctx, interface, version2::enums::ENUMS)?;
    api.constants(ctx, interface, version2::CONSTANTS)?;
    api.constants(ctx, interface, bindings::CONSTANTS)?;
    Ok(())
}

fn attached(doc: &::dom::Document, node: Option<::dom::NodeId>) -> bool {
    let Some(mut id) = node else { return false };
    for _ in 0..doc.len() {
        if id.0 >= doc.len() {
            return false;
        }
        if id == doc.root() {
            return true;
        }
        let Some(parent) = doc.get(id).parent else {
            return false;
        };
        id = parent;
    }
    false
}

// The DOM keeps attached canvas wrappers alive. Do not root detached
// WebGL 2 contexts in the compositor's persistent command list.
pub(super) fn paint_contexts(ctx: &mut Ctx) -> Vec<(Value, Value)> {
    let Some(contexts) = ctx.realm_resource_for_host::<Contexts>(&ctx.global_this()) else {
        return Vec::new();
    };
    let host = host_state(ctx);
    let doc = host.doc.borrow();
    let entries = contexts.entries.borrow();
    entries
        .iter()
        .filter_map(|entry| {
            let state = entry.state.upgrade()?;
            let gl = state.try_borrow().ok()?;
            if !attached(&doc, gl.canvas_node) {
                return None;
            }
            Some((entry.owner.upgrade()?, entry.canvas.upgrade()?))
        })
        .collect()
}

// A compositor consumes a snapshot. Keep it for subsequent paints while
// scripts see a fresh drawing buffer, with GL state and FBOs unchanged.
pub(crate) fn present(ctx: &mut Ctx) {
    let Some(contexts) = ctx.realm_resource_for_host::<Contexts>(&ctx.global_this()) else {
        return;
    };
    let host = host_state(ctx);
    let doc = host.doc.borrow();
    for entry in contexts.entries.borrow().iter() {
        let Some(state) = entry.state.upgrade() else {
            continue;
        };
        let Ok(mut gl) = state.try_borrow_mut() else {
            continue;
        };
        if gl.preserve || !gl.changed() {
            continue;
        }
        if attached(&doc, gl.canvas_node) {
            gl.presented = Some(gl.surface.canvas_pixels());
            let size = gl.surface.size;
            gl.surface.resize(size);
            gl.surface.dirty = false;
            for sample in &mut gl.surface.extra {
                sample.dirty = false;
            }
        }
    }
}
impl Gl {
    fn changed(&self) -> bool {
        self.surface.dirty || self.surface.extra.iter().any(|s| s.dirty)
    }
    fn display_pixels(&self) -> std::borrow::Cow<'_, [u8]> {
        if !self.changed() {
            if let Some(snapshot) = &self.presented {
                return std::borrow::Cow::Borrowed(snapshot);
            }
        }
        std::borrow::Cow::Owned(self.surface.canvas_pixels())
    }
}

fn drawing_size(size: [i32; 2]) -> [usize; 2] {
    let [w, h] = size.map(|d| d.clamp(1, 4096) as usize);
    // Limit only the drawing buffer. The DOM attributes remain unchanged.
    let scale = ((MAX_BYTES / 4) as f64 / (w * h) as f64).sqrt().min(1.);
    [w, h].map(|d| ((d as f64 * scale) as usize).max(1))
}

fn size(ctx: &mut Ctx, el: &Value) -> Js<[usize; 2]> {
    Ok(drawing_size([
        int(number(ctx, el, "width")?),
        int(number(ctx, el, "height")?),
    ]))
}
pub(super) fn reset(ctx: &Ctx, gl: &Value, dimensions: Option<[i32; 2]>) {
    let Some(contexts) = ctx.realm_resource_for_host::<Contexts>(&ctx.global_this()) else {
        return;
    };
    if let Some(state) = contexts.lookup(ctx, gl) {
        if let Ok(mut state) = state.try_borrow_mut() {
            if let Some(size) = dimensions {
                // Reassigning an unchanged dimension preserves all planes.
                // An explicit drawingBufferStorage size can still differ
                // from the canvas even when the DOM dimensions are unchanged.
                let size = drawing_size(size);
                if size != state.canvas_size || size != state.allocation.requested {
                    state.resize_canvas(size);
                }
            } else {
                // Transferring the bitmap replaces storage at its current size.
                let size = state.surface.size;
                state.presented = None;
                state.surface.resize(size);
            }
        }
    }
}
pub(super) fn snapshot(
    ctx: &Ctx,
    gl: &Value,
    dimensions: [i32; 2],
) -> Option<(Vec<u8>, &'static str)> {
    let size = bounded_size(dimensions)?;
    let contexts = ctx.realm_resource_for_host::<Contexts>(&ctx.global_this())?;
    let state = contexts.lookup(ctx, gl)?;
    let mut state = state.try_borrow_mut().ok()?;
    if state.canvas_size != size && !state.resize_canvas(size) {
        return None;
    }
    Some((
        state.surface.canvas_pixels_at(size),
        state.surface.color_space(),
    ))
}
pub(super) fn bounded_size(size: [i32; 2]) -> Option<[usize; 2]> {
    let [w, h] = size.map(|x| x as usize);
    (w <= 4096 && h <= 4096 && w * h <= MAX_BYTES / 4).then_some([w, h])
}

pub(super) fn create(ctx: &mut Ctx, el: &Value, options: &Value) -> Js {
    if flag(ctx, el, "__ctx2d")? || flag(ctx, el, "__transferred")? {
        return Ok(Null);
    }
    let saved = ctx.member_get(el, "__webgl")?;
    if saved.boolean_value(ctx) {
        return Ok(
            if ctx
                .realm_resource_for_host::<Contexts>(&ctx.global_this())
                .is_some_and(|contexts| contexts.lookup(ctx, &saved).is_some())
            {
                saved
            } else {
                Null
            },
        );
    }
    let has_options = !matches!(options, Null | Undefined);
    if has_options && options.as_obj().is_none() {
        return Err(ctx.make_error("TypeError", "Expected WebGL context attributes"));
    }
    let option = |ctx: &mut Ctx, name: &str, default: bool| -> Js<bool> {
        if !has_options {
            return Ok(default);
        }
        let v = ctx.member_get(options, name)?;
        Ok(if matches!(v, Undefined) {
            default
        } else {
            v.boolean_value(ctx)
        })
    };
    // Web IDL reads dictionary members in lexicographic order. This CPU
    // renderer cannot switch GPUs or present outside the compositor.
    let alpha = option(ctx, "alpha", true)?;
    let antialias = option(ctx, "antialias", true)?;
    let depth = option(ctx, "depth", true)?;
    option(ctx, "desynchronized", false)?;
    let require_acceleration = option(ctx, "failIfMajorPerformanceCaveat", false)?;
    if has_options {
        let power = ctx.member_get(options, "powerPreference")?;
        if !matches!(power, Undefined)
            && !matches!(
                ctx.coerce_string(&power)?.as_ref(),
                "default" | "low-power" | "high-performance"
            )
        {
            return Err(ctx.make_error("TypeError", "Invalid WebGL power preference"));
        }
    }
    let premultiplied = option(ctx, "premultipliedAlpha", true)?;
    let preserve = option(ctx, "preserveDrawingBuffer", false)?;
    let stencil = option(ctx, "stencil", false)?;
    // Option getters can call getContext on this same canvas.
    if flag(ctx, el, "__webgl")? || flag(ctx, el, "__ctx2d")? || flag(ctx, el, "__transferred")? {
        return create(ctx, el, &Undefined);
    }
    if require_acceleration {
        crate::events::dispatch::webgl_creation_error(
            ctx,
            el,
            "Only software WebGL 2 rendering is available",
        )?;
        return Ok(Null);
    }
    let initial = size(ctx, el)?;
    let node = ctx.member_get(el, "__node")?.as_num_opt().unwrap_or(-1.);
    let obj = instance(ctx, "WebGL2RenderingContext")?;
    {
        // A traced edge keeps the original canvas alive even if script
        // shadows the prototype getter. The Rust state holds only a weak edge.
        let key = ctx.new_symbol(None);
        let desc = ctx.new_object_with_proto(&Null);
        ctx.member_set(&desc, "value", el.clone())?;
        ctx.invoke(
            collections::root(ctx, "browser.defineProperty"),
            Undefined,
            &[obj.clone(), key, desc],
        )?;
    }
    hidden(ctx, &obj, "__nodeId", Num(node))?;
    let Some(contexts) = ctx.realm_resource_for_host::<Contexts>(&ctx.global_this()) else {
        return Ok(Null);
    };
    let Some(shared) = contexts.allocate(&obj, el, initial, false).or_else(|| {
        // A canvas and its context reference each other. Reclaim unreachable
        // cycles before rejecting a request at the context or pixel limit.
        ctx.collect_garbage_for_host();
        contexts.allocate(&obj, el, initial, true)
    }) else {
        crate::events::dispatch::webgl_creation_error(ctx, el, "WebGL 2 context limit reached")?;
        return Ok(Null);
    };
    {
        let mut gl = shared.borrow_mut();
        gl.preserve = preserve;
        gl.canvas_node = (node >= 0.).then_some(::dom::NodeId(node as usize));
        gl.surface.premultiplied = premultiplied;
        gl.surface
            .configure_canvas(alpha, depth, stencil, antialias);
    }
    install_methods(ctx, &obj, Some(shared))?;

    hidden(ctx, el, "__webgl", obj.clone())?;
    Ok(obj)
}

fn install_methods(ctx: &mut Ctx, obj: &Value, shared: Option<Rc<RefCell<Gl>>>) -> Js<()> {
    if shared.is_none() {
        let get = ctx.new_native_fn(
            "get canvas",
            0,
            Rc::new(|ctx, this, _| {
                ctx.realm_resource_for_host::<Contexts>(&ctx.global_this())
                    .and_then(|c| c.resolve(ctx, &this))
                    .map(|(_, canvas)| canvas)
                    .ok_or_else(|| ctx.make_error("TypeError", "Invalid WebGL receiver"))
            }),
        );
        ctx.define_accessor_value(obj, "canvas", Some(get), None, true);
        for name in ["drawingBufferColorSpace", "unpackColorSpace"] {
            let access = move |ctx: &mut Ctx, this: Value, value: Option<&Value>| -> Js {
                let state = ctx
                    .realm_resource_for_host::<Contexts>(&ctx.global_this())
                    .and_then(|c| c.lookup(ctx, &this))
                    .ok_or_else(|| ctx.make_error("TypeError", "Invalid WebGL receiver"))?;
                let update = if let Some(value) = value {
                    match ctx.coerce_string(value)?.as_ref() {
                        "srgb" => Some(false),
                        "display-p3" => Some(true),
                        _ => return Ok(Undefined),
                    }
                } else {
                    None
                };
                let mut gl = state.try_borrow_mut().map_err(|_| {
                    exception(ctx, "InvalidStateError", "Reentrant WebGL operation")
                })?;
                if name == "unpackColorSpace" {
                    let slot = &mut gl.v2.as_mut().unwrap().unpack_p3;
                    if let Some(v) = update {
                        *slot = v;
                        return Ok(Undefined);
                    }
                    return Ok(Value::str(if *slot { "display-p3" } else { "srgb" }));
                }
                if let Some(v) = update {
                    if gl.surface.display_p3 != v {
                        gl.surface.display_p3 = v;
                        gl.presented = None;
                        let size = gl.surface.size;
                        gl.surface.resize(size);
                    }
                    Ok(Undefined)
                } else {
                    Ok(Value::str(gl.surface.color_space()))
                }
            };
            let get = ctx.new_native_fn(
                name,
                0,
                Rc::new(move |ctx, this, _| access(ctx, this, None)),
            );
            let set = ctx.new_native_fn(
                name,
                1,
                Rc::new(move |ctx, this, args| access(ctx, this, Some(arg(args, 0)))),
            );
            ctx.define_accessor_value(obj, name, Some(get), Some(set), true);
        }
    }
    let extra = version2::METHODS;
    for &(name, n) in bindings::METHODS.iter().chain(extra) {
        if (name == "__list") != shared.is_some() {
            continue;
        }
        let keep_alive = shared.clone();
        let f = ctx.new_native_fn(
            name,
            n,
            Rc::new(move |ctx, this, args| {
                if args.len() < n {
                    let ctor = global(ctx, "TypeError")?;
                    return Err(ctx.construct_value(ctor, &[Value::str("Missing WebGL argument")])?);
                }
                let Some(contexts) = ctx.realm_resource_for_host::<Contexts>(&ctx.global_this())
                else {
                    return Err(exception(ctx, "TypeError", "Invalid WebGL realm"));
                };
                let Some((state, canvas)) = contexts.resolve(ctx, &this) else {
                    let ctor = global(ctx, "TypeError")?;
                    return Err(ctx.construct_value(ctor, &[Value::str("Invalid WebGL receiver")])?);
                };
                // The canvas list getter keeps the native storage alive with
                // its JS wrapper. Shared prototype methods retain no contexts.
                let _ = &keep_alive;
                let normalized = arguments::convert(ctx, name, n, args)?;
                let args = normalized.as_deref().unwrap_or(args);
                let mut gl = state.try_borrow_mut().map_err(|_| {
                    exception(ctx, "InvalidStateError", "Reentrant WebGL operation")
                })?;
                let size = size(ctx, &canvas)?;
                if gl.canvas_size != size && !gl.resize_canvas(size) {
                    gl.resize_canvas([0, 0]);
                }
                let size = gl.surface.size;
                match name {
                    "drawingBufferFormat" => Ok(Num(gl.surface.drawing_format() as f64)),
                    "drawingBufferStorage" => {
                        let [format, w, h] = [0, 1, 2].map(|i| int(args[i].as_num_opt().unwrap()));
                        if gl.surface.channels == 3 {
                            return gl.fail(INVALID_OPERATION);
                        }
                        let float = format == version2::formats::RGBA16F
                            && gl.v2.as_ref().unwrap().float_color();
                        if !float && !matches!(format, version2::RGBA8 | version2::SRGB8_ALPHA8) {
                            return gl.fail(INVALID_ENUM);
                        }
                        if !(0..=4096).contains(&w) || !(0..=4096).contains(&h) {
                            return gl.fail(INVALID_VALUE);
                        }
                        let Some(actual) =
                            gl.allocation
                                .reserve_format(drawing_size([w, h]), true, float)
                        else {
                            return gl.fail(OUT_OF_MEMORY);
                        };
                        gl.presented = None;
                        gl.surface.class = if float {
                            version2::formats::Class::Float
                        } else {
                            version2::formats::Class::Unorm
                        };
                        gl.surface.bits = if float { [16; 4] } else { [8; 4] };
                        gl.surface.srgb = format == version2::SRGB8_ALPHA8;
                        gl.surface.resize(actual);
                        Ok(Undefined)
                    }
                    "drawingBufferWidth" => Ok(Num(size[0] as f64)),
                    "drawingBufferHeight" => Ok(Num(size[1] as f64)),
                    "__list" => {
                        let size = gl.canvas_size;
                        let pixels = if size == gl.surface.size {
                            gl.display_pixels()
                        } else {
                            std::borrow::Cow::Owned(surface::scale_pixels(
                                &gl.display_pixels(),
                                gl.surface.size,
                                size,
                            ))
                        };
                        let cmd = object(
                            ctx,
                            &[
                                ("op", Value::str("putImageData")),
                                ("iw", Num(size[0] as f64)),
                                ("ih", Num(size[1] as f64)),
                                ("dx", Num(0.)),
                                ("dy", Num(0.)),
                                ("b64", Value::str(primitives::base64_encode(&pixels))),
                            ],
                        )?;
                        Ok(ctx.make_array(vec![cmd]))
                    }
                    "getExtension" => {
                        let name = ctx.coerce_string(arg(args, 0))?;
                        gl.v2.as_mut().unwrap().extension(ctx, &name)
                    }
                    _ => gl.call(ctx, name, args),
                }
            }),
        );
        if matches!(
            name,
            "__list" | "drawingBufferFormat" | "drawingBufferWidth" | "drawingBufferHeight"
        ) {
            ctx.define_accessor_value(obj, name, Some(f), None, name != "__list");
        } else {
            ctx.member_set(obj, name, f)?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webgl2_pixel_pressure_reduces_only_the_requested_buffer() {
        let total = Rc::new(std::cell::Cell::new(SHARED_PIXELS));
        let mut allocation = DrawingAllocation {
            total: total.clone(),
            reserved: MIN_RESERVE,
            pixels: 0,
            requested: [0; 2],
        };
        assert_eq!(allocation.reserve([2048; 2], false), None);
        assert_eq!(allocation.reserve([2048; 2], true), Some([64; 2]));
        assert_eq!(allocation.requested, [2048; 2]);
        assert_eq!(total.get(), SHARED_PIXELS);
        total.set(SHARED_PIXELS - 3 * MIN_RESERVE);
        assert_eq!(allocation.reserve([1024, 256], true), Some([256, 64]));
        assert_eq!(total.get(), SHARED_PIXELS);
        drop(allocation);
        assert_eq!(total.get(), SHARED_PIXELS - 3 * MIN_RESERVE);
        let red = [255, 0, 0, 255];
        let blue = [0, 0, 255, 255];
        assert_eq!(
            surface::scale_pixels(&[red, blue].concat(), [2, 1], [4, 2]),
            [red, red, blue, blue].concat().repeat(2)
        );
    }
}
