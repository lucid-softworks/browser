//! WebSocket objects and dispatch from the engine's numbered socket stream.
use super::*;
use collections::root;
mod stream;
pub(super) use stream::install_service_worker;
fn socket(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let url = Value::str(ctx.coerce_string(arg(args, 0))?);
    events::handlers::target(ctx, obj)?;
    for (k, v) in [
        ("url", url.clone()),
        ("readyState", Num(0.)),
        ("bufferedAmount", Num(0.)),
        ("protocol", Value::str("")),
        ("extensions", Value::str("")),
        ("binaryType", Value::str("blob")),
        ("onopen", Null),
        ("onmessage", Null),
        ("onclose", Null),
        ("onerror", Null),
    ] {
        ctx.member_set(obj, k, v)?;
    }
    let id = call(ctx, "__wsConnect", &[url])?;
    let key = id.to_rust_string_lossy(ctx);
    hidden(ctx, obj, "__wsid", id)?;
    ctx.member_set(&root(ctx, "socket.instances"), &key, obj.clone())?;
    Ok(Undefined)
}
fn operation(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let state = number(ctx, &obj, "readyState")?;
    let id = ctx.member_get(&obj, "__wsid")?;
    if op == "close" {
        if state < 2. {
            ctx.member_set(&obj, "readyState", Num(2.))?;
            ctx.invoke(root(ctx, "socket.close"), Undefined, &[id])?;
        }
    } else {
        if state != 1. {
            return Err(exception(
                ctx,
                "InvalidStateError",
                "WebSocket is not open.",
            ));
        }
        let data = arg(args, 0);
        let (kind, payload) = if data.is_string() {
            (0., data.clone())
        } else {
            let bytes = if data.as_obj().is_some() && flag(ctx, data, "__blobBytes")? {
                blob::bytes(ctx, data)?
            } else {
                encoding::bytes(ctx, data).unwrap_or_default()
            };
            (1., Value::str(primitives::base64_encode(&bytes)))
        };
        call(ctx, "__wsSend", &[id, Num(kind), payload])?;
    }
    Ok(Undefined)
}
fn deliver(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let registry = root(ctx, "socket.instances");
    let key = arg(args, 0).to_rust_string_lossy(ctx);
    let payload = arg(args, 2);
    let kind = ctx.coerce_number(arg(args, 1))? as i32;
    let ws = ctx.member_get(&registry, &key)?;
    if matches!(ws, Undefined) {
        return stream::deliver(ctx, &key, kind, payload);
    }
    let ty = match kind {
        0 => "open",
        1 | 2 => "message",
        3 => "close",
        4 => "error",
        _ => return Ok(Undefined),
    };
    let ev = event(ctx, "Event", ty, &[])?;
    match kind {
        0 => ctx.member_set(&ws, "readyState", Num(1.))?,
        1 => hidden(ctx, &ev, "data", payload.clone())?,
        2 => {
            let bytes =
                primitives::base64_decode(&payload.to_rust_string_lossy(ctx)).unwrap_or_default();
            let data = if &*field(ctx, &ws, "binaryType")? == "blob" {
                blob::make(ctx, &bytes, Value::str(""))?
            } else {
                blob::buffer(ctx, &bytes)?
            };
            hidden(ctx, &ev, "data", data)?;
        }
        3 => {
            ctx.member_set(&ws, "readyState", Num(3.))?;
            let s = payload.to_rust_string_lossy(ctx);
            let (code, reason) = s.split_once(':').unwrap_or(("1005", ""));
            let code = code.parse::<u32>().unwrap_or(1005);
            hidden(ctx, &ev, "code", Num(code.into()))?;
            hidden(ctx, &ev, "reason", Value::str(reason))?;
            hidden(ctx, &ev, "wasClean", Bool(code == 1000))?;
            collections::reflect(ctx, "deleteProperty", &[registry, Value::str(key)])?;
        }
        _ => {
            let msg = Value::str(ctx.coerce_string(payload)?);
            hidden(ctx, &ev, "message", msg)?;
        }
    }
    if let Err(e) = invoke(ctx, &ws, "dispatchEvent", &[ev]) {
        timers::report(ctx, &e);
    }
    Ok(Undefined)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let registry = ctx.new_object_with_proto(&Null);
    ctx.set_realm_value_for_host(&g, "socket.instances", registry);
    stream::install(ctx)?;
    let ctor = constructor(ctx, "WebSocket", 2, socket)?;
    hidden(ctx, &g, "WebSocket", ctor.clone())?;
    let p = ctx.member_get(&ctor, "prototype")?;
    for (i, k) in ["CONNECTING", "OPEN", "CLOSING", "CLOSED"]
        .into_iter()
        .enumerate()
    {
        ctx.member_set(&ctor, k, Num(i as f64))?;
        ctx.member_set(&p, k, Num(i as f64))?;
    }
    methods(ctx, &p, &[("send", 1), ("close", 2)], operation)?;
    let f = ctx.new_native_fn("__wsDeliver", 3, Rc::new(deliver));
    set_host_value(ctx, "__wsDeliver", f)
}
