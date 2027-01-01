//! OES_vertex_array_object. The active array lives in Gl's draw state.
//! Only inactive arrays store attribute pointers and the element binding.
use super::*;

const INTERFACE: &str = "WebGLVertexArrayObjectOES";
pub(super) const BINDING: i32 = 0x85B5;

pub(super) struct VertexArray {
    bound: bool,
    attrs: [Attribute; MAX_ATTRIBUTES],
    element: Option<usize>,
}

impl Default for VertexArray {
    fn default() -> Self {
        Self {
            bound: false,
            attrs: [Attribute {
                components: 4,
                ty: FLOAT,
                bytes: 4,
                ..Default::default()
            }; MAX_ATTRIBUTES],
            element: None,
        }
    }
}

impl VertexArray {
    fn buffers(&self) -> impl Iterator<Item = usize> + '_ {
        self.element
            .into_iter()
            .chain(self.attrs.iter().filter_map(|a| a.buffer))
    }

    pub(super) fn references(&self, buffers: &Pool<Buffer>) -> Vec<Value> {
        self.buffers().map(|i| buffers.object(Some(i))).collect()
    }
}

impl Gl {
    pub(super) fn collect_buffers(&mut self) {
        if !self.buffers.0.iter().any(|(_, b)| b.deleted) {
            return;
        }
        let mut used = vec![false; self.buffers.0.len()];
        for i in self
            .element
            .into_iter()
            .chain(self.attrs.iter().filter_map(|a| a.buffer))
            .chain(self.default_vao.buffers())
            .chain(self.vaos.0.iter().flat_map(|(_, v)| v.buffers()))
        {
            used[i] = true;
        }
        for (i, retained) in used.into_iter().enumerate() {
            if !retained && self.buffers[i].deleted {
                self.buffers.remove(i);
            }
        }
    }

    fn switch_vao(&mut self, ctx: &mut Ctx, next: Option<usize>) -> Js<()> {
        if self.vao == next {
            return Ok(());
        }
        let old = VertexArray {
            bound: true,
            attrs: self.attrs,
            element: self.element,
        };
        if let Some(i) = self.vao {
            lifetime::edges(
                ctx,
                self.vaos.object(Some(i)),
                old.references(&self.buffers),
            )?;
            self.vaos[i] = old;
        } else {
            self.default_vao = old;
        }
        let new = if let Some(i) = next {
            lifetime::edges(ctx, self.vaos.object(Some(i)), vec![])?;
            let new = std::mem::take(&mut self.vaos[i]);
            self.vaos[i].bound = true;
            new
        } else {
            std::mem::take(&mut self.default_vao)
        };
        self.vao = next;
        self.attrs = new.attrs;
        self.element = new.element;
        Ok(())
    }

    fn vertex_array(&mut self, ctx: &mut Ctx, owner: Value, op: &str, args: &[Value]) -> Js {
        let obj = arg(args, 0);
        let create = op == "createVertexArrayOES";
        let query = op == "isVertexArrayOES";
        let delete = op == "deleteVertexArrayOES";
        let null = matches!(obj, Null | Undefined);
        if !create && (args.is_empty() || !null && !lifetime::has_interface(ctx, obj, INTERFACE)) {
            return Err(ctx.make_error("TypeError", "Expected a vertex array"));
        }
        if self.lost || !self.vao_enabled {
            return if create {
                lifetime::resource(ctx, INTERFACE)
            } else if query {
                Ok(Bool(false))
            } else {
                Ok(Undefined)
            };
        }
        if create {
            self.vaos.reclaim();
            self.collect_buffers();
            return self
                .vaos
                .add(ctx, INTERFACE, VertexArray::default(), &mut self.error);
        }
        let index = self.vaos.find(ctx, obj);
        if query {
            return Ok(Bool(index.is_some_and(|i| self.vaos[i].bound)));
        }
        if index.is_none() && !null && !(delete && self.vaos.deleted(ctx, obj)) {
            return self.fail(INVALID_OPERATION);
        }
        if delete {
            if let Some(i) = index {
                if self.vao == index {
                    self.switch_vao(ctx, None)?;
                }
                lifetime::edges(ctx, obj.clone(), vec![])?;
                self.vaos.remove(i);
                self.collect_buffers();
            }
        } else {
            self.switch_vao(ctx, index)?;
        }
        lifetime::edges(ctx, owner, self.bindings())?;
        Ok(Undefined)
    }
}

pub(super) fn extension(ctx: &mut Ctx, owner: &Value) -> Js {
    let ext = object(ctx, &[])?;
    lifetime::edges(ctx, ext.clone(), vec![owner.clone()])?;
    readonly(ctx, &ext, "VERTEX_ARRAY_BINDING_OES", Num(BINDING.into()))?;
    for op in [
        "createVertexArrayOES",
        "deleteVertexArrayOES",
        "isVertexArrayOES",
        "bindVertexArrayOES",
    ] {
        let weak = WeakObject::new(owner).unwrap();
        let receiver = WeakObject::new(&ext).unwrap();
        let f = ctx.new_native_fn(
            op,
            usize::from(op != "createVertexArrayOES"),
            Rc::new(move |ctx, this, args| {
                if !receiver
                    .upgrade()
                    .is_some_and(|v| ctx.values_strict_equal(&this, &v))
                {
                    return Err(
                        ctx.make_error("TypeError", "Invalid vertex array extension receiver")
                    );
                }
                let Some(owner) = weak.upgrade() else {
                    return Ok(Undefined);
                };
                let Some(state) = resolve(ctx, &owner, true) else {
                    return Ok(Undefined);
                };
                let mut gl = state.try_borrow_mut().map_err(|_| {
                    exception(ctx, "InvalidStateError", "Reentrant WebGL operation")
                })?;
                gl.vertex_array(ctx, owner, op, args)
            }),
        );
        hidden(ctx, &ext, op, f)?;
    }
    Ok(ext)
}
