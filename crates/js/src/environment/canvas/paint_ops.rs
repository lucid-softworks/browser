//! Resolve styles and geometry when drawing. Commands keep snapshots so
//! later changes to a gradient, transform or clip do not affect prior draws.
use super::*;
pub(super) const METHODS: &[(&str, usize)] = &[
    ("fillRect", 4),
    ("strokeRect", 4),
    ("clearRect", 4),
    ("fill", 0),
    ("stroke", 0),
    ("fillText", 3),
    ("strokeText", 3),
    ("measureText", 1),
    ("createLinearGradient", 4),
    ("createRadialGradient", 6),
    ("createConicGradient", 0),
    ("createPattern", 2),
    ("drawImage", 1),
];
enum Shape {
    Quad(Vec<Point>),
    Paths(Lines),
    Text(Point),
}
fn coords(ctx: &mut Ctx, points: &[Point], [dx, dy]: Point) -> Value {
    array(ctx, points.iter().flat_map(|[x, y]| [x + dx, y + dy]))
}

// The rasterizer consumes sRGB bytes. Resolve CSS Color 4 functions while
// recording the command, leaving the observable fill/stroke styles intact.
fn command_color(value: Value) -> Value {
    let Value::Str(text) = &value else {
        return value;
    };
    let Some((function, _)) = text.trim().split_once('(') else {
        return value;
    };
    if matches!(
        function.to_ascii_lowercase().as_str(),
        "color" | "color-mix" | "contrast-color" | "lab" | "lch" | "oklab" | "oklch" | "hwb"
    ) || text.contains("none")
    {
        if let Some(c) = style::parse_rgba_ctx(text, (0, 0, 0), (0, 0, 0)) {
            return Value::str(format!("#{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a));
        }
    }
    value
}

#[test]
fn modern_canvas_colors_reach_the_rasterizer_as_srgb() {
    for (input, expected) in [
        ("color(srgb-linear 0 0.5 1 / 0.5)", [0, 188, 255, 128]),
        ("lab(50 0 0)", [119, 119, 119, 255]),
        ("oklch(0.5 0 none)", [99, 99, 99, 255]),
    ] {
        let Value::Str(text) = command_color(Value::str(input)) else {
            panic!()
        };
        let c = paint::canvas::parse_css_color_pub(&text).unwrap();
        assert_eq!([c.r, c.g, c.b, c.a], expected, "{input}");
    }
}

fn color(ctx: &mut Ctx, cmd: &Value, paint: Value, m: Matrix) -> Js<()> {
    if paint.as_obj().is_some() {
        if flag(ctx, &paint, "__pattern")? {
            let c = ctx.member_get(&paint, "fallback")?;
            let c = if c.boolean_value(ctx) {
                c
            } else {
                Value::str("#808080")
            };
            return ctx.member_set(cmd, "color", c);
        }
        if flag(ctx, &paint, "__grad")? {
            let linear = &*field(ctx, &paint, "kind")? == "linear";
            ctx.member_set(
                cmd,
                "gradient",
                Value::str(if linear { "linear" } else { "radial" }),
            )?;
            for (x, y, r) in [("x0", "y0", "r0"), ("x1", "y1", "r1")] {
                let [a, b] = m.apply(number(ctx, &paint, x)?, number(ctx, &paint, y)?);
                ctx.member_set(cmd, x, Num(a))?;
                ctx.member_set(cmd, y, Num(b))?;
                if !linear {
                    let radius = number(ctx, &paint, r)? * m.scale();
                    ctx.member_set(cmd, r, Num(radius))?;
                }
            }
            let list = ctx.member_get(&paint, "stops")?;
            let mut copy = vec![];
            for stop in items(ctx, &list)? {
                let offset = ctx.member_get(&stop, "offset")?;
                let color = command_color(ctx.member_get(&stop, "color")?);
                copy.push(object(ctx, &[("offset", offset), ("color", color)])?);
            }
            let stops = ctx.make_array(copy);
            return ctx.member_set(cmd, "stops", stops);
        }
    }
    let c = if matches!(paint, Null | Undefined) {
        Value::str("#000")
    } else {
        Value::str(ctx.coerce_string(&paint)?)
    };
    ctx.member_set(cmd, "color", command_color(c))
}
fn shadow(s: &State) -> bool {
    if (s.shadow == [0., 0.] && s.blur == 0.) || &*s.color == "transparent" {
        return false;
    }
    if s.color.starts_with("rgb") {
        if let Some((_, a)) = s.color.rsplit_once(',') {
            if a.trim_end_matches(')').trim().parse::<f64>() == Ok(0.) {
                return false;
            }
        }
    }
    true
}
fn emit(
    ctx: &mut Ctx,
    obj: &Value,
    s: &State,
    op: &str,
    shape: Shape,
    fields: &[(&str, Value)],
    style: Option<Value>,
) -> Js {
    let list = ctx.member_get(obj, "__list")?;
    let scale = s.m.scale();
    for shade in [true, false] {
        if shade && (op == "clearRect" || !shadow(s)) {
            continue;
        }
        let offset = if shade {
            s.shadow.map(|v| v * scale)
        } else {
            [0., 0.]
        };
        let cmd = object(ctx, &[("op", Value::str(op)), ("alpha", Num(s.alpha))])?;
        if op != "clearRect" && matches!(s.composite.as_ref(), "xor" | "copy") {
            ctx.member_set(&cmd, "composite", Value::str(&*s.composite))?;
        }
        for (k, v) in fields {
            ctx.member_set(&cmd, k, v.clone())?;
        }
        match &shape {
            Shape::Quad(points) => {
                let q = coords(ctx, points, offset);
                ctx.member_set(&cmd, "quad", q)?;
            }
            Shape::Paths(lines) => {
                let arrays = lines
                    .iter()
                    .map(|points| coords(ctx, points, offset))
                    .collect();
                let paths = ctx.make_array(arrays);
                ctx.member_set(
                    &cmd,
                    if op == "stroke" {
                        "polylines"
                    } else {
                        "polygons"
                    },
                    paths,
                )?;
                if op == "stroke" {
                    ctx.member_set(&cmd, "width", Num(s.width * scale))?;
                    if s.cap == "round" {
                        ctx.member_set(&cmd, "lineCap", Value::str("round"))?;
                    }
                    if s.join == "miter" {
                        ctx.member_set(&cmd, "miterLimit", Num(s.miter_limit))?;
                    }
                    if !s.dash.is_empty() {
                        let dash = array(ctx, s.dash.iter().map(|n| n * scale));
                        ctx.member_set(&cmd, "dash", dash)?;
                        ctx.member_set(&cmd, "dashOffset", Num(s.dash_offset * scale))?;
                    }
                }
            }
            Shape::Text([x, y]) => {
                ctx.member_set(&cmd, "x", Num(x + offset[0]))?;
                ctx.member_set(&cmd, "y", Num(y + offset[1]))?;
            }
        }
        if let Some([x, y, w, h]) = s.clip {
            let clip = array(ctx, [x, y, w, h]);
            ctx.member_set(&cmd, "clip", clip)?;
        }
        if shade {
            ctx.member_set(&cmd, "color", Value::str(&*s.color))?;
            ctx.member_set(&cmd, "blur", Num(s.blur * scale))?;
        } else if let Some(paint) = &style {
            color(ctx, &cmd, paint.clone(), s.m)?;
        }
        invoke(ctx, &list, "push", &[cmd])?;
    }
    Ok(Undefined)
}
fn gradient(ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
    let radial = op == "createRadialGradient";
    let [x0, y0, r0, x1, y1, r1] = match op {
        "createLinearGradient" => {
            let [x, y, a, b] = values(ctx, args)?;
            [x, y, 0., a, b, 0.]
        }
        "createRadialGradient" => values(ctx, args)?,
        _ => [0.; 6],
    };
    if radial {
        if ![x0, y0, r0, x1, y1, r1].into_iter().all(f64::is_finite) {
            return Err(ctx.make_error("TypeError", "Radial gradient arguments must be finite"));
        }
        if r0 < 0. || r1 < 0. {
            return Err(exception(ctx, "IndexSizeError", "Negative gradient radius"));
        }
    }
    let stops = ctx.make_array(vec![]);
    let g = object(
        ctx,
        &[
            ("__grad", Bool(true)),
            ("kind", Value::str(if radial { "radial" } else { "linear" })),
            ("x0", Num(x0)),
            ("y0", Num(y0)),
            ("x1", Num(x1)),
            ("y1", Num(y1)),
            ("r0", Num(zero(r0))),
            ("r1", Num(zero(r1))),
            ("stops", stops),
        ],
    )?;
    let f = ctx.new_native_fn(
        "addColorStop",
        2,
        Rc::new(|ctx, obj, args| {
            let offset = ctx.coerce_number(arg(args, 0))?;
            let color = ctx.coerce_string(arg(args, 1))?;
            let stop = object(
                ctx,
                &[("offset", Num(offset)), ("color", Value::str(color))],
            )?;
            let list = ctx.member_get(&obj, "stops")?;
            invoke(ctx, &list, "push", &[stop])?;
            Ok(Undefined)
        }),
    );
    ctx.member_set(&g, "addColorStop", f)?;
    Ok(g)
}
fn measure(ctx: &mut Ctx, obj: &Value, v: &Value, state: &State) -> Js {
    let s = if matches!(v, Null | Undefined) {
        Rc::from("")
    } else {
        ctx.coerce_string(v)?
    };
    let text = primitives::decode_lumen_string(&s).replace(['\t', '\n', '\r', '\x0c'], " ");
    let metrics = crate::host_context::page_measurer()
        .and_then(|m| m.text_metrics(&text, state.size as f32, state.weight, Some(&state.family)))
        .unwrap_or_else(|| {
            // Standalone JS sessions may lack a host font.
            let width = text
                .encode_utf16()
                .map(
                    |u| match char::from_u32(u.into()).unwrap_or(char::REPLACEMENT_CHARACTER) {
                        'i' | 'I' | 'l' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' => 0.32,
                        'm' | 'w' | 'M' | 'W' | '@' => 0.92,
                        'A'..='Z' => 0.68,
                        ' ' => 0.30,
                        _ => 0.52,
                    },
                )
                .sum::<f64>()
                * state.size;
            let width = width as f32;
            let ascent = state.size as f32 * 0.8;
            let descent = state.size as f32 * 0.2;
            layout::TextMetrics {
                width,
                ascent,
                descent,
                ink: (!text.trim().is_empty()).then_some(layout::Rect {
                    x: 0.,
                    y: -ascent,
                    width: width
                        - (text.len() - text.trim_end_matches(' ').len()) as f32
                            * state.size as f32
                            * 0.3,
                    height: ascent + descent,
                }),
            }
        });
    let rtl = matches!(ctx.member_get(obj, "direction")?, Value::Str(dir) if &*dir == "rtl");
    let x = match &*state.align {
        "center" => metrics.width / 2.,
        "right" => metrics.width,
        "start" if rtl => metrics.width,
        "end" if !rtl => metrics.width,
        _ => 0.,
    };
    let y = match &*state.baseline {
        "top" => -metrics.ascent,
        "hanging" => -metrics.ascent * 0.8,
        "middle" => (metrics.descent - metrics.ascent) / 2.,
        "bottom" | "ideographic" => metrics.descent,
        _ => 0.,
    };
    let [left, right, ascent, descent] = metrics.ink.map_or([0.; 4], |b| {
        [x - b.x, b.x + b.width - x, y - b.y, b.y + b.height - y]
    });
    object(
        ctx,
        &[
            ("width", Num(metrics.width.into())),
            ("actualBoundingBoxLeft", Num(left.into())),
            ("actualBoundingBoxRight", Num(right.into())),
            ("actualBoundingBoxAscent", Num(ascent.into())),
            ("actualBoundingBoxDescent", Num(descent.into())),
            ("fontBoundingBoxAscent", Num((metrics.ascent + y).into())),
            ("fontBoundingBoxDescent", Num((metrics.descent - y).into())),
        ],
    )
}
fn image(ctx: &mut Ctx, obj: &Value, s: &State, args: &[Value]) -> Js {
    let src = arg(args, 0);
    if !src.boolean_value(ctx) {
        return Ok(Undefined);
    }
    pixels::inherit_access(ctx, obj, src)?;
    let space = field(ctx, obj, "__colorSpace")?;
    let snapshot = match webgl::snapshot_in(ctx, src, &space)? {
        Some(pixels) => Some(pixels),
        None => pixels::snapshot(ctx, src)?,
    };
    let bitmap = ctx.member_get(src, "__bitmapSnapshot")?.is_callable();
    let mut id = if bitmap || snapshot.is_some() {
        Num(0.)
    } else {
        ctx.member_get(src, "__node")?
    };
    if id.as_num_opt().is_none() {
        let canvas = ctx.member_get(src, "canvas")?;
        if !canvas.boolean_value(ctx) {
            return Ok(Undefined);
        }
        id = ctx.member_get(&canvas, "__node")?;
    }
    if id.as_num_opt().is_none_or(|n| n < 0.) {
        return Ok(Undefined);
    }
    let dimension = |ctx: &mut Ctx, natural: &str, key: &str| -> Js<f64> {
        let n = int(number(ctx, src, natural)?);
        Ok(if n == 0 {
            int(number(ctx, src, key)?)
        } else {
            n
        } as f64)
    };
    let w = dimension(ctx, "naturalWidth", "width")?;
    let h = dimension(ctx, "naturalHeight", "height")?;
    let [sx, sy, sw, sh, x, y, dw, dh] = match args.len() {
        0..=3 => {
            let [x, y] = values(ctx, &args[1..])?;
            [0., 0., w, h, x, y, w, h]
        }
        4..=5 => {
            let [x, y, a, b] = values(ctx, &args[1..])?;
            [0., 0., w, h, x, y, a, b]
        }
        _ => values(ctx, &args[1..])?,
    }
    .map(zero);
    // Negative extents grow the rectangle toward the opposite edge.
    // Only the transform itself can flip the pixels.
    let normalize = |start: f64, length: f64| (start + length.min(0.), length.abs());
    let (sx, sw) = normalize(sx, sw);
    let (sy, sh) = normalize(sy, sh);
    let (x, dw) = normalize(x, dw);
    let (y, dh) = normalize(y, dh);
    let mut fields = vec![
        ("sx", Num(sx)),
        ("sy", Num(sy)),
        ("sw", Num(sw)),
        ("sh", Num(sh)),
    ];
    if let Some(rgba) = snapshot {
        fields.extend([
            ("b64", Value::str(primitives::base64_encode(&rgba))),
            ("iw", Num(w)),
            ("ih", Num(h)),
        ]);
    } else if bitmap {
        let space = ctx.member_get(obj, "__colorSpace")?;
        let encoded = invoke(ctx, src, "__bitmapSnapshot", &[space])?;
        fields.extend([("b64", encoded), ("iw", Num(w)), ("ih", Num(h))]);
    } else {
        fields.push(("src", id));
    }
    emit(
        ctx,
        obj,
        s,
        "drawImage",
        Shape::Quad(s.m.quad([x, y, dw, dh])),
        &fields,
        None,
    )
}
pub(super) fn run(ctx: &mut Ctx, obj: &Value, data: &Shared, op: &str, args: &[Value]) -> Js {
    let s = data.borrow().state.clone();
    match op {
        "measureText" => return measure(ctx, obj, arg(args, 0), &s),
        "createPattern" => {
            let rep = arg(args, 1);
            let rep = if rep.boolean_value(ctx) {
                Value::str(ctx.coerce_string(rep)?)
            } else {
                Value::str("repeat")
            };
            return object(
                ctx,
                &[
                    ("__pattern", Bool(true)),
                    ("repetition", rep),
                    ("fallback", Value::str("#808080")),
                ],
            );
        }
        "drawImage" => return image(ctx, obj, &s, args),
        _ if op.starts_with("create") => return gradient(ctx, op, args),
        _ => {}
    }
    let style = if op == "clearRect" {
        None
    } else {
        Some(get(
            ctx,
            obj,
            data,
            if op.starts_with("stroke") {
                "strokeStyle"
            } else {
                "fillStyle"
            },
        )?)
    };
    match op {
        "stroke" | "fill" => {
            let lines = path2d::transformed(ctx, arg(args, 0), s.m)
                .unwrap_or_else(|| data.borrow().path.lines());
            if lines.is_empty() {
                return Ok(Undefined);
            }
            emit(ctx, obj, &s, op, Shape::Paths(lines), &[], style)
        }
        "strokeText" | "fillText" => {
            let text = ctx.coerce_string(arg(args, 0))?;
            let x = zero(ctx.coerce_number(arg(args, 1))?);
            let y = zero(ctx.coerce_number(arg(args, 2))?);
            emit(
                ctx,
                obj,
                &s,
                "text",
                Shape::Text(s.m.apply(x, y)),
                &[
                    ("text", Value::str(text)),
                    ("size", Num(s.size * s.m.scale())),
                    ("align", Value::str(&*s.align)),
                    ("baseline", Value::str(&*s.baseline)),
                ],
                style,
            )
        }
        _ => {
            let rect = values(ctx, args)?;
            let [x, y, w, h] = rect;
            if op == "clearRect"
                && s.clip.is_none()
                && s.m.0[1].abs() < 1e-6
                && s.m.0[2].abs() < 1e-6
                && x <= 0.
                && y <= 0.
            {
                let canvas = ctx.member_get(obj, "canvas")?;
                let [cw, ch] = dimensions(ctx, &canvas)?;
                if x + w >= cw as f64 && y + h >= ch as f64 {
                    let list = ctx.member_get(obj, "__list")?;
                    ctx.member_set(&list, "length", Num(0.))?;
                    pixels::discard(ctx, obj)?;
                    return Ok(Undefined);
                }
            }
            let mut quad = s.m.quad(rect);
            if op == "strokeRect" {
                quad.push(quad[0]);
                emit(ctx, obj, &s, "stroke", Shape::Paths(vec![quad]), &[], style)
            } else {
                emit(ctx, obj, &s, op, Shape::Quad(quad), &[], style)
            }
        }
    }
}
