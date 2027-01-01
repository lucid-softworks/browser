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
        let kind = ctx.coerce_string(a)?;
        #[cfg(feature = "experimental-webgl")]
        if &*kind == "webgl2" {
            return webgl2::create(ctx, &obj, arg(args, 1));
        }
        if matches!(&*kind, "webgl" | "experimental-webgl") {
            return webgl::create(ctx, &obj, arg(args, 1), true);
        }
        if &*kind != "2d" || flag(ctx, &obj, "__webgl")? {
            return Ok(Null);
        }
        if c.boolean_value(ctx) {
            return Ok(c);
        }
        return make(ctx, &obj, true, arg(args, 1));
    }
    let w = int(number(ctx, &obj, "width")?);
    let h = int(number(ctx, &obj, "height")?);
    let gl = ctx.member_get(&obj, "__webgl")?;
    let rgba = canvas_pixels(ctx, &obj, w, h)?;
    if op == "transferToImageBitmap" {
        if !gl.boolean_value(ctx) && !c.boolean_value(ctx) || rgba.is_empty() {
            return Err(exception(
                ctx,
                "InvalidStateError",
                "Offscreen canvas has no image",
            ));
        }
        let bmp = bitmap::transfer(ctx, rgba, [w as usize, h as usize])?;
        clear(ctx, &c)?;
        webgl::discard(ctx, &gl);
        #[cfg(feature = "experimental-webgl")]
        webgl2::reset(ctx, &gl, None);
        return Ok(bmp);
    }
    let blob = encode_blob(ctx, &rgba, w, h);
    promise(ctx, blob)
}
fn init(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    if args.len() < 2 {
        return Err(ctx.make_error("TypeError", "OffscreenCanvas requires width and height"));
    }
    events::handlers::target(ctx, obj)?;
    webgl::lifetime::mark(ctx, obj, "OffscreenCanvas");
    for (i, k) in ["width", "height"].into_iter().enumerate() {
        let n = Rc::new(Cell::new(int(ctx.coerce_number(&args[i])?) as u32));
        let read = n.clone();
        let get = ctx.new_native_fn(k, 0, Rc::new(move |_, _, _| Ok(Num(read.get() as f64))));
        let set = ctx.new_native_fn(
            k,
            1,
            Rc::new(move |ctx, obj, args| {
                let value = int(ctx.coerce_number(arg(args, 0))?) as u32;
                let resized = n.replace(value) != value;
                let c = ctx.member_get(&obj, "__ctx2d")?;
                clear(ctx, &c)?;
                reset_bitmap(ctx, &obj, resized)?;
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
