//! Mirror native binding and attachment references on Lumen's traced heap.
//! A bound wrapper can outlive the page variable that supplied it. Conversely,
//! putting a strong JS reference inside Gl would root cycles through expandos.
use super::*;

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let realm = ctx.global_this();
    let weak = ctx.member_get(&realm, "WeakMap")?;
    let map = ctx.construct_value(weak, &[])?;
    let set = ctx.member_get(&map, "set")?;
    // A transferred ImageBitmap retains its brand across worker and page realms.
    // Resource ownership is checked separately by each context.
    if !ctx.op_state().has::<Rc<Registry>>() {
        ctx.op_state().put(Rc::new(Registry::default()));
    }
    let registry = ctx.op_state().get::<Rc<Registry>>().unwrap().clone();
    ctx.set_realm_resource_for_host(&realm, registry);
    ctx.set_realm_value_for_host(&realm, "webgl.edges", map);
    ctx.set_realm_value_for_host(&realm, "webgl.set", set);
    Ok(())
}

// A resource keeps its interface after deletion and context loss. A
// WeakObject keeps the Rc allocation (and thus its address) unique without
// retaining the wrapper. In particular, transient buffers can be released
// during a long JS task, before the next tracing collection.
#[derive(Default)]
struct Registry {
    entries: RefCell<std::collections::HashMap<*const (), Entry>>,
    sweep_at: Cell<usize>,
}

struct Entry {
    object: WeakObject,
    interface: &'static str,
    label: Option<Value>,
    location: Option<(WeakObject, u64, usize)>,
}

impl Registry {
    fn current(ctx: &Ctx) -> Rc<Self> {
        ctx.realm_resource_for_host::<Self>(&ctx.global_this())
            .expect("WebGL installed")
    }

    fn record(
        &self,
        obj: &Value,
        interface: &'static str,
        location: Option<(WeakObject, u64, usize)>,
    ) {
        let object = WeakObject::new(obj).expect("native wrapper");
        let key = Rc::as_ptr(obj.as_obj().unwrap()).cast();
        let mut entries = self.entries.borrow_mut();
        if entries.len() >= self.sweep_at.get() {
            entries.retain(|_, entry| entry.object.upgrade().is_some());
            self.sweep_at.set((entries.len() * 2).max(128));
        }
        entries.insert(
            key,
            Entry {
                object,
                interface,
                label: None,
                location,
            },
        );
    }
}

// Labels belong to the WebGLObject wrapper even after deletion or
// context loss. Keep them separate from reusable native resource slots.
pub(super) fn install_label(ctx: &mut Ctx) -> Js<()> {
    let proto = prototype(ctx, "WebGLObject")?;
    let accessor = |ctx: &mut Ctx, set: bool| {
        ctx.new_native_fn(
            "label",
            usize::from(set),
            Rc::new(move |ctx, obj, args| {
                let registry = Registry::current(ctx);
                let key = obj
                    .as_obj()
                    .map(|o| Rc::as_ptr(o).cast())
                    .ok_or_else(|| ctx.make_error("TypeError", "Invalid WebGLObject"))?;
                if !registry.entries.borrow().get(&key).is_some_and(|entry| {
                    matches!(
                        entry.interface,
                        "WebGLBuffer"
                            | "WebGLTexture"
                            | "WebGLShader"
                            | "WebGLProgram"
                            | "WebGLFramebuffer"
                            | "WebGLRenderbuffer"
                            | "WebGLVertexArrayObjectOES"
                            | "WebGLVertexArrayObject"
                            | "WebGLQuery"
                            | "WebGLTransformFeedback"
                            | "WebGLSampler"
                            | "WebGLSync"
                    )
                }) {
                    return Err(ctx.make_error("TypeError", "Invalid WebGLObject"));
                }
                if set {
                    let label = ctx.coerce_string(arg(args, 0))?;
                    let label = primitives::decode_lumen_string(&label);
                    let label = primitives::js_str(ctx, &label);
                    if let Some(entry) = registry.entries.borrow_mut().get_mut(&key) {
                        entry.label = Some(label);
                    }
                    Ok(Undefined)
                } else {
                    Ok(registry.entries.borrow()[&key]
                        .label
                        .clone()
                        .unwrap_or_else(|| Value::str("")))
                }
            }),
        )
    };
    let get = accessor(ctx, false);
    let set = accessor(ctx, true);
    ctx.define_accessor_value(&proto, "label", Some(get), Some(set), true);
    Ok(())
}

pub(super) fn resource(ctx: &mut Ctx, interface: &'static str) -> Js {
    let obj = instance(ctx, interface)?;
    mark(ctx, &obj, interface);
    Ok(obj)
}

pub(in crate::environment::canvas) fn mark(ctx: &Ctx, obj: &Value, interface: &'static str) {
    Registry::current(ctx).record(obj, interface, None);
}

pub(in crate::environment::canvas) fn has_interface(
    ctx: &Ctx,
    obj: &Value,
    interface: &str,
) -> bool {
    obj.as_obj().is_some_and(|o| {
        Registry::current(ctx)
            .entries
            .borrow()
            .get(&Rc::as_ptr(o).cast())
            .is_some_and(|e| e.interface == interface)
    })
}

