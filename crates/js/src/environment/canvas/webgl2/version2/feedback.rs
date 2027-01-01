//! Transform feedback state and capture before clipping or rasterization.
use super::*;
const TARGET: i32 = 0x8e22;
const INTERLEAVED: i32 = 0x8c8c;
const SEPARATE: i32 = 0x8c8d;
pub(super) const MAX_COMPONENTS: usize = 64;
pub(super) const MAX_SEPARATE_ATTRIBS: usize = 4;

#[derive(Default)]
pub(in super::super) enum Selection {
    #[default]
    None,
    TooManyComponents,
    Varyings {
        names: Vec<String>,
        separate: bool,
    },
}
impl Selection {
    pub(in super::super) fn apply(&self, p: &mut shader::Program) -> bool {
        let Self::Varyings { names, separate } = self else {
            return matches!(self, Self::None);
        };
        p.separate = *separate;
        let mut used = 0;
        for name in names {
            let Some(varying) = p.vertex.feedback_varying(name) else {
                return false;
            };
            // Selecting an entire array and one of its elements would
            // capture the same output twice.
            if p.feedback.iter().any(|v| {
                v.name == *name
                    || v.name.split_once('[').is_some_and(|(base, _)| base == name)
                    || name.split_once('[').is_some_and(|(base, _)| base == v.name)
            }) {
                return false;
            }
            // Separate outputs have independent component budgets. Arrays
            // and matrices consume all their components in either mode.
            if p.separate {
                used = 0;
            }
            used += varying.components();
            if used > MAX_COMPONENTS {
                return false;
            }
            p.feedback.push(varying);
        }
        true
    }
}
#[derive(Default)]
struct Object {
    slots: [Option<Range>; MAX_SEPARATE_ATTRIBS],
    bound: bool,
    deleted: bool,
    active: Option<Session>,
}
struct Session {
    mode: i32,
    paused: bool,
    program: usize,
    vertices: usize,
}
#[derive(Default)]
pub(super) struct Feedback {
    pool: Pool<Object>,
    default: Object,
    current: Option<usize>,
    pub(super) discard: bool,
}
impl Feedback {
    pub(super) fn retained_buffers(&mut self) -> impl Iterator<Item = usize> + '_ {
        // Releasing a saved object can remove the last reference to its
        // indexed buffers. Paused sessions remain active across switches.
        for i in 0..self.pool.0.len() {
            if self.current != Some(i) && self.pool[i].active.is_none() && self.pool.unreferenced(i)
            {
                self.pool[i] = Object::default();
            }
        }
        self.objects()
            .filter(|o| !o.deleted && !std::ptr::eq(*o, self.object()))
            .flat_map(|o| o.slots.iter().flatten().map(|r| r.buffer))
    }
    fn objects(&self) -> impl Iterator<Item = &Object> {
        std::iter::once(&self.default).chain(self.pool.0.iter().map(|(_, o)| o))
    }

    fn object(&self) -> &Object {
        match self.current {
            Some(i) => &self.pool[i],
            None => &self.default,
        }
    }
    fn object_mut(&mut self) -> &mut Object {
        match self.current {
            Some(i) => &mut self.pool[i],
            None => &mut self.default,
        }
    }
    pub(super) fn active(&self) -> bool {
        self.object().active.is_some()
    }
    pub(super) fn any_active(&self) -> bool {
        self.objects().any(|o| o.active.is_some())
    }
    pub(super) fn paused(&self) -> bool {
        self.object().active.as_ref().is_some_and(|s| s.paused)
    }
    pub(super) fn binding(&self) -> Value {
        self.pool.value(self.current)
    }
    fn switch(&mut self, next: Option<usize>, slots: &mut [Option<Range>; MAX_SEPARATE_ATTRIBS]) {
        self.object_mut().slots = *slots;
        self.current = next;
        *slots = self.object().slots;
        self.object_mut().bound = true;
    }
}
impl Gl {
    pub(in super::super) fn program_captured(&self, i: usize) -> bool {
        self.v2.as_ref().is_some_and(|v| {
            v.tf.objects()
                .any(|o| o.active.as_ref().is_some_and(|s| s.program == i))
        })
    }
    pub(in super::super) fn locked_buffer(&self, i: usize) -> bool {
        let Some(v) = &self.v2 else { return false };
        // A paused session can survive switching to a different object.
        let detached =
            v.tf.objects()
                .filter(|o| !std::ptr::eq(*o, v.tf.object()))
                .any(|o| o.active.is_some() && o.slots.iter().flatten().any(|r| r.buffer == i));
        detached
            || v.has_feedback_buffer(i) && (v.tf.active() || v.aliased(i, &self.attrs, self.array))
    }
    pub(in super::super) fn capturing(&self) -> bool {
        self.v2
            .as_ref()
            .is_some_and(|v| v.tf.active() && !v.tf.paused())
    }
    pub(super) fn feedback_call(&mut self, ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
        let a = arg(args, 0);
        let b = arg(args, 1);
        let state = self.v2.as_mut().unwrap();
        let tf = &mut state.tf;
        match op {
            "createTransformFeedback" => {
                return tf.pool.add_reusing(
                    ctx,
                    "WebGLTransformFeedback",
                    Object::default(),
                    &mut self.error,
                    |i, object| tf.current == Some(i) || object.active.is_some(),
                )
            }
            "isTransformFeedback" => {
                return Ok(Bool(
                    tf.pool
                        .find(ctx, a)
                        .is_some_and(|i| tf.pool[i].bound && !tf.pool[i].deleted),
                ))
            }
            "deleteTransformFeedback" => {
                if matches!(a, Null) {
                    return Ok(Undefined);
                }
                let Some(i) = tf.pool.find(ctx, a) else {
                    return self.fail(INVALID_OPERATION);
                };
                if tf.pool[i].active.is_some() {
                    return self.fail(INVALID_OPERATION);
                }
                if tf.current == Some(i) {
                    tf.switch(None, &mut state.feedback)
                }
                tf.pool[i].deleted = true
            }
            "bindTransformFeedback" => {
                if int(ctx.coerce_number(a)?) != TARGET {
                    return self.fail(INVALID_ENUM);
                }
                if tf.active() && !tf.paused() {
                    return self.fail(INVALID_OPERATION);
                }
                let next = if matches!(b, Null) {
                    None
                } else {
                    let Some(i) = tf.pool.find(ctx, b).filter(|&i| !tf.pool[i].deleted) else {
                        return self.fail(INVALID_OPERATION);
                    };
                    Some(i)
                };
                tf.switch(next, &mut state.feedback)
            }
            "transformFeedbackVaryings" | "getTransformFeedbackVarying" => {
                let Some(i) = self
                    .programs
                    .find(ctx, a)
                    .filter(|&i| !self.programs[i].deleted)
                else {
                    return self.fail(INVALID_OPERATION);
                };
                if op == "getTransformFeedbackVarying" {
                    let index = int(ctx.coerce_number(b)?) as usize;
                    let Some(varying) = self.programs[i]
                        .linked
                        .as_ref()
                        .and_then(|p| p.feedback.get(index))
                    else {
                        self.fail(INVALID_VALUE)?;
                        return Ok(Null);
                    };
                    return active_info(ctx, &varying.name, varying.count, varying.gl_type);
                }
                let mode = int(ctx.coerce_number(arg(args, 2))?);
                if !matches!(mode, INTERLEAVED | SEPARATE) {
                    return self.fail(INVALID_ENUM);
                }
                let count = ctx
                    .member_get(b, "length")?
                    .as_num_opt()
                    .unwrap_or_default() as usize;
                if mode == SEPARATE && count > MAX_SEPARATE_ATTRIBS {
                    return self.fail(INVALID_VALUE);
                }
                // Even scalar outputs cannot fit. ES 3.0 §2.12.8 makes
                // this a link failure, leaving the current executable intact.
                if mode == INTERLEAVED && count > MAX_COMPONENTS {
                    self.programs[i].selection = Selection::TooManyComponents;
                    return Ok(Undefined);
                }
                let mut names = Vec::new();
                for k in 0..count {
                    let item = ctx.member_get(b, &k.to_string())?;
                    let name = ctx.coerce_string(&item)?;
                    if name.len() > 1024 {
                        return self.fail(INVALID_VALUE);
                    }
                    names.push(name.to_string())
                }
                self.programs[i].selection = Selection::Varyings {
                    names,
                    separate: mode == SEPARATE,
                }
            }
            "beginTransformFeedback" => {
                let mode = int(ctx.coerce_number(a)?);
                if !matches!(mode, 0 | 1 | 4) {
                    return self.fail(INVALID_ENUM);
                }
                let Some(program) = self.current else {
                    return self.fail(INVALID_OPERATION);
                };
                let Some(p) = self.programs[program].linked.as_ref() else {
                    return self.fail(INVALID_OPERATION);
                };
                if tf.active() || p.feedback.is_empty() {
                    return self.fail(INVALID_OPERATION);
                }
                let n = if p.separate { p.feedback.len() } else { 1 };
                for i in 0..state.feedback.len() {
                    let Some(slot) = state.feedback[i] else {
                        if i < n {
                            return self.fail(INVALID_OPERATION);
                        }
                        continue;
                    };
                    // Deletion detaches only the currently bound feedback
                    // object. Other objects retain their storage references.
                    if state.feedback[..i]
                        .iter()
                        .flatten()
                        .any(|s| s.buffer == slot.buffer)
                    {
                        return self.fail(INVALID_OPERATION);
                    }
                }
                tf.object_mut().active = Some(Session {
                    mode,
                    program,
                    vertices: 0,
                    paused: false,
                });
            }
            _ => {
                let Some(session) = tf.object_mut().active.as_mut() else {
                    return self.fail(INVALID_OPERATION);
                };
                match op {
                    "pauseTransformFeedback" if !session.paused => session.paused = true,
                    "resumeTransformFeedback"
                        if session.paused && self.current == Some(session.program) =>
                    {
                        session.paused = false
                    }
                    "endTransformFeedback" => tf.object_mut().active = None,
                    _ => return self.fail(INVALID_OPERATION),
                }
            }
        }
        Ok(Undefined)
    }
}

