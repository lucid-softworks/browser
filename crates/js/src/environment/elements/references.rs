//! Element-valued attribute reflection. Explicit references can cross to an
//! ancestor tree. IDREF strings resolve only inside the current tree.
use super::*;
use dom::{NodeData, NodeId};
pub(super) const PROPERTIES: &[(&str, &str)] = &[
    ("ariaActiveDescendantElement", "aria-activedescendant"),
    ("ariaControlsElements", "aria-controls"),
    ("ariaDescribedByElements", "aria-describedby"),
    ("ariaDetailsElements", "aria-details"),
    ("ariaErrorMessageElements", "aria-errormessage"),
    ("ariaFlowToElements", "aria-flowto"),
    ("ariaLabelledByElements", "aria-labelledby"),
    ("ariaOwnsElements", "aria-owns"),
];
fn chain(ctx: &mut Ctx, id: NodeId) -> Js<Vec<NodeId>> {
    let shadows = global(ctx, "__shadowRootIds")?;
    let state = host_state(ctx);
    let mut cur = id;
    let mut roots = vec![];
    loop {
        let parent = state.doc.borrow().get(cur).parent;
        if parent.is_none()
            || shadows.as_obj().is_some() && flag(ctx, &shadows, &cur.0.to_string())?
        {
            roots.push(cur)
        }
        let Some(p) = parent else { break };
        cur = p;
    }
    Ok(roots)
}
fn resolve_id(ctx: &mut Ctx, root: NodeId, token: &str) -> Js<Option<Value>> {
    let shadows = global(ctx, "__shadowRootIds")?;
    let state = host_state(ctx);
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        if id != root && shadows.as_obj().is_some() && flag(ctx, &shadows, &id.0.to_string())? {
            continue;
        }
        let doc = state.doc.borrow();
        let node = doc.get(id);
        if id != root
            && matches!(&node.data,NodeData::Element(e) if e.attrs.get("id").is_some_and(|v|v==token))
        {
            drop(doc);
            return creation::document::wrap(ctx, id).map(Some);
        }
        pending.extend(node.children.iter().rev().copied());
    }
    Ok(None)
}
fn state(ctx: &mut Ctx, obj: &Value, key: &str) -> Js {
    let bag = reflection::wrapper_state(ctx, obj)?;
    let value = ctx.member_get(&bag, key)?;
    if value.as_obj().is_some() {
        return Ok(value);
    }
    let table = ctx.new_object_with_proto(&Null);
    ctx.member_set(&bag, key, table.clone())?;
    Ok(table)
}
fn clear(ctx: &mut Ctx, obj: &Value, key: &str) -> Js<()> {
    let bag = reflection::wrapper_state(ctx, obj)?;
    for name in ["__aomRefs", "__aomCache"] {
        let map = ctx.member_get(&bag, name)?;
        if map.as_obj().is_some() {
            collections::reflect(ctx, "deleteProperty", &[map, Value::str(key)])?;
        }
    }
    Ok(())
}
fn get(ctx: &mut Ctx, el: Value, key: &str, multi: bool) -> Js {
    let host = aria::receiver(ctx, &el)?;
    let roots = chain(ctx, host)?;
    let refs = state(ctx, &el, "__aomRefs")?;
    let explicit = ctx.member_get(&refs, key)?;
    let mut result = vec![];
    if explicit.as_obj().is_some() {
        for v in items(ctx, &explicit)? {
            let id = aria::receiver(ctx, &v)?;
            if roots.contains(&chain(ctx, id)?[0]) {
                result.push(v)
            }
        }
    } else {
        let value = attr(ctx, &el, key)?;
        if matches!(value, Null | Undefined) {
            clear(ctx, &el, key)?;
            return Ok(Null);
        }
        let value = ctx.coerce_string(&value)?;
        if !multi {
            if value.is_empty() {
                return Ok(Null);
            }
            return Ok(resolve_id(ctx, roots[0], &value)?.unwrap_or(Null));
        }
        for token in value.split_ascii_whitespace() {
            if let Some(el) = resolve_id(ctx, roots[0], token)? {
                result.push(el)
            }
        }
    }
    if !multi {
        return Ok(result.pop().unwrap_or(Null));
    }
    let cache = state(ctx, &el, "__aomCache")?;
    let prev = ctx.member_get(&cache, key)?;
    if prev.as_obj().is_some() {
        let list = items(ctx, &prev)?;
        if list.len() == result.len()
            && list
                .iter()
                .zip(&result)
                .all(|(a, b)| ctx.values_strict_equal(a, b))
        {
            return Ok(prev);
        }
    }
    let arr = ctx.make_array(result);
    let object = global(ctx, "Object")?;
    let frozen = invoke(ctx, &object, "freeze", &[arr])?;
    ctx.member_set(&cache, key, frozen.clone())?;
    Ok(frozen)
}
pub(super) fn elements(ctx: &mut Ctx, value: &Value, multi: bool) -> Js<Vec<Value>> {
    let mut values = vec![];
    if multi {
        let sym = global(ctx, "Symbol")?;
        let key = ctx.member_get(&sym, "iterator")?;
        let f = collections::reflect(ctx, "get", &[value.clone(), key])?;
        if !f.is_callable() {
            return Err(ctx.make_error("TypeError", "Expected a sequence of elements"));
        }
        let iter = ctx.invoke(f, value.clone(), &[])?;
        loop {
            let step = invoke(ctx, &iter, "next", &[])?;
            if flag(ctx, &step, "done")? {
                break;
            }
            let next = ctx.member_get(&step, "value")?;
            aria::receiver(ctx, &next)?;
            values.push(next);
        }
    } else {
        aria::receiver(ctx, value)?;
        values.push(value.clone())
    }
    Ok(values)
}
fn set(ctx: &mut Ctx, el: Value, key: &str, multi: bool, value: &Value) -> Js {
    let id = aria::receiver(ctx, &el)?;
    let id = Num(id.0 as f64);
    if matches!(value, Null | Undefined) {
        clear(ctx, &el, key)?;
        return call(ctx, "__removeAttr", &[id, Value::str(key)]);
    }
    let values = elements(ctx, value, multi)?;
    clear(ctx, &el, key)?;
    let refs = state(ctx, &el, "__aomRefs")?;
    let list = ctx.make_array(values);
    ctx.member_set(&refs, key, list)?;
    call(ctx, "__setAttr", &[id, Value::str(key), Value::str("")])
}
fn reference(ctx: &mut Ctx, proto: &Value, name: &'static str, key: &'static str) {
    let multi = name.ends_with("Elements");
    let get = ctx.new_native_fn(
        &format!("get {name}"),
        0,
        Rc::new(move |ctx, el, _| get(ctx, el, key, multi)),
    );
    let set = ctx.new_native_fn(
        &format!("set {name}"),
        1,
        Rc::new(move |ctx, el, args| set(ctx, el, key, multi, arg(args, 0))),
    );
    ctx.define_accessor_value(proto, name, Some(get), Some(set), true);
}

