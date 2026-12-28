//! Streams share a promise-based start step and use bound native callbacks
//! so queued jobs retain their stream and chunks through traced references.
use super::*;
use collections::root;
mod readable;
mod writable;
fn then(
    ctx: &mut Ctx,
    p: &Value,
    bindings: &[Value],
    op: fn(&mut Ctx, Value, &[Value]) -> Js,
) -> Js {
    let f = ctx.new_native_fn("", 0, Rc::new(op));
    let callback = bind(ctx, f, bindings)?;
    invoke(ctx, p, "then", &[callback])
}
fn optional(ctx: &mut Ctx, obj: &Value, method: &str, args: &[Value]) -> Js {
    let f = ctx.member_get(obj, method)?;
    if f.boolean_value(ctx) {
        ctx.invoke(f, obj.clone(), args)
    } else {
        Ok(Undefined)
    }
}
fn start(ctx: &mut Ctx, obj: &Value, source: Value, controller: Value) -> Js {
    hidden(ctx, obj, "_source", source.clone())?;
    hidden(ctx, obj, "_controller", controller.clone())?;
    let p = promise(ctx, Ok(Undefined))?;
    let ready = then(ctx, &p, &[source, controller], |ctx, source, args| {
        optional(ctx, &source, "start", &args[..1])
    })?;
    hidden(ctx, obj, "_started", ready)?;
    Ok(Undefined)
}
fn strategy(ctx: &mut Ctx, el: &Value, args: &[Value]) -> Js {
    let init = arg(args, 0);
    if init.as_obj().is_none() {
        return Err(ctx.make_error("TypeError", "Expected a strategy dictionary"));
    }
    let mark = ctx.member_get(init, "highWaterMark")?;
    if matches!(mark, Undefined) {
        return Err(ctx.make_error("TypeError", "highWaterMark is required"));
    }
    let mark = Num(ctx.coerce_number(&mark)?);
    invoke(ctx, &root(ctx, "stream.marks"), "set", &[el.clone(), mark])?;
    Ok(Undefined)
}
fn transform(ctx: &mut Ctx, sink: Value, op: &'static str, args: &[Value]) -> Js {
    let rc = ctx.member_get(&sink, "controller")?;
    let t = ctx.member_get(&sink, "transformer")?;
    let chunk = arg(args, 0);
    if flag(ctx, &sink, "decode")? {
        match op {
            "write" => {
                let opts = object(ctx, &[("stream", Bool(true))])?;
                let decoded = invoke(ctx, &t, "decode", &[chunk.clone(), opts])?;
                return invoke(ctx, &rc, "enqueue", &[decoded]);
            }
            "close" => {
                let tail = invoke(ctx, &t, "decode", &[])?;
                if tail.boolean_value(ctx) {
                    invoke(ctx, &rc, "enqueue", &[tail])?;
                }
                return invoke(ctx, &rc, "close", &[]);
            }
            _ => {}
        }
    }
    match op {
        "write" if flag(ctx, &t, "transform")? => {
            invoke(ctx, &t, "transform", &[chunk.clone(), rc])
        }
        "write" => invoke(ctx, &rc, "enqueue", std::slice::from_ref(chunk)),
        "close" => {
            let flush = optional(ctx, &t, "flush", std::slice::from_ref(&rc))?;
            let p = promise(ctx, Ok(flush))?;
            then(ctx, &p, &[rc], |ctx, rc, _| invoke(ctx, &rc, "close", &[]))
        }
        _ => invoke(ctx, &rc, "error", std::slice::from_ref(chunk)),
    }
}
fn pair(ctx: &mut Ctx, obj: &Value, args: &[Value], decode: bool) -> Js {
    let transformer = if decode {
        let decoder = global(ctx, "TextDecoder")?;
        let t = ctx.construct_value(decoder, args)?;
        let encoding = ctx.member_get(&t, "encoding")?;
        hidden(ctx, obj, "encoding", encoding)?;
        t
    } else {
        dictionary(ctx, arg(args, 0))?
    };
    let ctor = global(ctx, "ReadableStream")?;
    let r = ctx.construct_value(ctor, &[])?;
    let controller = ctx.member_get(&r, "_controller")?;
    let sink = object(
        ctx,
        &[
            ("transformer", transformer),
            ("controller", controller),
            ("decode", Bool(decode)),
        ],
    )?;
    methods(
        ctx,
        &sink,
        &[("write", 1), ("close", 0), ("abort", 1)],
        transform,
    )?;
    let ctor = global(ctx, "WritableStream")?;
    let w = ctx.construct_value(ctor, &[sink])?;
    ctx.member_set(obj, "readable", r)?;
    ctx.member_set(obj, "writable", w)?;
    Ok(Undefined)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let weak = global(ctx, "WeakMap")?;
    let marks = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(&g, "stream.marks", marks);
    let size = ctx.new_native_fn(
        "size",
        1,
        Rc::new(|ctx, _, args| ctx.member_get(arg(args, 0), "byteLength")),
    );
    ctx.set_realm_value_for_host(&g, "stream.size", size);
    let api = wrappers::Interfaces::new(ctx)?;
    for (name, ctor) in [
        (
            "ByteLengthQueuingStrategy",
            constructor(ctx, "ByteLengthQueuingStrategy", 1, strategy)?,
        ),
        (
            "ReadableStream",
            constructor(ctx, "ReadableStream", 1, readable::init)?,
        ),
        (
            "WritableStream",
            constructor(ctx, "WritableStream", 1, writable::init)?,
        ),
        (
            "WritableStreamDefaultWriter",
            constructor(ctx, "WritableStreamDefaultWriter", 1, writable::writer)?,
        ),
        (
            "TransformStream",
            constructor(ctx, "TransformStream", 1, |ctx, obj, a| {
                pair(ctx, obj, a, false)
            })?,
        ),
        (
            "TextDecoderStream",
            constructor(ctx, "TextDecoderStream", 2, |ctx, obj, a| {
                pair(ctx, obj, a, true)
            })?,
        ),
    ] {
        hidden(ctx, &g, name, ctor)?;
        api.install(ctx, name, None, false)?;
    }
    let proto = prototype(ctx, "ByteLengthQueuingStrategy")?;
    for k in ["highWaterMark", "size"] {
        let get = ctx.new_native_fn(
            &format!("get {k}"),
            0,
            Rc::new(move |ctx, obj, _| {
                let value = invoke(ctx, &root(ctx, "stream.marks"), "get", &[obj])?;
                if matches!(value, Undefined) {
                    return Err(ctx.make_error("TypeError", "Illegal invocation"));
                }
                Ok(if k == "size" {
                    root(ctx, "stream.size")
                } else {
                    value
                })
            }),
        );
        ctx.define_accessor_value(&proto, k, Some(get), None, true);
    }
    readable::install(ctx)?;
    writable::install(ctx)
}
