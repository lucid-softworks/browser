use super::*;
fn clear(ctx: &mut Ctx, c: &Value) -> Js<()> {
    if c.boolean_value(ctx) {
        let list = ctx.member_get(c, "__list")?;
        ctx.member_set(&list, "length", Num(0.))?;
    }
    Ok(())
}
fn method(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let c = ctx.member_get(&obj, "__ctx2d")?;
    let a = arg(args, 0);
    if op == "getContext" {
        if &*ctx.coerce_string(a)? != "2d" {
            return Ok(Null);
        }
        if c.boolean_value(ctx) {
            return Ok(c);
        }
        return make(ctx, &obj, true, arg(args, 1));
    }
    let w = int(number(ctx, &obj, "width")?);
    let h = int(number(ctx, &obj, "height")?);
    let rgba = pixels::bitmap(ctx, &c, w, h)?;
    if op == "transferToImageBitmap" {
        let ctor = global(ctx, "ImageBitmap")?;
        let p = ctx.member_get(&ctor, "prototype")?;
        let bmp = ctx.new_object_with_proto(&p);
        for (k, n) in [("width", w), ("height", h)] {
            let desc = object(
                ctx,
                &[
                    ("value", Num(n.into())),
                    ("enumerable", Bool(true)),
                    ("configurable", Bool(true)),
                ],
            )?;
            collections::reflect(ctx, "defineProperty", &[bmp.clone(), Value::str(k), desc])?;
        }
        ctx.member_set(&bmp, "__rgba", rgba)?;
        hidden(ctx, &bmp, "close", collections::root(ctx, "window.noop"))?;
        clear(ctx, &c)?;
        return Ok(bmp);
    }
    let mime = if a.boolean_value(ctx) && flag(ctx, a, "type")? {
        Value::str(field(ctx, a, "type")?)
    } else {
        Value::str("image/png")
    };
    let options = object(ctx, &[("type", mime)])?;
    let parts = ctx.make_array(vec![rgba]);
    let ctor = global(ctx, "Blob")?;
    let blob = ctx.construct_value(ctor, &[parts, options]);
    promise(ctx, blob)
}
fn init(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    if args.len() < 2 {
        return Err(ctx.make_error("TypeError", "OffscreenCanvas requires width and height"));
    }
    events::handlers::target(ctx, obj)?;
    for (i, k) in ["width", "height"].into_iter().enumerate() {
        let n = Rc::new(Cell::new(int(ctx.coerce_number(&args[i])?) as u32));
        let read = n.clone();
        let get = ctx.new_native_fn(k, 0, Rc::new(move |_, _, _| Ok(Num(read.get() as f64))));
        let set = ctx.new_native_fn(
            k,
            1,
            Rc::new(move |ctx, obj, args| {
                n.set(int(ctx.coerce_number(arg(args, 0))?) as u32);
                let c = ctx.member_get(&obj, "__ctx2d")?;
                clear(ctx, &c)?;
                Ok(Undefined)
            }),
        );
        ctx.define_accessor_value(obj, k, Some(get), Some(set), true);
    }
    ctx.member_set(obj, "oncontextlost", Null)?;
    ctx.member_set(obj, "oncontextrestored", Null)?;
    for (op, n) in [
        ("getContext", 1),
        ("transferToImageBitmap", 0),
        ("convertToBlob", 1),
    ] {
        let f = ctx.new_native_fn(
            op,
            n,
            Rc::new(move |ctx, obj, args| method(ctx, obj, op, args)),
        );
        hidden(ctx, obj, op, f)?;
    }
    Ok(Undefined)
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let interfaces = wrappers::Interfaces::new(ctx)?;
    for k in ["OffscreenCanvasRenderingContext2D", "ImageBitmap"] {
        interfaces.install(ctx, k, None, false)?;
    }
    let image = constructor(ctx, "ImageData", 3, pixels::init)?;
    ctx.member_set(&g, "ImageData", image)?;
    let oc = constructor(ctx, "OffscreenCanvas", 2, init)?;
    ctx.member_set(&g, "OffscreenCanvas", oc)?;
    interfaces.install(ctx, "OffscreenCanvas", Some("EventTarget"), false)
}
