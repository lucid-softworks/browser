//! Software Canvas 2D. Numeric drawing state stays in Rust. Paint objects
//! and commands are traced by the realm, including across save/restore.
use super::*;
use geometry::{Lines, Matrix, Path, Point, Rect};
mod bitmap;
mod geometry;
mod offscreen;
mod paint_ops;
mod path2d;
mod pixels;
mod webgl;
#[cfg(feature = "experimental-webgl")]
mod webgl2;
#[cfg(feature = "experimental-webgl")]
pub(crate) use webgl2::present;

pub(crate) fn reset_bitmap(ctx: &mut Ctx, canvas: &Value, resized: bool) -> Js<()> {
    // Reassigning the same dimension resets Canvas 2D. WebGL keeps its
    // color, depth and stencil attachments until the size actually changes.
    let gl = ctx.member_get(canvas, "__webgl")?;
    if resized {
        webgl::discard(ctx, &gl);
    }
    // Explicit drawingBufferStorage can differ from an unchanged canvas dimension.
    #[cfg(feature = "experimental-webgl")]
    if gl.as_obj().is_some() {
        let dims = [
            int(number(ctx, canvas, "width")?),
            int(number(ctx, canvas, "height")?),
        ];
        webgl2::reset(ctx, &gl, Some(dims));
    }
    let drawing = ctx.member_get(canvas, "__ctx2d")?;
    if drawing.as_obj().is_some() {
        pixels::reset_access(ctx, &drawing);
        pixels::discard(ctx, &drawing)?;
    }
    Ok(())
}
pub(crate) use pixels::Readbacks;