pub(super) fn validate(ctx: &mut Ctx, op: &str, args: &[Value]) -> Js<()> {
    if matches!(op, "texImage2D" | "texSubImage2D") && args.len() < 9 {
        let count = if op == "texImage2D" { 6 } else { 7 };
        if args.len() != count || !texture::image_source(ctx, &args[count - 1])? {
            return Err(ctx.make_error("TypeError", "Expected a texture source"));
        }
    }
    if op.starts_with("uniform")
        && op.ends_with('v')
        && arg(
            args,
            if op.starts_with("uniformMatrix") {
                2
            } else {
                1
            },
        )
        .as_obj()
        .is_none()
    {
        return Err(ctx.make_error("TypeError", "Expected a uniform array"));
    }
    if let Some(index) = match op {
        "compressedTexImage2D" => Some(6),
        "compressedTexSubImage2D" => Some(7),
        _ => None,
    } {
        if !crate::encoding::is_view(ctx, arg(args, index))? {
            return Err(ctx.make_error("TypeError", "Expected compressed image data"));
        }
    }
    let view = match op {
        "texImage2D" | "texSubImage2D" if args.len() >= 9 => Some(&args[8]),
        "readPixels" => Some(arg(args, 6)),
        _ => None,
    };
    if let Some(value) = view {
        if !matches!(value, Null | Undefined) && !crate::encoding::is_view(ctx, value)? {
            return Err(ctx.make_error("TypeError", "Expected an ArrayBufferView"));
        }
    }
    let check = |i, kind: &str, nullable| {
        let obj = arg(args, i);
        if nullable && matches!(obj, Null | Undefined) {
            return Ok(());
        }
        if !has_interface(ctx, obj, kind) {
            return Err(ctx.make_error("TypeError", format!("Expected {kind}")));
        }
        Ok(())
    };
    match op {
        "isBuffer" | "deleteBuffer" => check(0, "WebGLBuffer", true),
        "isShader" | "deleteShader" => check(0, "WebGLShader", true),
        "isProgram" | "deleteProgram" | "useProgram" => check(0, "WebGLProgram", true),
        "isTexture" | "deleteTexture" => check(0, "WebGLTexture", true),
        "isFramebuffer" | "deleteFramebuffer" => check(0, "WebGLFramebuffer", true),
        "isRenderbuffer" | "deleteRenderbuffer" => check(0, "WebGLRenderbuffer", true),
        "bindBuffer" => check(1, "WebGLBuffer", true),
        "bindTexture" => check(1, "WebGLTexture", true),
        "bindFramebuffer" => check(1, "WebGLFramebuffer", true),
        "bindRenderbuffer" => check(1, "WebGLRenderbuffer", true),
        "framebufferTexture2D" => check(3, "WebGLTexture", true),
        "framebufferRenderbuffer" => check(3, "WebGLRenderbuffer", true),
        "shaderSource" | "compileShader" | "getShaderParameter" | "getShaderSource"
        | "getShaderInfoLog" => check(0, "WebGLShader", false),
        "attachShader" | "detachShader" => {
            check(0, "WebGLProgram", false)?;
            check(1, "WebGLShader", false)
        }
        "getUniform" => {
            check(0, "WebGLProgram", false)?;
            check(1, "WebGLUniformLocation", false)
        }
        "getAttachedShaders"
        | "getActiveUniform"
        | "getActiveAttrib"
        | "validateProgram"
        | "bindAttribLocation"
        | "linkProgram"
        | "getProgramParameter"
        | "getProgramInfoLog"
        | "getAttribLocation"
        | "getUniformLocation" => check(0, "WebGLProgram", false),
        name if name.starts_with("uniform") => check(0, "WebGLUniformLocation", true),
        _ => Ok(()),
    }
}

pub(super) fn edges(ctx: &mut Ctx, owner: Value, targets: Vec<Value>) -> Js<()> {
    if matches!(owner, Null | Undefined) {
        return Ok(());
    }
    let realm = ctx.global_this();
    let set = ctx
        .realm_value_for_host(&realm, "webgl.set")
        .expect("WebGL installed");
    let map = ctx
        .realm_value_for_host(&realm, "webgl.edges")
        .expect("WebGL installed");
    let values = if targets.is_empty() {
        Undefined
    } else {
        ctx.make_array(targets)
    };
    ctx.invoke(set, map, &[owner, values])?;
    Ok(())
}

// A location belongs to one specific linked program. Do not use a pool
// index here, since deletion or context restoration can reuse that index.
pub(super) fn location(ctx: &mut Ctx, program: &Value, generation: u64, index: usize) -> Js {
    let obj = instance(ctx, "WebGLUniformLocation")?;
    Registry::current(ctx).record(
        &obj,
        "WebGLUniformLocation",
        Some((WeakObject::new(program).unwrap(), generation, index)),
    );
    Ok(obj)
}

