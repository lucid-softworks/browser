//! Unflattened path commands and SMIL path interpolation.
use super::*;
use layout::svg::geometry::{path_segments as parse, PathSegment};
type Path = Vec<PathSegment>;

fn absolute(mut path: Path) -> Path {
    let mut point = [0., 0.];
    let mut start = point;
    for s in &mut path {
        let relative = s.command.is_ascii_lowercase();
        s.command = s.command.to_ascii_uppercase();
        let v = &mut s.values;
        match s.command {
            b'Z' => point = start,
            b'H' | b'V' => {
                let axis = usize::from(s.command == b'V');
                if relative {
                    v[0] += point[axis]
                }
                point[axis] = v[0];
            }
            _ => {
                // Arc radii, rotation and flags are independent of the origin.
                let coords = if s.command == b'A' {
                    &mut v[5..]
                } else {
                    &mut v[..]
                };
                for xy in coords.as_chunks_mut::<2>().0 {
                    if relative {
                        xy[0] += point[0];
                        xy[1] += point[1];
                    }
                }
                point = [v[v.len() - 2], v[v.len() - 1]];
                if s.command == b'M' {
                    start = point
                }
            }
        }
    }
    path
}
fn combine(mut a: Path, b: Path, t: f64, add: bool) -> Path {
    if a.len() != b.len() || a.iter().zip(&b).any(|(x, y)| x.command != y.command) {
        return if add || t < 0.5 { a } else { b };
    }
    for (left, right) in a.iter_mut().zip(b) {
        for (x, y) in left.values.iter_mut().zip(right.values) {
            *x += t * if add { y } else { y - *x };
        }
    }
    a
}

fn animated(ctx: &mut Ctx, el: &Value, base: Path) -> Js<Path> {
    let mut result = base.clone();
    for animation::Sample {
        set,
        attrs,
        fraction: t,
        ..
    } in animation::samples(ctx, el, "d")?
    {
        let get = |key: &str| attrs.get(key).map(String::as_str);
        let discrete = set || get("calcMode") == Some("discrete");
        let from = || get("from").map(parse).unwrap_or_else(|| base.clone());
        if let Some(raw) = get("values") {
            let values: Vec<_> = raw
                .split(';')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .collect();
            let n = values.len();
            if n == 0 {
                continue;
            }
            if n == 1 || discrete {
                result = parse(values[((t * n as f64) as usize).min(n - 1)]);
            } else {
                let position = t * (n - 1) as f64;
                let i = (position as usize).min(n - 2);
                result = combine(
                    parse(values[i]),
                    parse(values[i + 1]),
                    position - i as f64,
                    false,
                );
            }
        } else if let Some(delta) = get("by") {
            result = combine(from(), parse(delta), t, true);
        } else if let Some(to) = get("to") {
            let a = absolute(from());
            let b = absolute(parse(to));
            result = if set || (discrete && t >= 1.) {
                b
            } else if discrete {
                a
            } else {
                combine(a, b, t, false)
            };
        } else if let Some(start) = get("from") {
            result = parse(start);
        }
    }
    Ok(result)
}

fn fields(cmd: u8) -> &'static [&'static str] {
    match cmd.to_ascii_uppercase() {
        b'M' | b'L' | b'T' => &["x", "y"],
        b'C' => &["x1", "y1", "x2", "y2", "x", "y"],
        b'Q' => &["x1", "y1", "x", "y"],
        b'S' => &["x2", "y2", "x", "y"],
        b'A' => &["r1", "r2", "angle", "largeArcFlag", "sweepFlag", "x", "y"],
        b'H' => &["x"],
        b'V' => &["y"],
        _ => &[],
    }
}
fn read(ctx: &mut Ctx, el: &Value, name: &str) -> Js {
    let mut path = match attr(ctx, el, "d")? {
        Value::Str(s) => parse(&s),
        _ => vec![],
    };
    if name == "animatedPathSegList" {
        path = animated(ctx, el, path)?;
    }
    let mut out = Vec::with_capacity(path.len());
    for seg in path {
        let obj = Value::Obj(ctx.new_object());
        let letter = Value::str((seg.command as char).to_string());
        if name == "getPathData" {
            ctx.member_set(&obj, "type", letter)?;
            let values = ctx.make_array(seg.values.into_iter().map(Num).collect());
            ctx.member_set(&obj, "values", values)?;
        } else {
            ctx.member_set(&obj, "pathSegTypeAsLetter", letter)?;
            for (key, v) in fields(seg.command).iter().zip(seg.values) {
                ctx.member_set(&obj, key, Num(v))?;
            }
        }
        out.push(obj)
    }
    Ok(ctx.make_array(out))
}
fn set(ctx: &mut Ctx, el: Value, args: &[Value]) -> Js {
    let list = &args[0];
    let mut data = String::new();
    if !matches!(list, Null | Undefined) {
        let len = ctx
            .member_get(list, "length")?
            .as_num_opt()
            .unwrap_or_default() as usize;
        for i in 0..len {
            let seg = ctx.member_get(list, &i.to_string())?;
            let letter = ctx.member_get(&seg, "type")?;
            if i > 0 {
                data.push(' ')
            }
            data.push_str(&ctx.coerce_string(&letter)?);
            let values = ctx.member_get(&seg, "values")?;
            if !matches!(values, Null | Undefined) {
                let joined = invoke(ctx, &values, "join", &[Value::str(" ")])?;
                let coords = ctx.coerce_string(&joined)?;
                if !coords.is_empty() {
                    data.push(' ');
                    data.push_str(&coords);
                }
            }
        }
    }
    write(ctx, &el, "d", Value::str(data))?;
    Ok(Undefined)
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let p = proto(ctx, "SVGPathElement")?;
    operation(
        ctx,
        &p,
        "getPathData",
        0,
        Rc::new(|ctx, el, _| read(ctx, &el, "getPathData")),
    )?;
    operation(ctx, &p, "setPathData", 1, Rc::new(set))?;
    for name in ["pathSegList", "animatedPathSegList"] {
        accessor(
            ctx,
            &p,
            name,
            Rc::new(move |ctx, el, _| read(ctx, &el, name)),
            None,
        );
    }
    Ok(())
}
