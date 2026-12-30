//! Namespace-aware attribute storage. The arena stores strings by key, so
//! two namespaces with the same qualified name need distinct physical keys.
//! Only namespaced operations allocate the extra metadata.
use super::*;
use collections::{reflect, root};
use dom::NodeId;
use Value::{Bool, Null, Num, Undefined};
mod map;
mod node;
type Js<T = Value> = Result<T, Value>;

fn arg(args: &[Value], i: usize) -> &Value {
    args.get(i).unwrap_or(&Undefined)
}
fn string(ctx: &mut Ctx, v: &Value) -> Js<String> {
    Ok(decode_lumen_string(&ctx.coerce_string(v)?))
}
fn nullable(ctx: &mut Ctx, v: &Value) -> Js<Option<String>> {
    if matches!(v, Null | Undefined) {
        Ok(None)
    } else {
        Ok(Some(string(ctx, v)?))
    }
}
fn field(ctx: &mut Ctx, obj: &Value, key: &str) -> Js<Option<String>> {
    let v = ctx.member_get(obj, key)?;
    nullable(ctx, &v)
}
fn element(ctx: &mut Ctx, el: &Value) -> Js<NodeId> {
    if !ctx.has_own_value(el, &Value::str("__node"))? {
        return Err(ctx.make_error("TypeError", "Illegal invocation"));
    }
    let raw = ctx.member_get(el, "__node")?;
    wrappers::node_id(ctx, &raw)
        .filter(|id| {
            matches!(
                host_state(ctx).doc.borrow().get(*id).data,
                dom::NodeData::Element(_)
            )
        })
        .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))
}
fn bag(ctx: &mut Ctx, obj: &Value) -> Js {
    let map = root(ctx, "attributes.map");
    let b = ctx.invoke(
        root(ctx, "collections.get"),
        map.clone(),
        std::slice::from_ref(obj),
    )?;
    if !matches!(b, Undefined) {
        return Ok(b);
    }
    let b = ctx.new_object_with_proto(&Null);
    ctx.invoke(root(ctx, "collections.set"), map, &[obj.clone(), b.clone()])?;
    Ok(b)
}
fn keys(ctx: &mut Ctx, id: NodeId) -> Vec<String> {
    match &host_state(ctx).doc.borrow().get(id).data {
        dom::NodeData::Element(e) => e.attrs.keys().cloned().collect(),
        _ => vec![],
    }
}
fn read(ctx: &mut Ctx, id: NodeId, key: &str) -> Value {
    match &host_state(ctx).doc.borrow().get(id).data {
        dom::NodeData::Element(e) => e.attrs.get(key).map_or(Null, |s| js_str(ctx, s)),
        _ => Null,
    }
}
fn meta(ctx: &mut Ctx, id: NodeId, key: &str) -> Name {
    host_state(ctx)
        .attribute_names
        .borrow()
        .get(&id)
        .and_then(|m| m.get(key))
        .cloned()
        .unwrap_or_else(|| Name {
            ns: None,
            prefix: None,
            local: key.into(),
            qualified: key.into(),
        })
}
pub(super) fn qualified(ctx: &mut Ctx, id: NodeId, name: &str) -> Option<String> {
    let state = host_state(ctx);
    let names = state.attribute_names.borrow();
    let doc = state.doc.borrow();
    let dom::NodeData::Element(e) = &doc.get(id).data else {
        return None;
    };
    let Some(map) = names.get(&id) else {
        return e.attrs.contains_key(name).then(|| name.into());
    };
    e.attrs
        .keys()
        .find(|k| map.get(*k).map_or(k.as_str(), |m| &m.qualified) == name)
        .cloned()
}
pub(crate) fn by_ns(ctx: &mut Ctx, id: NodeId, ns: Option<&str>, local: &str) -> Option<String> {
    keys(ctx, id).into_iter().find(|k| {
        let m = meta(ctx, id, k);
        m.ns.as_deref() == ns && m.local == local
    })
}
fn free_key(ctx: &mut Ctx, id: NodeId, name: &str) -> String {
    let mut key = name.to_owned();
    let mut i = 0;
    while !matches!(read(ctx, id, &key), Null) {
        i += 1;
        key = format!("{name}\u{e000}{i}");
    }
    key
}
pub(super) fn frame_attribute_changed(ctx: &mut Ctx, el: &Value, id: NodeId) -> Js<()> {
    let frame = matches!(&host_state(ctx).doc.borrow().get(id).data,
        dom::NodeData::Element(e) if e.tag == "iframe");
    if frame && ctx.member_get(el, "isConnected")?.boolean_value(ctx) {
        call_global_fn(ctx, "__loadFrameEl", std::slice::from_ref(el));
    }
    Ok(())
}
fn remove(ctx: &mut Ctx, el: &Value, id: NodeId, key: &str) -> Js<()> {
    node::detach(ctx, el, id, key)?;
    let state = host_state(ctx);
    style_query::remove_dom_attribute(&state, id, key.into());
    svg_interfaces::members::list_changed(ctx, el, key)?;
    if key.starts_with("on") {
        events::handlers::attribute(ctx, el, key, None)?;
    }
    if key == "type" {
        environment::input::selection(ctx, el)?;
    }
    if key == "src" {
        environment::mse::attach(ctx, el, id, "")?;
    }
    if let Some(names) = state.attribute_names.borrow_mut().get_mut(&id) {
        names.remove(key);
    }
    if matches!(key, "srcdoc" | "loading") {
        frame_attribute_changed(ctx, el, id)?;
    }
    Ok(())
}
fn method(ctx: &mut Ctx, el: Value, op: &str, args: &[Value]) -> Js {
    let id = element(ctx, &el)?;
    let a = arg(args, 0);
    let b = arg(args, 1);
    let state = host_state(ctx);
    match op {
        "getAttributeNames" => {
            let names = keys(ctx, id)
                .iter()
                .map(|k| meta(ctx, id, k).qualified)
                .collect::<Vec<_>>();
            return Ok(primitives::js_str_array(ctx, &names));
        }
        "setAttributeNode" | "setAttributeNodeNS" | "removeAttributeNode" => {
            return node::modify(ctx, &el, id, a, op == "removeAttributeNode")
        }
        "setAttributeNS" => {
            let m = Name::extract(ctx, args)?.decoded();
            let v = nullable(ctx, arg(args, 2))?.unwrap_or_default();
            let key = by_ns(ctx, id, m.ns.as_deref(), &m.local).unwrap_or_else(|| {
                let key = free_key(ctx, id, &m.qualified);
                state
                    .attribute_names
                    .borrow_mut()
                    .entry(id)
                    .or_default()
                    .insert(key.clone(), m);
                key
            });
            style_query::set_dom_attribute(&state, id, key.clone(), v);
            svg_interfaces::members::list_changed(ctx, &el, &key)?;
            return Ok(Undefined);
        }
        "hasAttributeNS" => {
            let f = ctx.member_get(&el, "getAttributeNS")?;
            return Ok(Bool(!matches!(
                ctx.invoke(f, el, &[a.clone(), b.clone()])?,
                Null | Undefined
            )));
        }
        _ => {}
    }
    let mut name = String::new();
    let key = if op.ends_with("NS") {
        let ns = nullable(ctx, a)?.filter(|s| !s.is_empty());
        let local = string(ctx, b)?;
        by_ns(ctx, id, ns.as_deref(), &local)
    } else {
        if op == "removeAttribute" && args.is_empty() {
            return Err(ctx.make_error("TypeError", "Missing attribute name"));
        }
        name = string(ctx, a)?;
        if op == "toggleAttribute" && (name.is_empty() || !name.chars().all(valid_char)) {
            return Err(exception(ctx, false));
        }
        if matches!(ctx.member_get(&el,"namespaceURI")?,Value::Str(ns) if &*ns==HTML) {
            name.make_ascii_lowercase()
        }
        qualified(ctx, id, &name)
    };
    match op {
        "getAttributeNode" | "getAttributeNodeNS" => {
            key.map_or(Ok(Null), |k| node::bound(ctx, &el, id, &k))
        }
        "getAttributeNS" => Ok(key.map_or(Null, |k| read(ctx, id, &k))),
        "toggleAttribute" => {
            if let Some(k) = key {
                if !matches!(b, Undefined | Bool(false)) {
                    return Ok(Bool(true));
                }
                remove(ctx, &el, id, &k)?;
                Ok(Bool(false))
            } else if matches!(b, Undefined | Bool(true)) {
                style_query::set_dom_attribute(&state, id, name, String::new());
                Ok(Bool(true))
            } else {
                Ok(Bool(false))
            }
        }
        _ => {
            let old = if let Some(k) = key {
                let v = read(ctx, id, &k);
                remove(ctx, &el, id, &k)?;
                v
            } else {
                Null
            };
            if op == "removeAttribute" {
                if name == "id" || name == "name" {
                    call_global_fn(ctx, "__documentNamedInvalidate", &[]);
                }
                let nm = js_str(ctx, &name);
                call_global_fn(ctx, "__aomNoteAttrChange", &[el.clone(), nm.clone()]);
                if !matches!(old, Null) {
                    call_global_fn(ctx, "__ceNoteAttrChange", &[el, nm, old, Null]);
                }
            }
            Ok(Undefined)
        }
    }
}
pub(super) fn install(ctx: &mut Ctx, proto: &Value, interfaces: &wrappers::Interfaces) -> Js<()> {
    let g = ctx.global_this();
    let weak = ctx.member_get(&g, "WeakMap")?;
    let map = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(&g, "attributes.map", map);
    for (op, n) in [
        ("setAttributeNodeNS", 1),
        ("setAttributeNode", 1),
        ("toggleAttribute", 2),
        ("getAttributeNodeNS", 2),
        ("getAttributeNode", 1),
        ("removeAttributeNode", 1),
        ("removeAttributeNS", 2),
        ("hasAttributeNS", 2),
        ("getAttributeNS", 2),
        ("setAttributeNS", 3),
        ("getAttributeNames", 0),
        ("removeAttribute", 1),
    ] {
        let f = ctx.new_native_fn(
            op,
            n,
            Rc::new(move |ctx, el, args| {
                if let Some(native) = receiver_method(ctx, &el, op)? {
                    return ctx.invoke(native, el, args);
                }
                method(ctx, el, op, args)
            }),
        );
        ctx.set_realm_value_for_host(&ctx.global_this(), op, f.clone());
        interfaces.builtin(ctx, proto, op, f)?;
    }
    map::install(ctx, proto)
}
pub(super) fn factories(ctx: &mut Ctx, g: &Value) -> Js<()> {
    node::factories(ctx, g)
}
