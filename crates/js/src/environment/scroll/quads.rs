//! GeometryUtils shares the client-rectangle path, including fragment order
//! and scroll translations. Document coordinates are viewport coordinates.
use super::*;

const CORNERS: [&str; 4] = ["p1", "p2", "p3", "p4"];
fn field(ctx: &mut Ctx, obj: &Value, name: &str, default: f64) -> Js<f64> {
    if obj.as_obj().is_none() {
        return Ok(default);
    }
    match ctx.member_get(obj, name)? {
        Undefined => Ok(default),
        v => ctx.coerce_number(&v),
    }
}
fn point(ctx: &mut Ctx, obj: &Value, (dx, dy): (f64, f64)) -> Js {
    let x = field(ctx, obj, "x", 0.)? + dx;
    let y = field(ctx, obj, "y", 0.)? + dy;
    let z = field(ctx, obj, "z", 0.)?;
    let w = field(ctx, obj, "w", 1.)?;
    let ctor = global(ctx, "DOMPoint")?;
    ctx.construct_value(ctor, &[Num(x), Num(y), Num(z), Num(w)])
}
fn quad(ctx: &mut Ctx, input: &Value, offset: (f64, f64), is_rect: bool) -> Js {
    let proto = prototype(ctx, "DOMQuad")?;
    let out = ctx.new_object_with_proto(&proto);
    if is_rect {
        let l = field(ctx, input, "x", 0.)? + offset.0;
        let t = field(ctx, input, "y", 0.)? + offset.1;
        let r = l + field(ctx, input, "width", 0.)?;
        let b = t + field(ctx, input, "height", 0.)?;
        for (k, xy) in CORNERS.into_iter().zip([(l, t), (r, t), (r, b), (l, b)]) {
            let p = point(ctx, &Undefined, xy)?;
            ctx.member_set(&out, k, p)?;
        }
    } else {
        for k in CORNERS {
            let source = ctx.member_get(input, k)?;
            let p = point(ctx, &source, offset)?;
            ctx.member_set(&out, k, p)?;
        }
    }
    Ok(out)
}
fn bounds(ctx: &mut Ctx, obj: Value, _: &[Value]) -> Js {
    let mut l = f64::INFINITY;
    let mut t = l;
    let mut r = -l;
    let mut b = -t;
    for k in CORNERS {
        let p = ctx.member_get(&obj, k)?;
        let x = number(ctx, &p, "x")?;
        let y = number(ctx, &p, "y")?;
        l = l.min(x);
        t = t.min(y);
        r = r.max(x);
        b = b.max(y);
    }
    points::rect(ctx, l, t, r - l, b - t)
}
fn origin(ctx: &mut Ctx, node: &Value) -> Js<(f64, f64)> {
    if node.as_obj().is_none() || metric(ctx, node, "nodeType") == 9. {
        return Ok((0., 0.));
    }
    let r = rect(ctx, node.clone(), "getBoundingClientRect", &[])?;
    Ok((number(ctx, &r, "left")?, number(ctx, &r, "top")?))
}
fn boxes(ctx: &mut Ctx, el: Value, args: &[Value]) -> Js {
    let options = arg(args, 0);
    let relative = if options.as_obj().is_some() {
        ctx.member_get(options, "relativeTo")?
    } else {
        Undefined
    };
    let (x, y) = origin(ctx, &relative)?;
    let mut inset = [0.; 4];
    if options.as_obj().is_some() {
        let kind = ctx.member_get(options, "box")?;
        if !matches!(kind, Undefined) {
            let kind = ctx.coerce_string(&kind)?;
            match &*kind {
                "border" => {}
                "margin" | "padding" | "content" => {
                    let style = style(ctx, &el)?;
                    let mut px = |property: String| {
                        css(ctx, &style, &property)
                            .trim_end_matches("px")
                            .parse::<f64>()
                            .unwrap_or(0.)
                    };
                    for (edge, side) in inset.iter_mut().zip(["left", "top", "right", "bottom"]) {
                        *edge = if &*kind == "margin" {
                            -px(format!("margin-{side}"))
                        } else {
                            px(format!("border-{side}-width"))
                        };
                        if &*kind == "content" {
                            *edge += px(format!("padding-{side}"));
                        }
                    }
                }
                _ => return Err(ctx.make_error("TypeError", "Invalid CSS box type")),
            }
        }
    }
    let rects = rect(ctx, el, "getClientRects", &[])?;
    let mut out = vec![];
    for mut r in items(ctx, &rects)? {
        if inset != [0.; 4] {
            let [l, t, right, bottom] = inset;
            let left = number(ctx, &r, "x")? + l;
            let top = number(ctx, &r, "y")? + t;
            let w = number(ctx, &r, "width")? - l - right;
            let h = number(ctx, &r, "height")? - t - bottom;
            r = points::rect(ctx, left, top, w, h)?;
        }
        out.push(quad(ctx, &r, (-x, -y), true)?);
    }
    Ok(ctx.make_array(out))
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let ctor = constructor(ctx, "DOMQuad", 0, |ctx, obj, args| {
        for (i, k) in CORNERS.into_iter().enumerate() {
            let p = point(ctx, arg(args, i), (0., 0.))?;
            ctx.member_set(obj, k, p)?;
        }
        Ok(Undefined)
    })?;
    let g = ctx.global_this();
    ctx.member_set(&g, "DOMQuad", ctor)?;
    let proto = prototype(ctx, "DOMQuad")?;
    let f = ctx.new_native_fn("getBounds", 0, Rc::new(bounds));
    hidden(ctx, &proto, "getBounds", f)?;
    for name in ["Document", "Element", "Text"] {
        let proto = prototype(ctx, name)?;
        let f = ctx.new_native_fn("getBoxQuads", 0, Rc::new(boxes));
        hidden(ctx, &proto, "getBoxQuads", f)?;
        for op in [
            "convertPointFromNode",
            "convertRectFromNode",
            "convertQuadFromNode",
        ] {
            let f = ctx.new_native_fn(
                op,
                2,
                Rc::new(move |ctx, obj, args| {
                    let (sx, sy) = origin(ctx, arg(args, 1))?;
                    let (dx, dy) = origin(ctx, &obj)?;
                    let delta = (sx - dx, sy - dy);
                    if op == "convertPointFromNode" {
                        point(ctx, arg(args, 0), delta)
                    } else {
                        quad(ctx, arg(args, 0), delta, op == "convertRectFromNode")
                    }
                }),
            );
            hidden(ctx, &proto, op, f)?;
        }
    }
    Ok(())
}
