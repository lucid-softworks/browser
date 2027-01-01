//! Copy RGBA rows directly between the renderer and Lumen typed arrays.
use super::*;
use paint::canvas::RasterImage;

#[derive(Default)]
pub(crate) struct Readbacks {
    // The list may grow between submission and delivery of the frame.
    pub(super) submitted: HashMap<usize, usize>,
    rendered: HashMap<usize, (usize, RasterImage)>,
    restricted: Vec<lumen::embed::WeakObject>,
}

impl Readbacks {
    pub(crate) fn commit(&mut self, pixels: Vec<(usize, u32, u32, Vec<u8>)>) {
        self.rendered.clear();
        for (id, w, h, rgba) in pixels {
            if let Some(count) = self.submitted.remove(&id) {
                self.rendered
                    .insert(id, (count, RasterImage { w, h, rgba }));
            }
        }
    }
}

// Origin cleanliness belongs to the bitmap, not to the mutable display list.
// A clearRect must not restore it. Replacing the canvas bitmap does.
pub(super) fn restricted(ctx: &mut Ctx, obj: &Value) -> bool {
    host_state(ctx)
        .canvas_pixels
        .borrow()
        .restricted
        .iter()
        .any(|weak| {
            weak.upgrade()
                .is_some_and(|v| ctx.values_strict_equal(&v, obj))
        })
}
pub(super) fn reset_access(ctx: &mut Ctx, obj: &Value) {
    host_state(ctx)
        .canvas_pixels
        .borrow_mut()
        .restricted
        .retain(|w| {
            w.upgrade()
                .is_some_and(|v| !ctx.values_strict_equal(&v, obj))
        });
}
pub(super) fn inherit_access(ctx: &mut Ctx, dest: &Value, src: &Value) -> Js<()> {
    let node = ctx.member_get(src, "__node")?;
    let context = ctx.member_get(src, "__ctx2d")?;
    let source_restricted = wrappers::node_id(ctx, &node).is_some_and(|id| {
        matches!(
            host_state(ctx).image_readbacks.borrow().get(&id.0),
            Some(crate::ImageReadback::Restricted)
        )
    });
    if source_restricted || restricted(ctx, &context) {
        reset_access(ctx, dest);
        if let Some(weak) = lumen::embed::WeakObject::new(dest) {
            host_state(ctx)
                .canvas_pixels
                .borrow_mut()
                .restricted
                .push(weak);
        }
    }
    Ok(())
}

// A full clear starts a new list. A pending frame from the old list must
// not resurrect pixels, even if the new list grows to the same length.
pub(super) fn discard(ctx: &mut Ctx, obj: &Value) -> Js<()> {
    if let Some(id) = ctx
        .member_get(obj, "__nodeId")?
        .as_num_opt()
        .filter(|n| *n >= 0.)
    {
        let state = host_state(ctx);
        let mut cache = state.canvas_pixels.borrow_mut();
        cache.submitted.remove(&(id as usize));
        cache.rendered.remove(&(id as usize));
    }
    Ok(())
}