pub(super) fn uniform_index(
    ctx: &Ctx,
    location: &Value,
    program: &Value,
    generation: u64,
) -> Option<usize> {
    let registry = Registry::current(ctx);
    let entries = registry.entries.borrow();
    let entry = entries.get(&Rc::as_ptr(location.as_obj()?).cast())?;
    let (owner, link, index) = entry.location.as_ref()?;
    (*link == generation && ctx.values_strict_equal(program, &owner.upgrade()?)).then_some(*index)
}

impl Gl {
    pub(super) fn release_edges(&self, ctx: &mut Ctx, wrapper: Option<Value>) -> Js<()> {
        for owner in self
            .programs
            .0
            .iter()
            .map(|x| &x.0)
            .chain(self.vaos.0.iter().map(|x| &x.0))
            .chain(self.frames.fb.0.iter().map(|x| &x.0))
            .filter_map(|w| w.as_ref()?.upgrade())
            .chain(wrapper)
        {
            edges(ctx, owner, vec![])?;
        }
        Ok(())
    }

    pub(super) fn bindings(&self) -> Vec<Value> {
        let mut values = vec![
            self.programs.object(self.current),
            self.frames.fb.object(self.frames.current),
            self.frames.rb.object(self.frames.render),
            self.vaos.object(self.vao),
            self.buffers.object(self.array),
            self.buffers.object(self.element),
        ];
        values.extend(self.default_vao.references(&self.buffers));
        values.extend(self.attrs.iter().map(|a| self.buffers.object(a.buffer)));
        values.extend(
            self.textures
                .units
                .iter()
                .flatten()
                .map(|&i| self.textures.pool.object(i)),
        );
        values.retain(|v| !matches!(v, Null));
        values
    }

    pub(super) fn invoke_webgl(
        &mut self,
        ctx: &mut Ctx,
        this: &Value,
        name: &str,
        args: &[Value],
    ) -> Js {
        // Bound objects, attached shaders and framebuffer attachments are
        // traced. Release unreachable containers before recycling their
        // children so no live native index can point at a reused slot.
        match name {
            "createBuffer" => {
                self.vaos.reclaim();
                self.collect_buffers();
                self.buffers.reclaim();
            }
            "createProgram" | "createShader" => {
                for i in self.programs.unreachable() {
                    self.release_program(i);
                }
                self.shaders.reclaim();
            }
            "createFramebuffer" | "createRenderbuffer" | "createTexture" => {
                self.frames.fb.reclaim();
                self.collect_attachments();
                self.frames.rb.reclaim();
                self.textures.pool.reclaim();
            }
            _ => (),
        }
        let pending = if name == "useProgram" {
            self.current
                .filter(|&i| self.programs[i].deleted)
                .map(|i| (i, self.programs.object(Some(i))))
        } else {
            None
        };
        let result = self.dispatch(ctx, name, args)?;
        if matches!(name, "bindBuffer" | "vertexAttribPointer") {
            self.collect_buffers();
        }
        // Derive edges from accepted state. An invalid call must never pin
        // the supplied object or remove a previous binding.
        if let Some((index, owner)) = pending {
            if self.current != Some(index) {
                edges(ctx, owner, vec![])?;
            }
        }
        match name {
            "attachShader" | "detachShader" | "deleteProgram" => {
                let owner = arg(args, 0);
                if let Some(i) = self.programs.find(ctx, owner) {
                    let shaders = self.programs[i]
                        .stages
                        .iter()
                        .flatten()
                        .map(|&i| self.shaders.object(Some(i)))
                        .collect();
                    edges(ctx, owner.clone(), shaders)?;
                } else if self.programs.deleted(ctx, owner) {
                    edges(ctx, owner.clone(), vec![])?;
                }
            }
            "framebufferTexture2D"
            | "framebufferRenderbuffer"
            | "deleteTexture"
            | "deleteRenderbuffer"
                if self.frames.current.is_some() =>
            {
                edges(
                    ctx,
                    self.frames.fb.object(self.frames.current),
                    self.frames.attachment_objects(&self.textures),
                )?;
            }
            "deleteFramebuffer" if self.frames.fb.deleted(ctx, arg(args, 0)) => {
                edges(ctx, arg(args, 0).clone(), vec![])?;
            }
            _ => (),
        }
        if matches!(
            name,
            "useProgram"
                | "bindBuffer"
                | "vertexAttribPointer"
                | "bindTexture"
                | "bindFramebuffer"
                | "bindRenderbuffer"
                | "deleteBuffer"
                | "deleteTexture"
                | "deleteFramebuffer"
                | "deleteRenderbuffer"
        ) {
            edges(ctx, this.clone(), self.bindings())?;
        }
        Ok(result)
    }
}

impl<T> Pool<T> {
    fn unreachable(&self) -> Vec<usize> {
        self.0
            .iter()
            .enumerate()
            .filter_map(|(i, (w, _))| {
                w.as_ref()
                    .is_some_and(|w| w.upgrade().is_none())
                    .then_some(i)
            })
            .collect()
    }
}

impl<T: Default> Pool<T> {
    pub(super) fn reclaim(&mut self) {
        for i in self.unreachable() {
            self.remove(i);
        }
    }
}
