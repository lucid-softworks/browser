use super::*;

pub(super) struct Target {
    id: NodeId,
    child: bool,
    attrs: bool,
    data: bool,
    subtree: bool,
    old_attr: bool,
    old_data: bool,
    filter: Option<Vec<String>>,
}
impl Target {
    fn new(ctx: &mut Ctx, id: NodeId, opts: &Value) -> Js<Self> {
        let opts = if opts.boolean_value(ctx) {
            opts.clone()
        } else {
            object(ctx, &[])?
        };
        let old_attr = flag(ctx, &opts, "attributeOldValue")?;
        let old_data = flag(ctx, &opts, "characterDataOldValue")?;
        let filter = ctx.member_get(&opts, "attributeFilter")?;
        let filter = if filter.boolean_value(ctx) {
            let empty = ctx.make_array(vec![]);
            let values = invoke(ctx, &empty, "concat", &[filter])?;
            Some(
                items(ctx, &values)?
                    .into_iter()
                    .filter_map(|v| match v {
                        Value::Str(s) => Some(s.to_string()),
                        _ => None,
                    })
                    .collect(),
            )
        } else {
            None
        };
        let attrs = ctx.member_get(&opts, "attributes")?;
        let data = ctx.member_get(&opts, "characterData")?;
        Ok(Self {
            id,
            child: flag(ctx, &opts, "childList")?,
            subtree: flag(ctx, &opts, "subtree")?,
            old_attr,
            old_data,
            attrs: if matches!(attrs, Undefined) {
                old_attr || filter.is_some()
            } else {
                attrs.boolean_value(ctx)
            },
            data: if matches!(data, Undefined) {
                old_data
            } else {
                data.boolean_value(ctx)
            },
            filter,
        })
    }
    fn accepts(&self, doc: &dom::Document, r: &MutationRec) -> bool {
        let mut node = r.target;
        while node != self.id {
            if !self.subtree {
                return false;
            }
            let Some(parent) = doc.get(node).parent else {
                return false;
            };
            node = parent;
        }
        match r.kind {
            "childList" => self.child,
            "attributes" => {
                self.attrs
                    && self
                        .filter
                        .as_ref()
                        .is_none_or(|f| r.attr_name.as_ref().is_some_and(|n| f.contains(n)))
            }
            "characterData" => self.data,
            _ => false,
        }
    }
}
pub(super) fn init(ctx: &mut Ctx, obj: &Value) -> Js<()> {
    let list = ctx.make_array(vec![]);
    hidden(ctx, obj, "__records", list)
}
pub(super) fn operation(ctx: &mut Ctx, obj: Value, id: usize, op: &str, args: &[Value]) -> Js {
    let reg = registry(ctx);
    let state = host_state(ctx);
    match op {
        "takeRecords" => {
            collect(ctx)?;
            let q = ctx.member_get(&obj, "__records")?;
            init(ctx, &obj)?;
            return Ok(q);
        }
        "disconnect" => {
            reg.mutations.borrow_mut().shift_remove(&id);
            retain(ctx, id, Undefined)?;
            init(ctx, &obj)?;
            if reg.mutations.borrow().is_empty() {
                state.observers_active.set(false);
                state.mutations.borrow_mut().clear();
            }
        }
        _ => {
            let Some(node) = target(ctx, args)? else {
                return Ok(Undefined);
            };
            let config = Target::new(ctx, node, arg(args, 1))?;
            // Don't deliver mutations that happened before observe().
            collect(ctx)?;
            retain(ctx, id, obj)?;
            let mut map = reg.mutations.borrow_mut();
            let targets = map.entry(id).or_default();
            targets.retain(|t| t.id != node);
            targets.push(config);
            state.observers_active.set(true);
        }
    }
    Ok(Undefined)
}
fn nodes(ctx: &mut Ctx, ids: &[NodeId]) -> Js {
    let wrapped = ids
        .iter()
        .map(|id| wrap(ctx, *id))
        .collect::<Js<Vec<_>>>()?;
    Ok(ctx.make_array(wrapped))
}
fn record(ctx: &mut Ctx, r: &MutationRec, old: bool) -> Js {
    let target = wrap(ctx, r.target)?;
    let added = nodes(ctx, &r.added)?;
    let removed = nodes(ctx, &r.removed)?;
    let prev = if old {
        r.old_value.as_deref().map(Value::str).unwrap_or(Null)
    } else {
        Null
    };
    let name = r.attr_name.as_deref().map(Value::str).unwrap_or(Null);
    object(
        ctx,
        &[
            ("type", Value::str(r.kind)),
            ("target", target),
            ("attributeName", name),
            ("attributeNamespace", Null),
            ("oldValue", prev),
            ("addedNodes", added),
            ("removedNodes", removed),
            ("previousSibling", Null),
            ("nextSibling", Null),
        ],
    )
}
fn collect(ctx: &mut Ctx) -> Js<()> {
    let state = host_state(ctx);
    let records = std::mem::take(&mut *state.mutations.borrow_mut());
    if records.is_empty() {
        return Ok(());
    }
    let reg = registry(ctx);
    let mut batches = vec![];
    {
        let doc = state.doc.borrow();
        for (&id, targets) in reg.mutations.borrow().iter() {
            for r in &records {
                let mut matched = false;
                let mut old = false;
                for t in targets.iter().filter(|t| t.accepts(&doc, r)) {
                    matched = true;
                    old |= match r.kind {
                        "attributes" => t.old_attr,
                        "characterData" => t.old_data,
                        _ => false,
                    };
                }
                if matched {
                    batches.push((id, r, old));
                }
            }
        }
    }
    // Wrapping can re-enter the DOM. Drop the registry and document borrows first.
    for (id, r, old) in batches {
        let obj = observer(ctx, id)?;
        if matches!(obj, Undefined) {
            continue;
        }
        let q = ctx.member_get(&obj, "__records")?;
        let entry = record(ctx, r, old)?;
        invoke(ctx, &q, "push", &[entry])?;
    }
    Ok(())
}
fn deliver(ctx: &mut Ctx, _: Value, _: &[Value]) -> Js {
    collect(ctx)?;
    let reg = registry(ctx);
    let ids: Vec<_> = reg.mutations.borrow().keys().copied().collect();
    for id in ids {
        let obj = observer(ctx, id)?;
        if matches!(obj, Undefined) {
            continue;
        }
        let q = ctx.member_get(&obj, "__records")?;
        if number(ctx, &q, "length")? > 0. {
            init(ctx, &obj)?;
            dispatch(ctx, "MutationObserver", obj, q);
        }
    }
    Ok(Undefined)
}
fn schedule(ctx: &mut Ctx, _: Value, _: &[Value]) -> Js {
    let reg = registry(ctx);
    if reg.mutations.borrow().is_empty() || reg.pending.replace(true) {
        return Ok(Undefined);
    }
    let task = ctx.new_native_fn(
        "",
        0,
        Rc::new(|ctx, obj, args| {
            registry(ctx).pending.set(false);
            deliver(ctx, obj, args)
        }),
    );
    if promise(ctx, Ok(Undefined))
        .and_then(|p| invoke(ctx, &p, "then", &[task]))
        .is_err()
    {
        reg.pending.set(false);
    }
    Ok(Undefined)
}
pub(super) fn install(ctx: &mut Ctx, _g: &Value) -> Js<()> {
    let f = ctx.new_native_fn("__deliverMutations", 0, Rc::new(deliver));
    set_host_value(ctx, "__deliverMutations", f)?;
    let f = ctx.new_native_fn("__scheduleMODelivery", 0, Rc::new(schedule));
    set_host_value(ctx, "__scheduleMODelivery", f)
}
