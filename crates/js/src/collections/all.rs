//! HTMLAllCollection is callable, but only its identity (not ordinary
//! undefined) has the legacy falsy and loose-equality behavior.
use super::*;
use dom::{NodeData, NodeId};

fn named_tag(e: &dom::ElementData) -> bool {
    e.namespace.is_none()
        && matches!(
            e.tag.as_str(),
            "a" | "area"
                | "embed"
                | "form"
                | "frameset"
                | "img"
                | "object"
                | "iframe"
                | "input"
                | "select"
                | "textarea"
                | "button"
                | "map"
                | "meta"
                | "output"
        )
}

pub(super) fn supports_name(e: &dom::ElementData, all: bool) -> bool {
    if all {
        named_tag(e)
    } else {
        e.namespace.is_none()
    }
}

fn members(ctx: &mut Ctx, id: NodeId, name: Option<&str>) -> Js<Vec<NodeId>> {
    let state = host_state(ctx);
    let mut ids = Vec::new();
    {
        let doc = state.doc.borrow();
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            let node = doc.get(n);
            stack.extend(node.children.iter().rev().copied());
            if let NodeData::Element(e) = &node.data {
                if name.is_none_or(|key| {
                    e.id() == Some(key)
                        || named_tag(e) && e.attrs.get("name").is_some_and(|v| v == key)
                }) {
                    ids.push(n);
                }
            }
        }
    }
    queries::scoped(ctx, id, ids)
}

pub(super) fn named(ctx: &mut Ctx, id: NodeId, key: &str) -> Js {
    if key.is_empty() {
        return Ok(Null);
    }
    match members(ctx, id, Some(key))?.as_slice() {
        [] => Ok(Null),
        [n] => deferred::element(ctx, *n),
        _ => {
            let name = key.to_owned();
            let resolver = ctx.new_native_fn(
                "resolveNamed",
                0,
                Rc::new(move |ctx, _, _| {
                    let ids = members(ctx, id, Some(&name))?;
                    Ok(primitives::js_id_array(ctx, &ids))
                }),
            );
            make(ctx, "HTMLCollection", true, &[resolver])
        }
    }
}

pub(super) fn lookup(ctx: &mut Ctx, id: NodeId, arg: Option<&Value>, named_only: bool) -> Js {
    // item() and the legacy caller take an optional argument. namedItem()
    // requires a DOMString and converts explicit undefined to "undefined".
    let Some(arg) = arg else {
        return if named_only {
            Err(ctx.make_error("TypeError", "namedItem requires a name"))
        } else {
            Ok(Null)
        };
    };
    if !named_only && matches!(arg, Undefined) {
        return Ok(Null);
    }
    let key = ctx.coerce_string(arg)?;
    if !named_only {
        if let Some(i) = index(&key) {
            return match members(ctx, id, None)?.get(i) {
                Some(n) => deferred::element(ctx, *n),
                None => Ok(Null),
            };
        }
    }
    named(ctx, id, &key)
}

pub(super) fn root_id(ctx: &mut Ctx, bag: &Value) -> Js<Option<NodeId>> {
    let id = ctx.member_get(bag, "allRoot")?;
    Ok(wrappers::node_id(ctx, &id))
}

pub(crate) fn get(ctx: &mut Ctx, doc: &Value, id: NodeId) -> Js {
    let map = root(ctx, "collections.all");
    let cached = ctx.invoke(
        root(ctx, "collections.get"),
        map.clone(),
        std::slice::from_ref(doc),
    )?;
    if !matches!(cached, Undefined) {
        return Ok(cached);
    }
    let target = ctx.new_native_fn(
        "",
        0,
        Rc::new(move |ctx, _, args| lookup(ctx, id, args.first(), false)),
    );
    for key in ["length", "name"] {
        reflect(ctx, "deleteProperty", &[target.clone(), Value::str(key)])?;
    }
    reflect(
        ctx,
        "setPrototypeOf",
        &[target.clone(), root(ctx, "HTMLAllCollection")],
    )?;
    let bag = ctx.new_object_with_proto(&Null);
    let resolver = ctx.new_native_fn(
        "resolveAll",
        0,
        Rc::new(move |ctx, _, _| {
            let ids = members(ctx, id, None)?;
            Ok(primitives::js_id_array(ctx, &ids))
        }),
    );
    ctx.member_set(&bag, "resolver", resolver)?;
    ctx.member_set(&bag, "html", Bool(true))?;
    ctx.member_set(&bag, "allRoot", Num(id.0 as f64))?;
    let list = wrap_proxy(ctx, target, bag, "collections.handler")?;
    if !ctx.mark_html_dda_for_host(&list) {
        return Err(ctx.make_error("TypeError", "Expected callable HTMLAllCollection"));
    }
    ctx.invoke(
        root(ctx, "collections.set"),
        map,
        &[doc.clone(), list.clone()],
    )?;
    Ok(list)
}
