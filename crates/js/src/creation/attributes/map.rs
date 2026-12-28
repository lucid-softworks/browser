//! NamedNodeMap indexing and enumeration query the current arena order.
//! Only the exposed Attr wrappers are cached.
use super::*;

fn invoke(ctx: &mut Ctx, el: &Value, name: &str, args: &[Value]) -> Js {
    let f = ctx.member_get(el, name)?;
    ctx.invoke(f, el.clone(), args)
}
fn method(ctx: &mut Ctx, el: Value, op: &str, args: &[Value]) -> Js {
    let id = element(ctx, &el)?;
    match op {
        "item" => {
            let i = ctx
                .coerce_number(arg(args, 0))?
                .trunc()
                .rem_euclid(4294967296.) as usize;
            keys(ctx, id)
                .get(i)
                .map_or(Ok(Null), |k| node::bound(ctx, &el, id, k))
        }
        "values" => {
            let items = keys(ctx, id)
                .iter()
                .map(|k| node::bound(ctx, &el, id, k))
                .collect::<Js<Vec<_>>>()?;
            let array = ctx.make_array(items);
            ctx.invoke(root(ctx, "attributes.values"), array, &[])
        }
        "setNamedItem" | "setNamedItemNS" => invoke(ctx, &el, "setAttributeNode", args),
        _ => {
            let name = if op.ends_with("NS") {
                "getAttributeNodeNS"
            } else {
                "getAttributeNode"
            };
            let a = invoke(ctx, &el, name, args)?;
            if op.starts_with("get") {
                return Ok(a);
            }
            if matches!(a, Null | Undefined) {
                return Err(mutations::error(ctx, "NotFoundError"));
            }
            invoke(ctx, &el, "removeAttributeNode", &[a])
        }
    }
}
fn lowercase(ctx: &mut Ctx, el: &Value) -> Js<bool> {
    if !matches!(ctx.member_get(el,"namespaceURI")?,Value::Str(v) if &*v==HTML)
        || ctx.member_get(el, "__nonHtmlDocument")?.boolean_value(ctx)
    {
        return Ok(false);
    }
    let owner = ctx.member_get(el, "ownerDocument")?;
    let doc = ctx.member_get(&ctx.global_this(), "document")?;
    Ok(matches!(owner, Null | Undefined)
        || ctx.values_strict_equal(&owner, &doc)
        || matches!(ctx.member_get(&owner,"contentType")?,Value::Str(s) if &*s=="text/html"))
}
fn trap(ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
    let b = bag(ctx, &args[0])?;
    let el = ctx.member_get(&b, "owner")?;
    let id = element(ctx, &el)?;
    if op == "ownKeys" {
        let names = keys(ctx, id);
        let mut out = (0..names.len())
            .map(|i| i.to_string())
            .collect::<indexmap::IndexSet<_>>();
        let lower = lowercase(ctx, &el)?;
        for k in names {
            let q = meta(ctx, id, &k).qualified;
            if !lower || !q.bytes().any(|c| c.is_ascii_uppercase()) {
                out.insert(q);
            }
        }
        return Ok(primitives::js_str_array(
            ctx,
            &out.into_iter().collect::<Vec<_>>(),
        ));
    }
    if op == "get" && ctx.values_strict_equal(&args[1], &root(ctx, "attributes.iterator")) {
        return ctx.member_get(&b, "values");
    }
    let Value::Str(key) = &args[1] else {
        return reflect(ctx, op, args);
    };
    let key = decode_lumen_string(key);
    let pos = key.parse::<usize>().ok();
    if op == "has" {
        if let Some(i) = pos {
            return Ok(Bool(i < keys(ctx, id).len()));
        }
        return reflect(ctx, op, args);
    }
    if op == "get"
        && matches!(
            key.as_str(),
            "item"
                | "getNamedItem"
                | "getNamedItemNS"
                | "setNamedItem"
                | "setNamedItemNS"
                | "removeNamedItem"
                | "removeNamedItemNS"
        )
    {
        return ctx.member_get(&b, &key);
    }
    let value = if key == "length" {
        Num(keys(ctx, id).len() as f64)
    } else if let Some(i) = pos {
        let Some(k) = keys(ctx, id).get(i).cloned() else {
            return Ok(Undefined);
        };
        node::bound(ctx, &el, id, &k)?
    } else {
        // Web IDL named properties cannot shadow inherited members.
        if reflect(ctx, "has", &args[..2])?.boolean_value(ctx) {
            return reflect(ctx, op, args);
        }
        let Some(k) = qualified(ctx, id, &key) else {
            return reflect(ctx, op, args);
        };
        if op != "get" && key.bytes().any(|c| c.is_ascii_uppercase()) && lowercase(ctx, &el)? {
            return reflect(ctx, op, args);
        }
        node::bound(ctx, &el, id, &k)?
    };
    if op == "get" {
        return Ok(value);
    }
    let desc = ctx.new_object_with_proto(&Null);
    for (k, v) in [
        ("value", value),
        ("writable", Bool(false)),
        ("configurable", Bool(true)),
        ("enumerable", Bool(pos.is_some())),
    ] {
        ctx.member_set(&desc, k, v)?;
    }
    Ok(desc)
}
fn get(ctx: &mut Ctx, el: Value, _: &[Value]) -> Js {
    element(ctx, &el)?;
    let state = bag(ctx, &el)?;
    let map = ctx.member_get(&state, "map")?;
    if !matches!(map, Undefined) {
        return Ok(map);
    }
    let ctor = ctx.member_get(&ctx.global_this(), "NamedNodeMap")?;
    let target = if ctor.is_callable() {
        let p = ctx.member_get(&ctor, "prototype")?;
        ctx.new_object_with_proto(&p)
    } else {
        Value::Obj(ctx.new_object())
    };
    let b = bag(ctx, &target)?;
    ctx.member_set(&b, "owner", el.clone())?;
    for (op, n) in [
        ("item", 1),
        ("getNamedItem", 1),
        ("getNamedItemNS", 2),
        ("setNamedItem", 1),
        ("setNamedItemNS", 1),
        ("removeNamedItem", 1),
        ("removeNamedItemNS", 2),
        ("values", 0),
    ] {
        let f = ctx.new_native_fn(
            op,
            n,
            Rc::new(move |ctx, el, args| method(ctx, el, op, args)),
        );
        let bound = ctx.invoke(root(ctx, "attributes.bind"), f, std::slice::from_ref(&el))?;
        ctx.member_set(&b, op, bound)?;
    }
    let map = ctx.construct_value(
        root(ctx, "collections.proxy"),
        &[target, root(ctx, "attributes.handler")],
    )?;
    ctx.member_set(&state, "map", map.clone())?;
    Ok(map)
}
pub(super) fn install(ctx: &mut Ctx, proto: &Value) -> Js<()> {
    let g = ctx.global_this();
    let handler = ctx.new_object_with_proto(&Null);
    for (op, n) in [
        ("get", 3),
        ("has", 2),
        ("ownKeys", 1),
        ("getOwnPropertyDescriptor", 2),
    ] {
        let f = ctx.new_native_fn(op, n, Rc::new(move |ctx, _, args| trap(ctx, op, args)));
        ctx.member_set(&handler, op, f)?;
    }
    ctx.set_realm_value_for_host(&g, "attributes.handler", handler);
    for (class, key, slot) in [
        ("Array", "values", "attributes.values"),
        ("Function", "bind", "attributes.bind"),
        ("Symbol", "iterator", "attributes.iterator"),
    ] {
        let ctor = ctx.member_get(&g, class)?;
        let p = if class == "Symbol" {
            ctor
        } else {
            ctx.member_get(&ctor, "prototype")?
        };
        let v = ctx.member_get(&p, key)?;
        ctx.set_realm_value_for_host(&g, slot, v);
    }
    let f = ctx.new_native_fn("get attributes", 0, Rc::new(get));
    ctx.define_accessor_value(proto, "attributes", Some(f), None, true);
    Ok(())
}
