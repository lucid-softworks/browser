use super::*;
pub(super) fn init(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let sink = dictionary(ctx, arg(args, 0))?;
    let controller = Value::Obj(ctx.new_object());
    noop(ctx, &controller, "error")?;
    hidden(ctx, obj, "_writer", Null)?;
    start(ctx, obj, sink, controller)
}
pub(super) fn writer(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let stream = arg(args, 0);
    if stream.as_obj().is_none() || flag(ctx, stream, "_writer")? {
        return Err(ctx.make_error("TypeError", "Expected an unlocked writable stream"));
    }
    hidden(ctx, obj, "_stream", stream.clone())?;
    hidden(ctx, stream, "_writer", obj.clone())?;
    let closed = deferred(ctx)?;
    hidden(ctx, obj, "_closed", closed.promise)?;
    hidden(ctx, obj, "_resolve", closed.resolve)?;
    hidden(ctx, obj, "_reject", closed.reject)?;
    Ok(Undefined)
}
fn stream(ctx: &mut Ctx, obj: Value, op: &'static str, args: &[Value]) -> Js {
    if op == "abort" {
        let sink = ctx.member_get(&obj, "_source")?;
        let result = optional(ctx, &sink, "abort", args);
        return promise(ctx, result);
    }
    let ctor = global(ctx, "WritableStreamDefaultWriter")?;
    let writer = ctx.construct_value(ctor, &[obj])?;
    if op == "close" {
        invoke(ctx, &writer, "close", &[])
    } else {
        Ok(writer)
    }
}
fn operation(ctx: &mut Ctx, obj: Value, op: &'static str, args: &[Value]) -> Js {
    let stream = ctx.member_get(&obj, "_stream")?;
    if op == "releaseLock" {
        hidden(ctx, &stream, "_writer", Null)?;
        hidden(ctx, &obj, "_stream", Null)?;
        return Ok(Undefined);
    }
    if op == "abort" {
        return invoke(ctx, &stream, "abort", args);
    }
    let p = ctx.member_get(&stream, "_started")?;
    let sink = ctx.member_get(&stream, "_source")?;
    let p = if op == "write" {
        let ctrl = ctx.member_get(&stream, "_controller")?;
        then(
            ctx,
            &p,
            &[sink, arg(args, 0).clone(), ctrl],
            |ctx, sink, a| optional(ctx, &sink, "write", &a[..2]),
        )?
    } else {
        then(ctx, &p, &[sink], |ctx, sink, _| {
            optional(ctx, &sink, "close", &[])
        })?
    };
    hidden(ctx, &stream, "_started", p.clone())?;
    if op == "close" {
        let ok = ctx.member_get(&obj, "_resolve")?;
        let err = ctx.member_get(&obj, "_reject")?;
        invoke(ctx, &p, "then", &[ok, err])?;
    }
    Ok(p)
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let w = prototype(ctx, "WritableStream")?;
    methods(
        ctx,
        &w,
        &[("getWriter", 0), ("close", 0), ("abort", 1)],
        stream,
    )?;
    let get = ctx.new_native_fn(
        "get locked",
        0,
        Rc::new(|ctx, obj, _| Ok(Bool(flag(ctx, &obj, "_writer")?))),
    );
    ctx.define_accessor_value(&w, "locked", Some(get), None, true);
    let w = prototype(ctx, "WritableStreamDefaultWriter")?;
    methods(
        ctx,
        &w,
        &[("write", 1), ("close", 0), ("abort", 1), ("releaseLock", 0)],
        operation,
    )?;
    for name in ["ready", "closed", "desiredSize"] {
        let get = ctx.new_native_fn(
            &format!("get {name}"),
            0,
            Rc::new(move |ctx, obj, _| match name {
                "closed" => ctx.member_get(&obj, "_closed"),
                "ready" => promise(ctx, Ok(Undefined)),
                _ => Ok(Num(1.)),
            }),
        );
        ctx.define_accessor_value(&w, name, Some(get), None, true);
    }
    Ok(())
}
