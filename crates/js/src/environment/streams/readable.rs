use super::*;
pub(super) fn init(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let source = dictionary(ctx, arg(args, 0))?;
    for k in ["_queue", "_waiters"] {
        let a = ctx.make_array(vec![]);
        hidden(ctx, obj, k, a)?;
    }
    hidden(ctx, obj, "_reader", Null)?;
    hidden(ctx, obj, "_closed", Bool(false))?;
    hidden(ctx, obj, "_errored", Bool(false))?;
    let ctrl = object(ctx, &[("desiredSize", Num(1.))])?;
    hidden(ctx, &ctrl, "_stream", obj.clone())?;
    methods(
        ctx,
        &ctrl,
        &[("enqueue", 1), ("close", 0), ("error", 1)],
        control,
    )?;
    start(ctx, obj, source, ctrl)
}
fn wake(ctx: &mut Ctx, stream: &Value) -> Js {
    let waiters = ctx.member_get(stream, "_waiters")?;
    let empty = ctx.make_array(vec![]);
    hidden(ctx, stream, "_waiters", empty)?;
    for resolve in items(ctx, &waiters)? {
        ctx.invoke(resolve, Undefined, &[])?;
    }
    Ok(Undefined)
}
fn control(ctx: &mut Ctx, ctrl: Value, op: &'static str, args: &[Value]) -> Js {
    let stream = ctx.member_get(&ctrl, "_stream")?;
    let q = ctx.member_get(&stream, "_queue")?;
    match op {
        "enqueue" => {
            invoke(ctx, &q, "push", std::slice::from_ref(arg(args, 0)))?;
        }
        "close" => hidden(ctx, &stream, "_closed", Bool(true))?,
        _ => {
            hidden(ctx, &stream, "_errored", Bool(true))?;
            hidden(ctx, &stream, "_err", arg(args, 0).clone())?;
            ctx.member_set(&q, "length", Num(0.))?;
        }
    }
    wake(ctx, &stream)
}
fn step(ctx: &mut Ctx, stream: Value, _: &[Value]) -> Js {
    read(ctx, stream, false)
}
fn read(ctx: &mut Ctx, stream: Value, pulled: bool) -> Js {
    let q = ctx.member_get(&stream, "_queue")?;
    if flag(ctx, &q, "length")? {
        let value = invoke(ctx, &q, "shift", &[])?;
        return object(ctx, &[("value", value), ("done", Bool(false))]);
    }
    if flag(ctx, &stream, "_errored")? {
        return Err(ctx.member_get(&stream, "_err")?);
    }
    if flag(ctx, &stream, "_closed")? {
        return object(ctx, &[("value", Undefined), ("done", Bool(true))]);
    }
    if pulled {
        let wait = deferred(ctx)?;
        let list = ctx.member_get(&stream, "_waiters")?;
        invoke(ctx, &list, "push", &[wait.resolve])?;
        return then(ctx, &wait.promise, &[stream], step);
    }
    let source = ctx.member_get(&stream, "_source")?;
    let ctrl = ctx.member_get(&stream, "_controller")?;
    let result = optional(ctx, &source, "pull", &[ctrl]);
    let p = promise(ctx, result)?;
    then(ctx, &p, &[stream], |ctx, stream, _| read(ctx, stream, true))
}
fn pump(ctx: &mut Ctx, reader: Value, args: &[Value]) -> Js {
    let p = invoke(ctx, &reader, "read", &[])?;
    then(
        ctx,
        &p,
        &[reader, arg(args, 0).clone()],
        |ctx, reader, args| {
            let writer = arg(args, 0);
            let result = arg(args, 1);
            if flag(ctx, result, "done")? {
                return invoke(ctx, writer, "close", &[]);
            }
            let v = ctx.member_get(result, "value")?;
            let result = invoke(ctx, writer, "write", &[v]);
            let p = promise(ctx, result)?;
            then(ctx, &p, &[reader, writer.clone()], pump)
        },
    )
}
fn reader(ctx: &mut Ctx, reader: Value, op: &'static str, args: &[Value]) -> Js {
    let stream = ctx.member_get(&reader, "_stream")?;
    match op {
        "releaseLock" => {
            hidden(ctx, &stream, "_reader", Null)?;
            hidden(ctx, &reader, "_stream", Null)?;
            Ok(Undefined)
        }
        "cancel" => invoke(ctx, &stream, "cancel", args),
        _ => {
            hidden(ctx, &stream, "_disturbed", Bool(true))?;
            let p = ctx.member_get(&stream, "_started")?;
            then(ctx, &p, &[stream], step)
        }
    }
}
fn operation(ctx: &mut Ctx, stream: Value, op: &'static str, args: &[Value]) -> Js {
    let v = arg(args, 0);
    match op {
        "getReader" => {
            if flag(ctx, &stream, "_reader")? {
                return Err(ctx.make_error("TypeError", "ReadableStream is locked"));
            }
            let closed = promise(ctx, Ok(Undefined))?;
            let obj = object(ctx, &[("closed", closed)])?;
            hidden(ctx, &obj, "_stream", stream.clone())?;
            methods(
                ctx,
                &obj,
                &[("read", 0), ("releaseLock", 0), ("cancel", 1)],
                reader,
            )?;
            hidden(ctx, &stream, "_reader", obj.clone())?;
            Ok(obj)
        }
        "pipeTo" => {
            let reader = invoke(ctx, &stream, "getReader", &[])?;
            let writer = invoke(ctx, v, "getWriter", &[])?;
            pump(ctx, reader, &[writer])
        }
        "pipeThrough" => {
            let writable = ctx.member_get(v, "writable")?;
            invoke(ctx, &stream, "pipeTo", &[writable])?;
            ctx.member_get(v, "readable")
        }
        _ => {
            hidden(ctx, &stream, "_disturbed", Bool(true))?;
            hidden(ctx, &stream, "_closed", Bool(true))?;
            let q = ctx.member_get(&stream, "_queue")?;
            ctx.member_set(&q, "length", Num(0.))?;
            wake(ctx, &stream)?;
            let source = ctx.member_get(&stream, "_source")?;
            let p = promise(ctx, Ok(Undefined))?;
            then(ctx, &p, &[source, v.clone()], |ctx, source, a| {
                optional(ctx, &source, "cancel", &a[..1])
            })
        }
    }
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let r = prototype(ctx, "ReadableStream")?;
    methods(
        ctx,
        &r,
        &[
            ("getReader", 0),
            ("pipeTo", 1),
            ("pipeThrough", 1),
            ("cancel", 1),
        ],
        operation,
    )?;
    let get = ctx.new_native_fn(
        "get locked",
        0,
        Rc::new(|ctx, obj, _| Ok(Bool(flag(ctx, &obj, "_reader")?))),
    );
    ctx.define_accessor_value(&r, "locked", Some(get), None, true);
    Ok(())
}
