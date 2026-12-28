//! Attr is a non-arena node. A private record switches between an owner
//! and an independent string without replacing the page-visible object.
use super::*;

fn cache(ctx: &mut Ctx, el: &Value) -> Js {
    let b = bag(ctx, el)?;
    let cache = ctx.member_get(&b, "nodes")?;
    if !matches!(cache, Undefined) {
        return Ok(cache);
    }
    let cache = ctx.new_object_with_proto(&Null);
    ctx.member_set(&b, "nodes", cache.clone())?;
    Ok(cache)
}
fn bind(ctx: &mut Ctx, attr: &Value, el: &Value, key: &str) -> Js<()> {
    let b = bag(ctx, attr)?;
    let k = js_str(ctx, key);
    ctx.member_set(&b, "key", k.clone())?;
    wrappers::hidden(ctx, attr, "__attrKey", k)?;
    ctx.member_set(&b, "owner", el.clone())?;
    let cache = cache(ctx, el)?;
    ctx.member_set(&cache, key, attr.clone())
}
pub(super) fn bound(ctx: &mut Ctx, el: &Value, id: NodeId, key: &str) -> Js {
    let cache = cache(ctx, el)?;
    let attr = ctx.member_get(&cache, key)?;
    if !matches!(attr, Undefined) {
        return Ok(attr);
    }
    let name = meta(ctx, id, key);
    let attr = create(ctx, name, Value::str(""))?;
    bind(ctx, &attr, el, key)?;
    Ok(attr)
}
pub(super) fn detach(ctx: &mut Ctx, el: &Value, id: NodeId, key: &str) -> Js<()> {
    let b = bag(ctx, el)?;
    let cache = ctx.member_get(&b, "nodes")?;
    if matches!(cache, Undefined) {
        return Ok(());
    }
    let attr = ctx.member_get(&cache, key)?;
    if matches!(attr, Undefined) {
        return Ok(());
    }
    let b = bag(ctx, &attr)?;
    let value = read(ctx, id, key);
    ctx.member_set(&b, "value", value)?;
    ctx.member_set(&b, "owner", Null)?;
    ctx.member_set(&cache, key, Undefined)
}
pub(super) fn modify(ctx: &mut Ctx, el: &Value, id: NodeId, attr: &Value, removing: bool) -> Js {
    if attr.as_obj().is_none() || ctx.member_get(attr, "nodeType")?.as_num_opt() != Some(2.) {
        return Err(ctx.make_error("TypeError", "Expected an Attr"));
    }
    let owner = ctx.member_get(attr, "ownerElement")?;
    let same = ctx.values_strict_equal(&owner, el);
    if removing {
        if !same {
            return Err(mutations::error(ctx, "NotFoundError"));
        }
        let key = field(ctx, attr, "__attrKey")?.unwrap_or_default();
        if matches!(read(ctx, id, &key), Null) {
            return Err(mutations::error(ctx, "NotFoundError"));
        }
        remove(ctx, el, id, &key)?;
        return Ok(attr.clone());
    }
    if !same && !matches!(owner, Null | Undefined) {
        return Err(mutations::error(ctx, "InUseAttributeError"));
    }
    let qualified = field(ctx, attr, "name")?.unwrap_or_default();
    let m = Name {
        ns: field(ctx, attr, "namespaceURI")?,
        prefix: field(ctx, attr, "prefix")?,
        local: field(ctx, attr, "localName")?.unwrap_or_else(|| qualified.clone()),
        qualified,
    };
    let value = field(ctx, attr, "value")?.unwrap_or_default();
    let (key, old) = if let Some(k) = by_ns(ctx, id, m.ns.as_deref(), &m.local) {
        let old = bound(ctx, el, id, &k)?;
        if ctx.values_strict_equal(&old, attr) {
            return Ok(old);
        }
        detach(ctx, el, id, &k)?;
        (k, old)
    } else {
        (free_key(ctx, id, &m.qualified), Null)
    };
    let state = host_state(ctx);
    style_query::set_dom_attribute(&state, id, key.clone(), value);
    svg_interfaces::members::list_changed(ctx, el, &key)?;
    state
        .attribute_names
        .borrow_mut()
        .entry(id)
        .or_default()
        .insert(key.clone(), m);
    bind(ctx, attr, el, &key)?;
    Ok(old)
}
fn access(ctx: &mut Ctx, attr: Value, op: &str, args: &[Value]) -> Js {
    let a = arg(args, 0);
    match op {
        "normalize" => return Ok(Undefined),
        "baseURI" => {
            let d = ctx.member_get(&ctx.global_this(), "document")?;
            return ctx.member_get(&d, "baseURI");
        }
        "isConnected" => return Ok(Bool(false)),
        "isEqualNode" | "isSameNode" => {
            if ctx.values_strict_equal(&attr, a) {
                return Ok(Bool(true));
            }
            if op == "isSameNode" {
                return Ok(Bool(false));
            }
            let f = host_get(ctx, "__nodesEqual");
            return ctx.invoke(f, Undefined, &[attr, a.clone()]);
        }
        _ => {}
    }
    let b = bag(ctx, &attr)?;
    let owner = ctx.member_get(&b, "owner")?;
    if op == "ownerElement" {
        return Ok(owner);
    }
    if matches!(
        op,
        "lookupNamespaceURI" | "lookupPrefix" | "isDefaultNamespace"
    ) {
        if matches!(owner, Null | Undefined) {
            return Ok(if op == "isDefaultNamespace" {
                Bool(nullable(ctx, a)?.unwrap_or_default().is_empty())
            } else {
                Null
            });
        }
        let f = ctx.member_get(&owner, op)?;
        return ctx.invoke(f, owner, args);
    }
    let v = if op == "set" {
        Some(nullable(ctx, a)?.unwrap_or_default())
    } else {
        None
    };
    if matches!(owner, Null | Undefined) {
        if let Some(v) = v {
            let s = js_str(ctx, &v);
            ctx.member_set(&b, "value", s)?;
            return Ok(Undefined);
        }
        return ctx.member_get(&b, "value");
    }
    let id = element(ctx, &owner)?;
    let key = field(ctx, &b, "key")?.unwrap_or_default();
    if let Some(v) = v {
        style_query::set_dom_attribute(&host_state(ctx), id, key.clone(), v);
        svg_interfaces::members::list_changed(ctx, &owner, &key)?;
        return Ok(Undefined);
    }
    Ok(match read(ctx, id, &key) {
        Null => Value::str(""),
        v => v,
    })
}
fn create(ctx: &mut Ctx, name: Name, value: Value) -> Js {
    let attr = Value::Obj(ctx.new_object());
    let b = bag(ctx, &attr)?;
    ctx.member_set(&b, "value", value)?;
    ctx.member_set(&b, "owner", Null)?;
    for (key, v) in [
        ("nodeType", Num(2.)),
        ("specified", Bool(true)),
        ("name", js_str(ctx, &name.qualified)),
        ("nodeName", js_str(ctx, &name.qualified)),
        ("localName", js_str(ctx, &name.local)),
        ("namespaceURI", name.ns.map_or(Null, |v| js_str(ctx, &v))),
        ("prefix", name.prefix.map_or(Null, |v| js_str(ctx, &v))),
    ] {
        ctx.member_set(&attr, key, v)?;
    }
    let methods = root(ctx, "attributes.methods");
    for op in [
        "isConnected",
        "baseURI",
        "ownerElement",
        "value",
        "nodeValue",
        "textContent",
    ] {
        let data = matches!(op, "value" | "nodeValue" | "textContent");
        let get = ctx.member_get(&methods, if data { "get" } else { op })?;
        let set = if data {
            Some(ctx.member_get(&methods, "set")?)
        } else {
            None
        };
        ctx.define_accessor_value(&attr, op, Some(get), set, true);
    }
    for op in [
        "lookupNamespaceURI",
        "lookupPrefix",
        "isDefaultNamespace",
        "isSameNode",
        "isEqualNode",
        "normalize",
    ] {
        let f = ctx.member_get(&methods, op)?;
        wrappers::hidden(ctx, &attr, op, f)?;
    }
    wrappers::hidden(ctx, &attr, "parentNode", Null)?;
    let empty = ctx.new_native_fn(
        "emptyChildren",
        0,
        Rc::new(|ctx, _, _| Ok(ctx.make_array(vec![]))),
    );
    let children = environment::call(ctx, "__makeNodeList", &[empty])?;
    wrappers::hidden(ctx, &attr, "childNodes", children)?;
    let ctor = ctx.member_get(&ctx.global_this(), "Attr")?;
    if ctor.is_callable() {
        let proto = ctx.member_get(&ctor, "prototype")?;
        reflect(ctx, "setPrototypeOf", &[attr.clone(), proto])?;
    }
    Ok(attr)
}
pub(super) fn factories(ctx: &mut Ctx, g: &Value) -> Js<()> {
    let methods = ctx.new_object_with_proto(&Null);
    for op in [
        "lookupNamespaceURI",
        "lookupPrefix",
        "isDefaultNamespace",
        "isSameNode",
        "isEqualNode",
        "normalize",
        "isConnected",
        "baseURI",
        "ownerElement",
        "get",
        "set",
    ] {
        let arity = usize::from(!matches!(
            op,
            "normalize" | "isConnected" | "baseURI" | "ownerElement" | "get"
        ));
        let f = ctx.new_native_fn(
            op,
            arity,
            Rc::new(move |ctx, obj, args| access(ctx, obj, op, args)),
        );
        ctx.member_set(&methods, op, f)?;
    }
    ctx.set_realm_value_for_host(g, "attributes.methods", methods);
    let doc = ctx.member_get(g, "document")?;
    for (op, n) in [
        ("createAttribute", 1),
        ("createAttributeNS", 2),
        ("__makeAttrNode", 5),
    ] {
        let f = ctx.new_native_fn(
            op,
            n,
            Rc::new(move |ctx, _, args| {
                let mut initial = Value::str("");
                let name = match op {
                    "createAttribute" => {
                        let local = string(ctx, arg(args, 0))?.to_ascii_lowercase();
                        if local.is_empty() {
                            return Err(exception(ctx, false));
                        }
                        Name {
                            qualified: local.clone(),
                            local,
                            prefix: None,
                            ns: None,
                        }
                    }
                    "createAttributeNS" => Name::extract(ctx, args)?.decoded(),
                    _ => {
                        let s = nullable(ctx, arg(args, 4))?.unwrap_or_default();
                        initial = js_str(ctx, &s);
                        Name {
                            ns: nullable(ctx, arg(args, 0))?,
                            prefix: nullable(ctx, arg(args, 1))?,
                            local: string(ctx, arg(args, 2))?,
                            qualified: string(ctx, arg(args, 3))?,
                        }
                    }
                };
                create(ctx, name, initial)
            }),
        );
        if n == 5 {
            set_host_value(ctx, op, f)?;
        } else {
            wrappers::hidden(ctx, &doc, op, f)?;
        }
    }
    Ok(())
}