fn reflected_keyword(ctx: &mut Ctx, proto: &Value, name: &'static str, key: &'static str) {
    let get = ctx.new_native_fn(
        &format!("get {name}"),
        0,
        Rc::new(move |ctx, el, _| {
            let raw = attr(ctx, &el, key)?;
            if key == "popover" && matches!(raw, Null | Undefined) {
                return Ok(Null);
            }
            let value = ctx.coerce_string(&raw)?;
            if key == "command" && value.starts_with("--") {
                return Ok(raw);
            }
            let value = value.to_ascii_lowercase();
            Ok(Value::str(match (key, value.as_str()) {
                (
                    "command",
                    "show-modal" | "close" | "request-close" | "show-popover" | "hide-popover"
                    | "toggle-popover",
                ) => &value,
                ("command", _) => "",
                ("popover", "" | "auto") => "auto",
                ("popover", "hint") => "hint",
                ("popover", _) => "manual",
                (_, "show") => "show",
                (_, "hide") => "hide",
                _ => "toggle",
            }))
        }),
    );
    let set = ctx.new_native_fn(
        &format!("set {name}"),
        1,
        Rc::new(move |ctx, el, args| {
            let v = arg(args, 0);
            if key == "popover" && matches!(v, Null | Undefined) {
                return invoke(ctx, &el, "removeAttribute", &[Value::str(key)]);
            }
            let text = ctx.coerce_string(v)?;
            invoke(
                ctx,
                &el,
                "setAttribute",
                &[Value::str(key), Value::str(text)],
            )
        }),
    );
    ctx.define_accessor_value(proto, name, Some(get), Some(set), true);
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let proto = prototype(ctx, "Element")?;
    for &(name, key) in PROPERTIES {
        reference(ctx, &proto, name, key);
    }
    let button = prototype(ctx, "HTMLButtonElement")?;
    reference(ctx, &button, "commandForElement", "commandfor");
    reflected_keyword(ctx, &button, "command", "command");
    let html = prototype(ctx, "HTMLElement")?;
    reflected_keyword(ctx, &html, "popover", "popover");
    for class in ["HTMLButtonElement", "HTMLInputElement"] {
        let proto = prototype(ctx, class)?;
        reference(ctx, &proto, "popoverTargetElement", "popovertarget");
        reflected_keyword(ctx, &proto, "popoverTargetAction", "popovertargetaction");
    }
    let f = ctx.new_native_fn(
        "__aomNoteAttrChange",
        2,
        Rc::new(|ctx, _, args| {
            if let [el, Value::Str(key), ..] = args {
                if matches!(&**key, "popovertarget" | "commandfor")
                    || PROPERTIES.iter().any(|(_, attr)| *attr == &**key)
                {
                    clear(ctx, el, key)?;
                }
            }
            Ok(Undefined)
        }),
    );
    hidden(ctx, &ctx.global_this(), "__aomNoteAttrChange", f)
}
