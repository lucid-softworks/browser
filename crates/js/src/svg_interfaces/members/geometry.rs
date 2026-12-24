//! SVG DOM geometry. Curves use the renderer's subdivision rules. Accumulate
//! distances in double precision and never connect independent subpaths.
use super::*;
use layout::svg::geometry::{flatten_path, Affine};
type Point = (f64, f64);
type Contours = Vec<Vec<Point>>;

pub(super) fn length(text: &str) -> (f64, f64, u8, &str) {
    let s = text.trim();
    let numeric = s.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
    let unit = &s[numeric.len()..];
    let Ok(n) = numeric.trim_end().parse::<f64>() else {
        return (0., 0., 0, "");
    };
    let (code, scale) = match unit {
        "" => (1, 1.),
        "%" => (2, 1.),
        "em" => (3, 1.),
        "ex" => (4, 1.),
        "px" => (5, 1.),
        "cm" => (6, 96. / 2.54),
        "mm" => (7, 96. / 25.4),
        "in" => (8, 96.),
        "pt" => (9, 96. / 72.),
        "pc" => (10, 16.),
        _ => (0, 1.),
    };
    (n * scale, n, code, unit)
}
fn parse_length(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let input = args.first().unwrap_or(&Undefined);
    let s = if matches!(input, Undefined | Null) {
        String::new()
    } else {
        ctx.coerce_string(input)?.to_string()
    };
    let (value, num, kind, unit) = if matches!(input, Undefined | Null) {
        (0., 0., 1, "")
    } else {
        length(&s)
    };
    let result = ctx.new_object_with_proto(&Null);
    for (name, v) in [
        ("value", Num(value)),
        ("num", Num(num)),
        ("type", Num(kind as f64)),
        ("unit", Value::str(unit)),
        ("str", Value::str(s.trim())),
    ] {
        ctx.member_set(&result, name, v)?;
    }
    Ok(result)
}

fn contours(ctx: &mut Ctx, el: &Value) -> Js<(Contours, Option<f64>)> {
    let Value::Str(tag) = ctx.member_get(el, "__localName")? else {
        return Ok((vec![], None));
    };
    let mut number = |name: &str| -> Js<f64> {
        Ok(match attr(ctx, el, name)? {
            Value::Str(s) => length(&s).0,
            _ => 0.,
        })
    };
    let mut exact = None;
    let mut pts = match &*tag {
        "path" => {
            let Value::Str(s) = attr(ctx, el, "d")? else {
                return Ok((vec![], None));
            };
            let (paths, closed) = flatten_path(&s, &Affine::identity());
            let result = paths
                .into_iter()
                .zip(closed)
                .map(|(p, closed)| {
                    let mut out: Vec<Point> =
                        p.into_iter().map(|(x, y)| (x as f64, y as f64)).collect();
                    if closed && !out.is_empty() {
                        out.push(out[0]);
                    }
                    out
                })
                .collect();
            return Ok((result, None));
        }
        "line" => vec![
            (number("x1")?, number("y1")?),
            (number("x2")?, number("y2")?),
        ],
        "rect" => {
            let (x, y, w, h) = (
                number("x")?,
                number("y")?,
                number("width")?,
                number("height")?,
            );
            vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
        }
        "ellipse" | "circle" => {
            let (cx, cy) = (number("cx")?, number("cy")?);
            let (rx, ry) = if &*tag == "ellipse" {
                (number("rx")?, number("ry")?)
            } else {
                let r = number("r")?;
                (r, r)
            };
            exact = Some(
                std::f64::consts::PI * (3. * (rx + ry) - ((3. * rx + ry) * (rx + 3. * ry)).sqrt()),
            );
            (0..256)
                .map(|i| {
                    let (sin, cos) = (std::f64::consts::TAU * i as f64 / 256.).sin_cos();
                    (cx + rx * cos, cy + ry * sin)
                })
                .collect()
        }
        "polyline" | "polygon" => {
            let Value::Str(s) = attr(ctx, el, "points")? else {
                return Ok((vec![], None));
            };
            layout::svg::parse_numbers(&s)
                .as_chunks::<2>()
                .0
                .iter()
                .map(|n| (n[0] as f64, n[1] as f64))
                .collect()
        }
        _ => vec![],
    };
    if matches!(&*tag, "polygon" | "rect" | "ellipse" | "circle") && !pts.is_empty() {
        pts.push(pts[0]);
    }
    Ok((vec![pts], exact))
}

