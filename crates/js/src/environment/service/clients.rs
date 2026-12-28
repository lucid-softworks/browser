use super::*;
fn page(ctx: &mut Ctx) -> Js {
    let g = ctx.global_this();
    if let Some(c) = ctx.realm_value_for_host(&g, "service.client") {
        return Ok(c);
    }
    let c = instance(ctx, "WindowClient")?;
    for (k, v) in [
        ("id", "client-1"),
        ("type", "window"),
        ("frameType", "top-level"),
        ("visibilityState", "visible"),
    ] {
        readonly(ctx, &c, k, Value::str(v))?;
    }
    readonly(ctx, &c, "focused", Bool(true))?;
    let get = ctx.new_native_fn("get url", 0, Rc::new(|ctx, _, _| base(ctx)));
    ctx.define_accessor_value(&c, "url", Some(get), None, true);
    methods(ctx, &c, &[("focus", 0), ("navigate", 1)], |ctx, c, _, _| {
        promise(ctx, Ok(c))
    })?;
    let post = ctx.new_native_fn(
        "postMessage",
        2,
        Rc::new(|ctx, _, args| post(ctx, None, args)),
    );
    hidden(ctx, &c, "postMessage", post)?;
    ctx.set_realm_value_for_host(&g, "service.client", c.clone());
    Ok(c)
}
pub(super) fn post(ctx: &mut Ctx, worker: Option<&Value>, args: &[Value]) -> Js {
    let c = container(ctx);
    let (target, source, kind) = if let Some(worker) = worker {
        let scope = ctx.member_get(worker, "__scope")?;
        if scope.as_obj().is_none() {
            return Ok(Undefined);
        }
        (scope, page(ctx)?, "ExtendableMessageEvent")
    } else {
        let sw = ctx.member_get(&c, "controller")?;
        (c, sw, "MessageEvent")
    };
    let data = clone::message(ctx, arg(args, 0).clone())?;
    let ports = channel::ports(ctx, arg(args, 1))?;
    let loc = global(ctx, "location")?;
    let origin = ctx.member_get(&loc, "origin")?;
    let ev = event(
        ctx,
        kind,
        "message",
        &[
            ("data", data),
            ("origin", origin),
            ("lastEventId", Value::str("")),
            ("source", source),
            ("ports", ports),
        ],
    )?;
    enqueue(ctx, &target, ev)
}
pub(super) fn make(ctx: &mut Ctx, sw: &Value) -> Js {
    let clients = instance(ctx, "Clients")?;
    hidden(ctx, &clients, "__worker", sw.clone())?;
    methods(
        ctx,
        &clients,
        &[("get", 1), ("matchAll", 1), ("openWindow", 0), ("claim", 0)],
        operation,
    )?;
    Ok(clients)
}
fn operation(ctx: &mut Ctx, obj: Value, op: &'static str, args: &[Value]) -> Js {
    let sw = ctx.member_get(&obj, "__worker")?;
    let c = container(ctx);
    let ctrl = ctx.member_get(&c, "controller")?;
    let controls = ctx.values_strict_equal(&ctrl, &sw);
    let result = match op {
        "get" => {
            let client = page(ctx)?;
            let id = ctx.member_get(&client, "id")?;
            if ctx.values_strict_equal(&id, arg(args, 0)) {
                client
            } else {
                Undefined
            }
        }
        "matchAll" => {
            let opts = dictionary(ctx, arg(args, 0))?;
            let list = if controls || flag(ctx, &opts, "includeUncontrolled")? {
                vec![page(ctx)?]
            } else {
                vec![]
            };
            ctx.make_array(list)
        }
        "claim" => {
            let reg = ctx.member_get(&sw, "__registration")?;
            if !controls
                && matches!(
                    field(ctx, &sw, "state")?.as_ref(),
                    "activating" | "activated"
                )
                && matches_page(ctx, &reg)?
            {
                ctx.member_set(&c, "controller", sw)?;
                fire(ctx, &c, "controllerchange")?;
            }
            Undefined
        }
        _ => Null,
    };
    promise(ctx, Ok(result))
}
