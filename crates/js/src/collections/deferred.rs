//! Avoid initializing thousands of wrappers when a collection scan only
//! checks node types or probes for missing expandos. Cache a shape per tag.
use super::*;
use lumen::embed::WeakObject;

pub(super) fn element(ctx: &mut Ctx, id: dom::NodeId) -> Js {
    let state = host_state(ctx);
    if let Some(obj) = state
        .node_wrappers
        .borrow()
        .get(&id)
        .and_then(WeakObject::upgrade)
    {
        return Ok(obj);
    }
    let n = Num(id.0 as f64);
    let meta = ctx.member_get(&root(ctx, "browser.names"), &id.0.to_string())?;
    let tag = match &state.doc.borrow().get(id).data {
        dom::NodeData::Element(e) if e.namespace.is_none() && !e.tag.contains('-') => {
            Some(e.tag.clone())
        }
        _ => None,
    };
    let Some(tag) = tag.filter(|_| matches!(meta, Undefined)) else {
        return wrappers::wrap(ctx, Undefined, &[n, meta]);
    };
    let shapes = root(ctx, "collections.shapes");
    let shape = ctx.member_get(&shapes, &tag)?;
    if matches!(shape, Undefined) {
        let sample = wrappers::wrap(ctx, Undefined, &[n, meta])?;
        let shape = ctx.new_object_with_proto(&Null);
        let names = ctx.new_object_with_proto(&Null);
        let keys = reflect(ctx, "ownKeys", std::slice::from_ref(&sample))?;
        for i in 0..len(ctx, &keys)? {
            if let Value::Str(k) = ctx.member_get(&keys, &i.to_string())? {
                ctx.member_set(&names, &k, Bool(true))?;
            }
        }
        let proto = ctx.prototype_of(&sample);
        ctx.member_set(&shape, "names", names)?;
        ctx.member_set(&shape, "prototype", proto)?;
        ctx.member_set(&shapes, &tag, shape)?;
        return Ok(sample);
    }
    let obj = Value::Obj(ctx.new_object());
    ctx.member_set(&obj, "__node", n)?;
    ctx.member_set(&obj, "__nodeRealmToken", root(ctx, "browser.nodeToken"))?;
    let proxy = ctx.construct_value(
        root(ctx, "collections.proxy"),
        &[obj.clone(), root(ctx, "collections.deferred")],
    )?;
    remember(ctx, &obj, &shape)?;
    state
        .node_wrappers
        .borrow_mut()
        .insert(id, WeakObject::new(&proxy).unwrap());
    Ok(proxy)
}
fn trap(ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
    let target = &args[0];
    let shape = record(ctx, target)?;
    if !matches!(shape, Null) {
        let proto = ctx.member_get(&shape, "prototype")?;
        if op == "getPrototypeOf" {
            return Ok(proto);
        }
        if op == "get" {
            if let Value::Str(k) = &args[1] {
                match &**k {
                    "nodeType" => return Ok(Num(1.)),
                    "__node" | "__nodeRealmToken" => return ctx.member_get(target, k),
                    _ if !k.starts_with("on") && !k.starts_with("__") => {
                        let names = ctx.member_get(&shape, "names")?;
                        if !ctx.member_get(&names, k)?.boolean_value(ctx)
                            && !reflect(ctx, "has", &[proto, args[1].clone()])?.boolean_value(ctx)
                        {
                            return Ok(Undefined);
                        }
                    }
                    _ => {}
                }
            }
        }
        // Publish the initialized state before any reentrant property accesses.
        remember(ctx, target, &Null)?;
        let number = ctx.member_get(target, "__node")?;
        let Some(id) = wrappers::node_id(ctx, &number) else {
            return Err(ctx.make_error("TypeError", "Invalid collection entry"));
        };
        let proxy = host_state(ctx)
            .node_wrappers
            .borrow()
            .get(&id)
            .and_then(WeakObject::upgrade);
        wrappers::wrap(ctx, Undefined, &[number, Undefined, target.clone()])?;
        if let Some(proxy) = proxy {
            let enrich = ctx.member_get(&ctx.global_this(), "__enrichElement")?;
            if enrich.is_callable() {
                ctx.invoke(enrich, Undefined, &[proxy])?;
            }
        }
    }
    reflect(ctx, op, args)
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let shapes = ctx.new_object_with_proto(&Null);
    ctx.set_realm_value_for_host(&g, "collections.shapes", shapes);
    let handler = ctx.new_object_with_proto(&Null);
    for (op, n) in [
        ("get", 3),
        ("set", 4),
        ("has", 2),
        ("ownKeys", 1),
        ("getOwnPropertyDescriptor", 2),
        ("defineProperty", 3),
        ("getPrototypeOf", 1),
        ("setPrototypeOf", 2),
        ("deleteProperty", 2),
        ("preventExtensions", 1),
    ] {
        let f = ctx.new_native_fn(op, n, Rc::new(move |ctx, _, args| trap(ctx, op, args)));
        ctx.member_set(&handler, op, f)?;
    }
    ctx.set_realm_value_for_host(&g, "collections.deferred", handler);
    Ok(())
}