fn bounds(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let (paths, _) = contours(ctx, args.first().unwrap_or(&Undefined))?;
    let mut min = (f64::INFINITY, f64::INFINITY);
    let mut max = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for (x, y) in paths.into_iter().flatten() {
        min = (min.0.min(x), min.1.min(y));
        max = (max.0.max(x), max.1.max(y));
    }
    let data = if min.0.is_finite() {
        [min.0, min.1, max.0 - min.0, max.1 - min.1]
    } else {
        [0.; 4]
    };
    make(ctx, "SVGRect", &data)
}

fn sample(paths: &Contours, exact: Option<f64>, distance: Option<f64>) -> (f64, Point) {
    let segments = paths.iter().flat_map(|p| p.windows(2)).map(|s| {
        let (a, b) = (s[0], s[1]);
        (a, b, (b.0 - a.0).hypot(b.1 - a.1))
    });
    let total: f64 = segments.clone().map(|(_, _, d)| d).sum();
    let reported = exact.unwrap_or(total);
    if let Some(distance) = distance {
        let mut left = if reported > 0. {
            distance.max(0.).min(reported) * total / reported
        } else {
            0.
        };
        for (a, b, d) in segments {
            if left <= d {
                let fraction = if d > 0. { left / d } else { 0. };
                return (
                    reported,
                    (a.0 + (b.0 - a.0) * fraction, a.1 + (b.1 - a.1) * fraction),
                );
            }
            left -= d;
        }
    }
    (
        reported,
        paths
            .last()
            .and_then(|p| p.last())
            .copied()
            .unwrap_or_default(),
    )
}

pub(super) fn make(ctx: &mut Ctx, name: &str, values: &[f64]) -> Js {
    let obj = ctx.new_object_with_proto(&root(ctx, name));
    let data = ctx.make_array(values.iter().copied().map(Num).collect());
    wrappers::hidden(ctx, &obj, "__d", data)?;
    Ok(obj)
}

pub(super) fn prepare(ctx: &mut Ctx, helpers: &Value) -> Js<()> {
    let parse = ctx.new_native_fn("parseLen", 1, Rc::new(parse_length));
    ctx.member_set(helpers, "parseLen", parse)?;
    let bbox = ctx.new_native_fn("shapeBounds", 1, Rc::new(bounds));
    ctx.member_set(helpers, "shapeBounds", bbox)?;
    for (name, method, n) in [
        ("SVGPoint", "makePoint", 2),
        ("SVGRect", "makeRectObj", 4),
        ("SVGMatrix", "makeMatrix", 6),
    ] {
        let p = proto(ctx, name)?;
        ctx.set_realm_value_for_host(&ctx.global_this(), name, p);
        let f = ctx.new_native_fn(
            method,
            n,
            Rc::new(move |ctx, _, args| {
                let mut data = [0.; 6];
                for (v, arg) in data.iter_mut().zip(args) {
                    *v = ctx.coerce_number(arg)?;
                }
                make(ctx, name, &data[..n])
            }),
        );
        ctx.member_set(helpers, method, f)?;
    }
    Ok(())
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let geo = proto(ctx, "SVGGeometryElement")?;
    operation(
        ctx,
        &geo,
        "getTotalLength",
        0,
        Rc::new(|ctx, this, _| {
            let (paths, exact) = contours(ctx, &this)?;
            Ok(Num(sample(&paths, exact, None).0))
        }),
    )?;
    operation(
        ctx,
        &geo,
        "getPointAtLength",
        1,
        Rc::new(|ctx, this, args| {
            let distance = ctx.coerce_number(&args[0])?;
            let (paths, exact) = contours(ctx, &this)?;
            let (_, (x, y)) = sample(&paths, exact, Some(distance));
            make(ctx, "SVGPoint", &[x, y])
        }),
    )?;
    for (kind, fields) in [
        ("SVGPoint", "x y"),
        ("SVGRect", "x y width height"),
        ("SVGMatrix", "a b c d e f"),
    ] {
        let p = root(ctx, kind);
        for (i, field) in fields.split_whitespace().enumerate() {
            accessor(
                ctx,
                &p,
                field,
                Rc::new(move |ctx, this, _| {
                    let mut data = ctx.member_get(&this, "__d")?;
                    if matches!(data, Undefined) && kind == "SVGRect" {
                        data = invoke(ctx, &this, "__get", &[])?;
                    }
                    if matches!(data, Undefined) {
                        return Ok(Num(0.));
                    }
                    let v = ctx.member_get(&data, &i.to_string())?;
                    Ok(if matches!(v, Undefined) { Num(0.) } else { v })
                }),
                Some(Rc::new(move |ctx, this, args| {
                    let data = ctx.member_get(&this, "__d")?;
                    if !matches!(data, Undefined) {
                        let n = ctx.coerce_number(&args[0])?;
                        ctx.member_set(&data, &i.to_string(), Num(n))?;
                    }
                    Ok(Undefined)
                })),
            );
        }
    }
    Ok(())
}