#[derive(Clone)]
struct State {
    m: Matrix,
    width: f64,
    cap: &'static str,
    join: &'static str,
    miter_limit: f64,
    alpha: f64,
    dash: Vec<f64>,
    dash_offset: f64,
    shadow: Point,
    blur: f64,
    color: Rc<str>,
    font: Rc<str>,
    size: f64,
    family: Rc<str>,
    weight: f32,
    align: Rc<str>,
    baseline: Rc<str>,
    clip: Option<Rect>,
    composite: Rc<str>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            m: Matrix::default(),
            width: 1.,
            cap: "butt",
            join: "miter",
            miter_limit: 10.,
            alpha: 1.,
            dash: vec![],
            dash_offset: 0.,
            shadow: [0., 0.],
            blur: 0.,
            color: "rgba(0,0,0,0)".into(),
            font: "10px sans-serif".into(),
            size: 10.,
            family: "sans-serif".into(),
            weight: 400.,
            align: "start".into(),
            baseline: "alphabetic".into(),
            clip: None,
            composite: "source-over".into(),
        }
    }
}
#[derive(Default)]
struct Drawing {
    state: State,
    stack: Vec<State>,
    path: Path,
    offscreen: bool,
}
type Shared = Rc<RefCell<Drawing>>;
fn zero(v: f64) -> f64 {
    if v.is_nan() {
        0.
    } else {
        v
    }
}
fn int(v: f64) -> i32 {
    v.trunc().rem_euclid(4294967296.) as u32 as i32
}
fn values<const N: usize>(ctx: &mut Ctx, args: &[Value]) -> Js<[f64; N]> {
    let mut values = [0.; N];
    for (i, v) in values.iter_mut().enumerate() {
        *v = ctx.coerce_number(arg(args, i))?;
    }
    Ok(values)
}
fn array(ctx: &mut Ctx, nums: impl IntoIterator<Item = f64>) -> Value {
    ctx.make_array(nums.into_iter().map(Num).collect())
}
fn get(ctx: &mut Ctx, obj: &Value, d: &Shared, op: &str) -> Js {
    if matches!(op, "fillStyle" | "strokeStyle") {
        let styles = ctx.member_get(obj, "__paint")?;
        return ctx.member_get(&styles, op);
    }
    let s = &d.borrow().state;
    Ok(match op {
        "globalCompositeOperation" => Value::str(&*s.composite),
        "shadowBlur" => Num(s.blur),
        "shadowColor" => Value::str(&*s.color),
        "shadowOffsetX" => Num(s.shadow[0]),
        "shadowOffsetY" => Num(s.shadow[1]),
        "lineDashOffset" => Num(s.dash_offset),
        "lineWidth" => Num(s.width),
        "lineCap" => Value::str(s.cap),
        "lineJoin" => Value::str(s.join),
        "miterLimit" => Num(s.miter_limit),
        "globalAlpha" => Num(s.alpha),
        "textAlign" => Value::str(&*s.align),
        "textBaseline" => Value::str(&*s.baseline),
        "font" => Value::str(&*s.font),
        _ => unreachable!(),
    })
}
fn set(ctx: &mut Ctx, obj: &Value, d: &Shared, op: &str, v: &Value) -> Js {
    match op {
        "globalCompositeOperation" => {
            let mode = ctx.coerce_string(v)?;
            if matches!(
                mode.as_ref(),
                "source-over"
                    | "source-in"
                    | "source-out"
                    | "source-atop"
                    | "destination-over"
                    | "destination-in"
                    | "destination-out"
                    | "destination-atop"
                    | "lighter"
                    | "copy"
                    | "xor"
                    | "multiply"
                    | "screen"
                    | "overlay"
                    | "darken"
                    | "lighten"
                    | "color-dodge"
                    | "color-burn"
                    | "hard-light"
                    | "soft-light"
                    | "difference"
                    | "exclusion"
                    | "hue"
                    | "saturation"
                    | "color"
                    | "luminosity"
            ) {
                d.borrow_mut().state.composite = mode;
            }
        }
        "fillStyle" | "strokeStyle" => {
            let styles = ctx.member_get(obj, "__paint")?;
            ctx.member_set(&styles, op, v.clone())?;
        }
        "lineCap" | "lineJoin" => {
            let text = ctx.coerce_string(v)?;
            let mut drawing = d.borrow_mut();
            let (field, options) = if op == "lineCap" {
                (&mut drawing.state.cap, ["round", "square", "butt"])
            } else {
                (&mut drawing.state.join, ["round", "miter", "bevel"])
            };
            if let Some(name) = options.into_iter().find(|&name| name == text.as_ref()) {
                *field = name;
            }
        }
        "shadowColor" | "font" | "textAlign" | "textBaseline" => {
            let text = ctx.coerce_string(v)?;
            let s = &mut d.borrow_mut().state;
            match op {
                "shadowColor" => s.color = text,
                "textAlign" => s.align = text,
                "textBaseline" => s.baseline = text,
                _ => {
                    if let Some((size, weight, family)) = style::canvas_font(&text) {
                        s.size = size.into();
                        s.weight = weight;
                        s.family = family.into();
                        s.font = text;
                    }
                }
            }
        }
        _ => {
            let n = ctx.coerce_number(v)?;
            if !n.is_finite() {
                return Ok(Undefined);
            }
            let s = &mut d.borrow_mut().state;
            match op {
                "shadowBlur" if n >= 0. => s.blur = n,
                "shadowOffsetX" => s.shadow[0] = n,
                "shadowOffsetY" => s.shadow[1] = n,
                "lineDashOffset" => s.dash_offset = n,
                "lineWidth" if n > 0. => s.width = n,
                "miterLimit" if n > 0. => s.miter_limit = n,
                "globalAlpha" if (0.0..=1.0).contains(&n) => s.alpha = n,
                _ => {}
            }
        }
    }
    Ok(Undefined)
}
fn state(ctx: &mut Ctx, obj: &Value, data: &Shared, op: &str, args: &[Value]) -> Js {
    match op {
        "save" => {
            let paint = ctx.member_get(obj, "__paint")?;
            let fill = ctx.member_get(&paint, "fillStyle")?;
            let stroke = ctx.member_get(&paint, "strokeStyle")?;
            let clone = object(
                ctx,
                &[
                    ("fillStyle", fill),
                    ("strokeStyle", stroke),
                    ("prev", paint),
                ],
            )?;
            ctx.member_set(obj, "__paint", clone)?;
            let mut data = data.borrow_mut();
            let s = data.state.clone();
            data.stack.push(s);
        }
        "restore" => {
            let old = data.borrow_mut().stack.pop();
            if let Some(s) = old {
                let paint = ctx.member_get(obj, "__paint")?;
                let prev = ctx.member_get(&paint, "prev")?;
                ctx.member_set(obj, "__paint", prev)?;
                data.borrow_mut().state = s;
            }
        }
        "getLineDash" => return Ok(array(ctx, data.borrow().state.dash.iter().copied())),
        "setLineDash" => {
            let input = arg(args, 0);
            if !input.boolean_value(ctx) || ctx.member_get(input, "length")?.as_num_opt().is_none()
            {
                return Ok(Undefined);
            }
            let mut dash = vec![];
            for v in items(ctx, input)? {
                let n = ctx.coerce_number(&v)?;
                if !n.is_finite() || n < 0. {
                    return Ok(Undefined);
                }
                dash.push(n);
            }
            if dash.len() % 2 == 1 {
                dash.extend_from_within(..);
            }
            data.borrow_mut().state.dash = dash;
        }
        "isPointInPath" | "isPointInStroke" => return Ok(Bool(false)),
        "getContextAttributes" => {
            let space = ctx.member_get(obj, "__colorSpace")?;
            return object(
                ctx,
                &[
                    ("alpha", Bool(true)),
                    ("desynchronized", Bool(false)),
                    ("colorSpace", space),
                    ("willReadFrequently", Bool(false)),
                ],
            );
        }
        _ => {}
    }
    Ok(Undefined)
}
fn make(ctx: &mut Ctx, el: &Value, offscreen: bool, opts: &Value) -> Js {
    let space = bitmap::space(ctx, opts, "srgb")?;
    let node = ctx
        .member_get(
            el,
            if offscreen {
                "__placeholderNode"
            } else {
                "__node"
            },
        )?
        .as_num_opt()
        .unwrap_or(-1.);
    let list = ctx.make_array(vec![]);
    let obj = object(
        ctx,
        &[
            ("canvas", el.clone()),
            ("direction", Value::str("ltr")),
            ("imageSmoothingEnabled", Bool(true)),
            ("__nodeId", Num(node)),
            ("__list", list),
        ],
    )?;
    let paint = object(
        ctx,
        &[
            ("fillStyle", Value::str("#000000")),
            ("strokeStyle", Value::str("#000000")),
        ],
    )?;
    hidden(ctx, &obj, "__colorSpace", Value::str(space))?;
    hidden(ctx, &obj, "__paint", paint)?;
    let drawing = Rc::new(RefCell::new(Drawing {
        offscreen,
        ..Default::default()
    }));
    for name in [
        "globalCompositeOperation",
        "shadowBlur",
        "shadowColor",
        "shadowOffsetX",
        "shadowOffsetY",
        "lineDashOffset",
        "fillStyle",
        "strokeStyle",
        "lineWidth",
        "lineCap",
        "lineJoin",
        "miterLimit",
        "globalAlpha",
        "textAlign",
        "textBaseline",
        "font",
    ] {
        let d = drawing.clone();
        let getter = ctx.new_native_fn(
            name,
            0,
            Rc::new(move |ctx, obj, _| get(ctx, &obj, &d, name)),
        );
        let d = drawing.clone();
        let setter = ctx.new_native_fn(
            name,
            1,
            Rc::new(move |ctx, obj, args| set(ctx, &obj, &d, name, arg(args, 0))),
        );
        ctx.define_accessor_value(&obj, name, Some(getter), Some(setter), true);
    }
    for &(name, n) in geometry::METHODS.iter().chain(geometry::PATH_METHODS) {
        let d = drawing.clone();
        let f = ctx.new_native_fn(
            name,
            n,
            Rc::new(move |ctx, _, args| geometry::apply(ctx, &d, name, args)),
        );
        ctx.member_set(&obj, name, f)?;
    }
    for &(name, n) in [
        ("save", 0),
        ("restore", 0),
        ("setLineDash", 1),
        ("getLineDash", 0),
        ("drawFocusIfNeeded", 0),
        ("isPointInPath", 0),
        ("isPointInStroke", 0),
        ("getContextAttributes", 0),
    ]
    .iter()
    .chain(paint_ops::METHODS)
    .chain(pixels::METHODS)
    {
        let d = drawing.clone();
        let f = ctx.new_native_fn(
            name,
            n,
            Rc::new(move |ctx, obj, args| {
                if paint_ops::METHODS.iter().any(|(op, _)| *op == name) {
                    paint_ops::run(ctx, &obj, &d, name, args)
                } else if pixels::METHODS.iter().any(|(op, _)| *op == name) {
                    pixels::run(ctx, &obj, &d, name, args)
                } else {
                    state(ctx, &obj, &d, name, args)
                }
            }),
        );
        ctx.member_set(&obj, name, f)?;
    }
    if offscreen {
        let ctor = global(ctx, "OffscreenCanvasRenderingContext2D")?;
        let p = ctx.member_get(&ctor, "prototype")?;
        collections::reflect(ctx, "setPrototypeOf", &[obj.clone(), p])?;
    }
    hidden(ctx, el, "__ctx2d", obj.clone())?;
    register(ctx, obj, node)
}
fn register(ctx: &mut Ctx, obj: Value, node: f64) -> Js {
    if node >= 0. {
        let mut all = global(ctx, "__canvases")?;
        if !all.boolean_value(ctx) {
            all = ctx.make_array(vec![]);
            set_host_value(ctx, "__canvases", all.clone())?;
        }
        invoke(ctx, &all, "push", std::slice::from_ref(&obj))?;
    }
    Ok(obj)
}
fn dimensions(ctx: &mut Ctx, el: &Value) -> Js<[i32; 2]> {
    let width = int(number(ctx, el, "width")?);
    let height = int(number(ctx, el, "height")?);
    Ok([
        if width == 0 { 300 } else { width },
        if height == 0 { 150 } else { height },
    ])
}
fn lists(ctx: &mut Ctx, _: Value, _: &[Value]) -> Js {
    let all = global(ctx, "__canvases")?;
    let mut out = vec![];
    if all.boolean_value(ctx) {
        for c in items(ctx, &all)? {
            if !c.boolean_value(ctx) {
                continue;
            }
            let id = ctx.member_get(&c, "__nodeId")?;
            if id.as_num_opt().is_none_or(|v| v < 0.) {
                continue;
            }
            let el = ctx.member_get(&c, "canvas")?;
            // Detached canvases are texture sources, not part of this
            // composite. Their drawing buffers must survive a page paint.
            let gl = flag(ctx, &el, "__webgl")?;
            if gl {
                // Transferred canvases present through their HTML placeholder.
                let node = id.as_num_opt().unwrap() as usize;
                if node >= host_state(ctx).doc.borrow().len()
                    || !crate::node_properties::connected(ctx, dom::NodeId(node))?
                        .boolean_value(ctx)
                {
                    continue;
                }
            }
            let commands = ctx.member_get(&c, "__list")?;
            // Use the actual submitted dimensions. The element's CSS box
            // scales this bounded image during paint.
            let [w, h] = if gl {
                let Some(size) = webgl::submitted_size(ctx, &c) else {
                    continue;
                };
                size.map(|n| n as i32)
            } else {
                dimensions(ctx, &el)?
            };
            let count = number(ctx, &commands, "length")? as usize;
            if let Some(id) = id.as_num_opt() {
                host_state(ctx)
                    .canvas_pixels
                    .borrow_mut()
                    .submitted
                    .insert(id as usize, count);
            }
            out.push(object(
                ctx,
                &[
                    ("id", id),
                    ("width", Num(w.into())),
                    ("height", Num(h.into())),
                    ("commands", commands),
                ],
            )?);
        }
    }
    #[cfg(feature = "experimental-webgl")]
    for (c, el) in webgl2::paint_contexts(ctx) {
        let id = ctx.member_get(&c, "__nodeId")?;
        if id.as_num_opt().is_none_or(|n| n < 0.) {
            continue;
        }
        let [w, h] = dimensions(ctx, &el)?;
        if webgl2::bounded_size([w, h]).is_none() {
            continue;
        }
        let commands = ctx.member_get(&c, "__list")?;
        out.push(object(
            ctx,
            &[
                ("id", id),
                ("width", Num(w.into())),
                ("height", Num(h.into())),
                ("commands", commands),
            ],
        )?);
    }
    Ok(ctx.make_array(out))
}
fn canvas_pixels(ctx: &mut Ctx, el: &Value, w: i32, h: i32) -> Js<Vec<u8>> {
    if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 8192 * 8192 {
        return Ok(Vec::new());
    }
    if let Some(bytes) = webgl::snapshot(ctx, el)? {
        if bytes.len() != w as usize * h as usize * 4 {
            return Ok(Vec::new());
        }
        return Ok(bytes);
    }
    let context = ctx.member_get(el, "__ctx2d")?;
    let view = pixels::bitmap(ctx, &context, w, h)?;
    Ok(ctx.typed_array_bytes(&view).unwrap_or_default())
}

