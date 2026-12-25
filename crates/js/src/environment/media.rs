//! Constructed images retain decode callbacks until the matching request finishes.
use super::*;
fn error(ctx: &mut Ctx) -> Value {
    exception(ctx, "EncodingError", "Image decoding failed")
}
fn size(ctx: &mut Ctx, img: &Value) -> Js {
    let id = ctx.member_get(img, "__node")?;
    call(ctx, "__naturalSize", &[id])
}
fn complete(ctx: &mut Ctx, img: Value, _: &[Value]) -> Js {
    let src = invoke(ctx, &img, "getAttribute", &[Value::str("src")])?;
    if !src.boolean_value(ctx) {
        return Ok(Bool(true));
    }
    let size = size(ctx, &img)?;
    Ok(Bool(
        number(ctx, &img, "__finished")? == number(ctx, &size, "request")?,
    ))
}
fn decode(ctx: &mut Ctx, img: Value, _: &[Value]) -> Js {
    let info = size(ctx, &img)?;
    if flag(ctx, &img, "complete")? {
        let result = if flag(ctx, &info, "w")? {
            Ok(Undefined)
        } else {
            Err(error(ctx))
        };
        return promise(ctx, result);
    }
    let waiting = ctx.member_get(&img, "__decodes")?;
    let job = deferred(ctx)?;
    let request = ctx.member_get(&info, "request")?;
    let record = object(
        ctx,
        &[
            ("request", request),
            ("resolve", job.resolve),
            ("reject", job.reject),
        ],
    )?;
    invoke(ctx, &waiting, "push", &[record])?;
    Ok(job.promise)
}
fn image(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    if !ctx.is_constructing() {
        return Err(ctx.make_error("TypeError", "Image requires new"));
    }
    let img = creation::create(ctx, &[Value::str("img")], false)?;
    for (key, v) in ["width", "height"].into_iter().zip(args) {
        if !matches!(v, Undefined) {
            ctx.member_set(&img, key, v.clone())?;
        }
    }
    Ok(img)
}

pub(crate) fn init_image(ctx: &mut Ctx, img: &Value) -> Js<()> {
    let id = ctx.member_get(img, "__node")?;
    call(ctx, "__registerImage", &[id])?;
    hidden(ctx, img, "__finished", Num(0.))?;
    let waiting = ctx.make_array(vec![]);
    hidden(ctx, img, "__decodes", waiting)?;
    let get = ctx.new_native_fn("get complete", 0, Rc::new(complete));
    ctx.define_accessor_value(img, "complete", Some(get), None, true);
    let f = ctx.new_native_fn("decode", 0, Rc::new(decode));
    hidden(ctx, img, "decode", f)
}
fn finish(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let img = call(ctx, "__nodeById", args)?;
    if img.as_obj().is_none() {
        return Ok(Undefined);
    }
    let waiting = ctx.member_get(&img, "__decodes")?;
    if waiting.as_obj().is_none() {
        return Ok(Undefined);
    }
    let info = size(ctx, &img)?;
    let request = ctx.member_get(&info, "request")?;
    let ok = flag(ctx, &info, "w")?;
    hidden(ctx, &img, "__finished", request.clone())?;
    let empty = ctx.make_array(vec![]);
    hidden(ctx, &img, "__decodes", empty)?;
    for job in items(ctx, &waiting)? {
        let id = ctx.member_get(&job, "request")?;
        if ok && ctx.values_strict_equal(&id, &request) {
            invoke(ctx, &job, "resolve", &[])?;
        } else {
            let err = error(ctx);
            invoke(ctx, &job, "reject", &[err])?;
        }
    }
    if invoke(ctx, &img, "hasAttribute", &[Value::str("src")])?.boolean_value(ctx) {
        let ev = event(ctx, "Event", if ok { "load" } else { "error" }, &[])?;
        invoke(ctx, &img, "dispatchEvent", &[ev])?;
    }
    Ok(Undefined)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let ctor = ctx.new_native_fn("Image", 2, Rc::new(image));
    let html = global(ctx, "HTMLImageElement")?;
    let proto = ctx.member_get(&html, "prototype")?;
    ctx.set_constructor_prototype(&ctor, &proto);
    hidden(ctx, &g, "Image", ctor)?;
    let f = ctx.new_native_fn("__finishImage", 1, Rc::new(finish));
    hidden(ctx, &g, "__finishImage", f)?;
    let audio = constructor(ctx, "Audio", 1, |ctx, obj, args| {
        let src = arg(args, 0);
        let src = if src.boolean_value(ctx) {
            src.clone()
        } else {
            Value::str("")
        };
        for (k, v) in [
            ("src", src),
            ("currentTime", Num(0.)),
            ("volume", Num(1.)),
            ("paused", Bool(true)),
        ] {
            ctx.member_set(obj, k, v)?;
        }
        noop(ctx, obj, "pause load addEventListener removeEventListener")?;
        methods(
            ctx,
            obj,
            &[("play", 0), ("canPlayType", 0)],
            |ctx, _, op, _| {
                if op == "play" {
                    promise(ctx, Ok(Undefined))
                } else {
                    Ok(Value::str(""))
                }
            },
        )?;
        Ok(Undefined)
    })?;
    hidden(ctx, &g, "Audio", audio)
}
