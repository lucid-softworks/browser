//! Copy RGBA rows directly between the renderer and Lumen typed arrays.
use super::*;
pub(super) const METHODS: &[(&str, usize)] = &[
    ("createImageData", 2),
    ("getImageData", 4),
    ("putImageData", 7),
];
fn buffer(ctx: &mut Ctx, w: usize, h: usize) -> Js<Vec<u8>> {
    // Same maximum pixel count as the software canvas renderer.
    let len = w
        .checked_mul(h)
        .filter(|n| *n <= 8192 * 8192)
        .ok_or_else(|| ctx.make_error("RangeError", "Image data is too large"))?;
    Ok(vec![0; len * 4])
}
fn typed(ctx: &mut Ctx, bytes: &[u8]) -> Js {
    let ctor = global(ctx, "Uint8ClampedArray")?;
    let data = ctx.construct_value(ctor, &[Num(bytes.len() as f64)])?;
    ctx.typed_array_set_bytes(&data, bytes);
    Ok(data)
}
fn crop(out: &mut [u8], [w, h]: [usize; 2], src: &[u8], [cw, ch]: [usize; 2], [x, y]: [i32; 2]) {
    let (dx, sx) = ((-i64::from(x)).max(0) as usize, x.max(0) as usize);
    let (dy, sy) = ((-i64::from(y)).max(0) as usize, y.max(0) as usize);
    let cols = w.saturating_sub(dx).min(cw.saturating_sub(sx));
    if cols == 0 {
        return;
    }
    for row in 0..h.saturating_sub(dy).min(ch.saturating_sub(sy)) {
        let from = ((sy + row) * cw + sx) * 4;
        let to = ((dy + row) * w + dx) * 4;
        if let Some(line) = src.get(from..from + cols * 4) {
            out[to..to + cols * 4].copy_from_slice(line);
        }
    }
}
fn raster(ctx: &mut Ctx, obj: &Value) -> Js<Option<paint::canvas::RasterImage>> {
    if !obj.boolean_value(ctx) {
        return Ok(None);
    }
    let el = ctx.member_get(obj, "canvas")?;
    let w = ctx.member_get(&el, "width")?;
    let h = ctx.member_get(&el, "height")?;
    let commands = ctx.member_get(obj, "__list")?;
    let record = object(
        ctx,
        &[
            ("id", Num(0.)),
            ("width", w),
            ("height", h),
            ("commands", commands),
        ],
    )?;
    let entries = ctx.make_array(vec![record]);
    let json = global(ctx, "JSON")?;
    let text = invoke(ctx, &json, "stringify", &[entries])?;
    let json = primitives::decode_lumen_string(&ctx.coerce_string(&text)?);
    let lists = paint::canvas::parse_canvas_lists(&json);
    Ok(lists
        .first()
        .map(|cv| paint::canvas::rasterize_canvas(cv, None, &HashMap::new())))
}
pub(super) fn bitmap(ctx: &mut Ctx, obj: &Value, w: i32, h: i32) -> Js {
    let size = [w.max(1) as usize, h.max(1) as usize];
    let mut out = buffer(ctx, size[0], size[1])?;
    if let Some(img) = raster(ctx, obj)? {
        crop(
            &mut out,
            size,
            &img.rgba,
            [img.w as usize, img.h as usize],
            [0, 0],
        );
    }
    typed(ctx, &out)
}
fn image(ctx: &mut Ctx, obj: &Value, w: i32, h: i32, data: Value) -> Js {
    for (k, v) in [
        ("width", Num(w.max(1) as f64)),
        ("height", Num(h.max(1) as f64)),
        ("data", data),
        ("colorSpace", Value::str("srgb")),
    ] {
        ctx.member_set(obj, k, v)?;
    }
    Ok(obj.clone())
}
pub(super) fn init(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let a = arg(args, 0);
    if a.as_obj().is_some() {
        if let Some(len) = ctx.member_get(a, "length")?.as_num_opt() {
            let w = int(ctx.coerce_number(arg(args, 1))?);
            let h = if !matches!(arg(args, 2), Null | Undefined) {
                int(ctx.coerce_number(&args[2])?)
            } else if w > 0 {
                int(len / 4. / w as f64)
            } else {
                0
            };
            return image(ctx, obj, w, h, a.clone());
        }
    }
    let [w, h] = values(ctx, args)?.map(int);
    let bytes = buffer(ctx, w.max(0) as usize, h.max(0) as usize)?;
    let data = typed(ctx, &bytes)?;
    image(ctx, obj, w, h, data)
}
fn put(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let image = arg(args, 0);
    if !image.boolean_value(ctx) {
        return Ok(Undefined);
    }
    let data = ctx.member_get(image, "data")?;
    if !data.boolean_value(ctx) {
        return Ok(Undefined);
    }
    let w = int(number(ctx, image, "width")?);
    let h = int(number(ctx, image, "height")?);
    if w <= 0 || h <= 0 {
        return Ok(Undefined);
    }
    let bytes = if let Some(raw) = ctx.typed_array_bytes(&data) {
        raw
    } else {
        let mut bytes = vec![];
        for v in items(ctx, &data)? {
            bytes.push(int(ctx.coerce_number(&v)?) as u8);
        }
        bytes
    };
    let cmd = object(
        ctx,
        &[
            ("op", Value::str("putImageData")),
            ("iw", Num(w.into())),
            ("ih", Num(h.into())),
            ("b64", Value::str(primitives::base64_encode(&bytes))),
        ],
    )?;
    let dirty = !matches!(arg(args, 5), Null | Undefined);
    for (i, k) in ["dx", "dy", "dirtyX", "dirtyY", "dirtyW", "dirtyH"]
        .iter()
        .enumerate()
    {
        if i >= 2 && !dirty {
            break;
        }
        let n = int(ctx.coerce_number(arg(args, i + 1))?);
        ctx.member_set(&cmd, k, Num(n.into()))?;
    }
    let list = ctx.member_get(obj, "__list")?;
    invoke(ctx, &list, "push", &[cmd])?;
    Ok(Undefined)
}
pub(super) fn run(ctx: &mut Ctx, obj: &Value, d: &Shared, op: &str, args: &[Value]) -> Js {
    if op == "putImageData" {
        return put(ctx, obj, args);
    }
    let off = d.borrow().offscreen;
    let a = arg(args, 0);
    let [x, y, w, h] = if op == "getImageData" {
        values(ctx, args)?.map(int)
    } else if a.as_obj().is_some() && !matches!(ctx.member_get(a, "width")?, Null | Undefined) {
        [
            0,
            0,
            int(number(ctx, a, "width")?),
            int(number(ctx, a, "height")?),
        ]
    } else {
        let [w, h] = values(ctx, args)?.map(int);
        [0, 0, w, h]
    };
    let size = [w, h].map(|n| {
        if off && op == "getImageData" {
            n.saturating_abs().max(1)
        } else {
            n.max(1)
        }
    });
    let [w, h] = size;
    let size = size.map(|n| n as usize);
    let mut out = buffer(ctx, size[0], size[1])?;
    if op == "getImageData" {
        if off {
            if let Some(img) = raster(ctx, obj)? {
                crop(
                    &mut out,
                    size,
                    &img.rgba,
                    [img.w as usize, img.h as usize],
                    [x, y],
                );
            }
        } else if let Some(id) = ctx
            .member_get(obj, "__nodeId")?
            .as_num_opt()
            .filter(|n| *n >= 0.)
        {
            let state = host_state(ctx);
            let map = state.canvas_pixels.borrow();
            if let Some((cw, ch, px)) = map.get(&(id as usize)) {
                crop(&mut out, size, px, [*cw as usize, *ch as usize], [x, y]);
            }
        }
    }
    let data = typed(ctx, &out)?;
    let result = Value::Obj(ctx.new_object());
    image(ctx, &result, w, h, data)
}