// Validate every destination before writing the first primitive. For a
// non-indexed draw, trailing incomplete primitives are dropped per instance.
pub(in super::super) struct Capture {
    ranges: Vec<Range>,
    per_instance: usize,
    vertices: usize,
    primitive: usize,
}
impl Gl {
    pub(in super::super) fn prepare_capture(
        &self,
        p: &shader::Program,
        mode: i32,
        count: usize,
        instances: usize,
        indexed: bool,
    ) -> Result<Option<Capture>, i32> {
        let Some(state) = &self.v2 else {
            return Ok(None);
        };
        if state.feedback.iter().flatten().any(|r| {
            self.attrs
                .iter()
                .any(|a| a.enabled && a.buffer == Some(r.buffer))
                || state
                    .bindings
                    .iter()
                    .flatten()
                    .any(|u| u.buffer == r.buffer)
        }) {
            return Err(INVALID_OPERATION);
        }
        let Some(session) = state.tf.object().active.as_ref().filter(|s| !s.paused) else {
            return Ok(None);
        };
        if indexed || mode != session.mode || self.current != Some(session.program) {
            return Err(INVALID_OPERATION);
        }
        let primitive = match mode {
            0 => 1,
            1 => 2,
            _ => 3,
        };
        let per_instance = count - count % primitive;
        let vertices = instances * per_instance;
        let widths = if p.separate {
            p.feedback.iter().map(|o| o.components()).collect()
        } else {
            vec![p.feedback.iter().map(|o| o.components()).sum()]
        };
        let mut ranges = Vec::new();
        for (i, width) in widths.into_iter().enumerate() {
            let Some(mut slot) = state.feedback[i] else {
                return Err(INVALID_OPERATION);
            };
            let buffer = &self.buffers[slot.buffer];
            let size = (session.vertices + vertices) * width * 4;
            if size > slot.size.unwrap_or(usize::MAX)
                || slot.start + size > buffer.bytes.len()
                || state.aliased(slot.buffer, &self.attrs, self.array)
            {
                return Err(INVALID_OPERATION);
            }
            slot.start += session.vertices * width * 4;
            ranges.push(slot);
        }
        Ok(Some(Capture {
            ranges,
            per_instance,
            vertices,
            primitive,
        }))
    }
    pub(in super::super) fn capture_vertex(
        &mut self,
        capture: &mut Capture,
        p: &shader::Program,
        index: usize,
        eval: impl Fn(&shader::Expr, shader::Kind) -> Color,
    ) {
        if index >= capture.per_instance {
            return;
        }
        for (i, varying) in p.feedback.iter().enumerate() {
            let slot = &mut capture.ranges[if p.separate { i } else { 0 }];
            let dst = &mut self.buffers[slot.buffer].bytes;
            for column in &varying.columns {
                let value = column.as_ref().map_or([0.; 4], |e| eval(e, varying.kind));
                for component in &value[..varying.rows] {
                    dst[slot.start..slot.start + 4].copy_from_slice(&component.to_ne_bytes());
                    slot.start += 4;
                }
            }
        }
    }
    pub(in super::super) fn finish_capture(&mut self, capture: Capture) {
        let state = self.v2.as_mut().unwrap();
        state.tf.object_mut().active.as_mut().unwrap().vertices += capture.vertices;
        state
            .queries
            .written((capture.vertices / capture.primitive) as u32);
    }
}

impl State {
    pub(in super::super) fn has_feedback_buffer(&self, i: usize) -> bool {
        self.feedback.iter().flatten().any(|r| r.buffer == i)
    }
    pub(super) fn aliased(&self, i: usize, attrs: &[Attribute], array: Option<usize>) -> bool {
        array == Some(i)
            || self.uniform == Some(i)
            || self.extra[..4].contains(&Some(i))
            || attrs.iter().any(|a| a.buffer == Some(i))
            || self.bindings.iter().flatten().any(|r| r.buffer == i)
    }
}