fn encode_png(ctx: &mut Ctx, rgba: &[u8], w: i32, h: i32) -> Js<Vec<u8>> {
    use image::ImageEncoder;
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(rgba, w as u32, h as u32, image::ExtendedColorType::Rgba8)
        .map_err(|_| ctx.make_error("EncodingError", "Could not encode canvas"))?;
    Ok(bytes)
}

fn encode_blob(ctx: &mut Ctx, rgba: &[u8], w: i32, h: i32) -> Js {
    if rgba.is_empty() {
        return Err(exception(ctx, "IndexSizeError", "Canvas is empty"));
    }
    let bytes = encode_png(ctx, rgba, w, h)?;
    let ctor = global(ctx, "Blob")?;
    let data = ctx.make_uint8array(&bytes)?;
    let parts = ctx.make_array(vec![data]);
    let opts = object(ctx, &[("type", Value::str("image/png"))])?;
    ctx.construct_value(ctor, &[parts, opts])
}

fn canvas(ctx: &mut Ctx, el: Value, op: &str, args: &[Value]) -> Js {
    match op {
        "toDataURL" | "toBlob" => {
            let w = int(number(ctx, &el, "width")?);
            let h = int(number(ctx, &el, "height")?);
            let rgba = canvas_pixels(ctx, &el, w, h)?;
            if op == "toDataURL" {
                if rgba.is_empty() {
                    return Ok(Value::str("data:,"));
                }
                let bytes = encode_png(ctx, &rgba, w, h)?;
                return Ok(Value::str(format!(
                    "data:image/png;base64,{}",
                    primitives::base64_encode(&bytes)
                )));
            }
            let cb = arg(args, 0);
            if !cb.is_callable() {
                return Err(ctx.make_error("TypeError", "Expected a callback"));
            }
            let blob = if rgba.is_empty() {
                Null
            } else {
                encode_blob(ctx, &rgba, w, h)?
            };
            let callback = bind(ctx, cb.clone(), &[Undefined, blob])?;
            crate::timers::queue_task(ctx, callback)?;
            Ok(Undefined)
        }
        "getContext" => {
            #[cfg(feature = "experimental-webgl")]
            if matches!(arg(args,0),Value::Str(s) if &**s=="webgl2") {
                return webgl2::create(ctx, &el, arg(args, 1));
            }
            if matches!(arg(args,0),Value::Str(s) if matches!(&**s,"webgl"|"experimental-webgl")) {
                return webgl::create(ctx, &el, arg(args, 1), false);
            }
            if flag(ctx, &el, "__webgl")? {
                return Ok(Null);
            }
            if !matches!(arg(args,0),Value::Str(s) if &**s=="2d") {
                return Ok(Null);
            }
            let saved = ctx.member_get(&el, "__ctx2d")?;
            if saved.boolean_value(ctx) {
                return Ok(saved);
            }
            make(ctx, &el, false, arg(args, 1))
        }
        _ => {
            if flag(ctx, &el, "__ctx2d")?
                || flag(ctx, &el, "__transferred")?
                || flag(ctx, &el, "__webgl")?
            {
                return Err(exception(
                    ctx,
                    "InvalidStateError",
                    "Cannot transfer a canvas that has a rendering context.",
                ));
            }
            let ctor = global(ctx, "OffscreenCanvas")?;
            if !ctor.is_callable() {
                return Ok(Null);
            }
            hidden(ctx, &el, "__transferred", Bool(true))?;
            let [w, h] = dimensions(ctx, &el)?;
            let oc = ctx.construct_value(ctor, &[Num(w.into()), Num(h.into())])?;
            let id = ctx.member_get(&el, "__node")?;
            ctx.member_set(&oc, "__placeholderNode", id)?;
            Ok(oc)
        }
    }
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    path2d::install(ctx)?;
    webgl::install(ctx)?;
    #[cfg(feature = "experimental-webgl")]
    webgl2::install(ctx)?;
    let ctor = global(ctx, "HTMLCanvasElement")?;
    let proto = ctx.member_get(&ctor, "prototype")?;
    for (op, n) in [
        ("getContext", 1),
        ("toDataURL", 0),
        ("toBlob", 1),
        ("transferControlToOffscreen", 0),
    ] {
        let f = ctx.new_native_fn(
            op,
            n,
            Rc::new(move |ctx, el, args| canvas(ctx, el, op, args)),
        );
        hidden(ctx, &proto, op, f)?;
    }
    let f = ctx.new_native_fn("__canvasLists", 0, Rc::new(lists));
    set_host_value(ctx, "__canvasLists", f)?;
    offscreen::install(ctx)?;
    bitmap::install(ctx)
}