pub(super) const METHODS: &[(&str, usize)] = &[
    ("createImageData", 2),
    ("getImageData", 4),
    ("putImageData", 7),
];
pub(super) fn buffer(ctx: &mut Ctx, w: usize, h: usize) -> Js<Vec<u8>> {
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
pub(super) fn crop(
    out: &mut [u8],
    [w, h]: [usize; 2],
    src: &[u8],
    [cw, ch]: [usize; 2],
    [x, y]: [i32; 2],
) {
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
fn read_into(
    ctx: &mut Ctx,
    obj: &Value,
    node: Option<usize>,
    out: &mut [u8],
    size: [usize; 2],
    origin: [i32; 2],
) -> Js<()> {
    if !obj.boolean_value(ctx) {
        return Ok(());
    }
    if restricted(ctx, obj) {
        return Err(exception(
            ctx,
            "SecurityError",
            "Canvas is not origin-clean",
        ));
    }
    let el = ctx.member_get(obj, "canvas")?;
    let [w, h] = dimensions(ctx, &el)?;
    let commands = ctx.member_get(obj, "__list")?;
    let count = number(ctx, &commands, "length")? as usize;
    if count == 0 {
        return Ok(());
    }
    // A read of an unchanged frame only needs to copy the requested rows.
    if let Some(id) = node {
        let state = host_state(ctx);
        let cache = state.canvas_pixels.borrow();
        if let Some((_, img)) = cache
            .rendered
            .get(&id)
            .filter(|(n, img)| *n == count && img.w == w as u32 && img.h == h as u32)
        {
            crop(
                out,
                size,
                &img.rgba,
                [img.w as usize, img.h as usize],
                origin,
            );
            return Ok(());
        }
    }
    let record = object(
        ctx,
        &[
            ("id", Num(0.)),
            ("width", Num(w.into())),
            ("height", Num(h.into())),
            ("commands", commands),
        ],
    )?;
    let entries = ctx.make_array(vec![record]);
    let json = global(ctx, "JSON")?;
    let text = invoke(ctx, &json, "stringify", &[entries])?;
    let json = primitives::decode_lumen_string(&ctx.coerce_string(&text)?);
    let lists = paint::canvas::parse_canvas_lists(&json);
    let state = host_state(ctx);
    let cache = state.canvas_pixels.borrow();
    let prefix = node.and_then(|id| cache.rendered.get(&id));
    if let Some(cv) = lists.first() {
        let images = state.image_readbacks.borrow();
        let sources = images
            .iter()
            .filter_map(|(&id, image)| match image {
                crate::ImageReadback::Clean(frame) => Some((id, frame.rgba())),
                crate::ImageReadback::Restricted => None,
            })
            .collect();
        let font = crate::host_context::canvas_font();
        let img = paint::canvas::rasterize_canvas_from(
            cv,
            font.as_deref().map(|f| f as &dyn paint::GlyphRasterizer),
            &sources,
            prefix,
        );
        crop(
            out,
            size,
            &img.rgba,
            [img.w as usize, img.h as usize],
            origin,
        );
    }
    Ok(())
}
// A canvas used by drawImage can be detached or change before the next
// paint. Resolve its current bitmap while recording the command. Restricted
// canvases keep the existing node-backed path and never expose bytes to JS.
pub(super) fn snapshot(ctx: &mut Ctx, source: &Value) -> Js<Option<Vec<u8>>> {
    let context = ctx.member_get(source, "__ctx2d")?;
    if !context.boolean_value(ctx) || restricted(ctx, &context) {
        return Ok(None);
    }
    let [w, h] = dimensions(ctx, source)?;
    if w <= 0 || h <= 0 {
        return Ok(None);
    }
    let size = [w as usize, h as usize];
    let mut out = buffer(ctx, size[0], size[1])?;
    read_into(ctx, &context, None, &mut out, size, [0, 0])?;
    Ok(Some(out))
}

pub(super) fn bitmap(ctx: &mut Ctx, obj: &Value, w: i32, h: i32) -> Js {
    let size = [w.max(1) as usize, h.max(1) as usize];
    let mut out = buffer(ctx, size[0], size[1])?;
    read_into(ctx, obj, None, &mut out, size, [0, 0])?;
    typed(ctx, &out)
}
fn image(ctx: &mut Ctx, obj: &Value, w: i32, h: i32, data: Value) -> Js {
    webgl::lifetime::mark(ctx, obj, "ImageData");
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
        let node = if off {
            None
        } else {
            ctx.member_get(obj, "__nodeId")?
                .as_num_opt()
                .filter(|n| *n >= 0.)
                .map(|id| id as usize)
        };
        read_into(ctx, obj, node, &mut out, size, [x, y])?;
    }
    let source = field(ctx, obj, "__colorSpace")?;
    let dest = bitmap::space(
        ctx,
        arg(args, if op == "getImageData" { 4 } else { 2 }),
        &source,
    )?;
    if dest != source.as_ref() {
        bitmap::convert(&mut out, &source, dest);
    }
    let data = typed(ctx, &out)?;
    let result = instance(ctx, "ImageData")?;
    image(ctx, &result, w, h, data)?;
    ctx.member_set(&result, "colorSpace", Value::str(dest))?;
    Ok(result)
}
