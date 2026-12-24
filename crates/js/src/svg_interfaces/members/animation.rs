//! SMIL clock parsing, sampling and animation targeting. The time is local
//! to the document, so paused SVGs in different realms are independent.
use super::*;
use std::cell::Cell;

#[derive(Default)]
struct Clock {
    time: Cell<f64>,
    paused: Cell<bool>,
}
fn clock(ctx: &Ctx) -> Rc<Clock> {
    ctx.realm_resource_for_host(&ctx.global_this())
        .expect("SVG clock")
}

fn seconds(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if s == "indefinite" {
        return Some(f64::INFINITY);
    }
    if s.contains(':') {
        let mut parts = s.split(':').rev();
        let sec = parts.next()?;
        let min = parts.next()?;
        let hour = parts.next();
        if parts.next().is_some()
            || sec.split('.').next()?.len() != 2
            || hour.is_some() && min.len() != 2
        {
            return None;
        }
        let h = hour.unwrap_or("0").parse::<u32>().ok()?;
        let m = min.parse::<u32>().ok()?;
        let sec = sec.parse::<f64>().ok()?;
        return (sec.is_finite() && sec >= 0.).then_some(h as f64 * 3600. + m as f64 * 60. + sec);
    }
    for (suffix, factor) in [
        ("ms", 0.001),
        ("min", 60.),
        ("h", 3600.),
        ("s", 1.),
        ("", 1.),
    ] {
        if let Some(v) = s.strip_suffix(suffix) {
            if !v.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                return None;
            }
            return Some(v.parse::<f64>().ok()? * factor);
        }
    }
    None
}
fn begin(attrs: &dom::AttrMap) -> f64 {
    attrs
        .get("begin")
        .and_then(|s| s.split(';').next())
        .and_then(seconds)
        .unwrap_or_default()
}
fn timing(attrs: &dom::AttrMap, t: f64) -> Option<(f64, f64)> {
    let local = t - begin(attrs);
    if local < 0. {
        return None;
    }
    let dur = attrs
        .get("dur")
        .and_then(|s| seconds(s))
        .filter(|d| *d > 0.)
        .unwrap_or(f64::INFINITY);
    let repeats = match attrs.get("repeatCount").map(String::as_str) {
        Some("indefinite") => f64::INFINITY,
        Some(s) => s.parse::<f64>().ok().filter(|n| *n > 0.).unwrap_or(1.),
        None => 1.,
    };
    let active = (dur * repeats).min(
        attrs
            .get("repeatDur")
            .and_then(|s| seconds(s))
            .unwrap_or(f64::INFINITY),
    );
    let simple = if dur.is_infinite() { active } else { dur };
    if local >= active && attrs.get("fill").is_none_or(|s| s != "freeze") {
        return None;
    }
    if !simple.is_finite() || simple <= 0. {
        return Some((0., 0.));
    }
    let position = local.min(active) / simple;
    let iteration = position.floor();
    if local >= active && position.fract().abs() < 1e-9 && iteration > 0. {
        return Some((1., iteration - 1.));
    }
    Some((position.fract(), iteration))
}

fn ease(x: f64, controls: &[f64]) -> f64 {
    let [x1, y1, x2, y2] = *controls else {
        return x;
    };
    fn curve(t: f64, a: f64, b: f64) -> f64 {
        let u = 1. - t;
        3. * u * u * t * a + 3. * u * t * t * b + t * t * t
    }
    let (mut lo, mut hi, mut t) = (0., 1., x);
    for _ in 0..40 {
        let v = curve(t, x1, x2);
        if (v - x).abs() < 1e-7 {
            break;
        }
        if v < x {
            lo = t
        } else {
            hi = t
        }
        t = (lo + hi) * 0.5;
    }
    curve(t, y1, y2)
}
fn component(v: &[f64], i: usize) -> f64 {
    v.get(i).copied().unwrap_or_default()
}
fn tokens(s: &str) -> impl Iterator<Item = &str> {
    s.split(';').map(str::trim).filter(|s| !s.is_empty())
}
fn vector(s: &str) -> Vec<f64> {
    s.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(|s| geometry::length(s).0)
        .collect()
}
fn interpolate(attrs: &dom::AttrMap, values: &[Vec<f64>], fraction: f64) -> Vec<f64> {
    let n = values.len();
    if n == 1 {
        return values[0].clone();
    }
    let mode = attrs.get("calcMode").map_or("linear", String::as_str);
    let mut times = attrs
        .get("keyTimes")
        .map(|s| {
            tokens(s)
                .filter_map(|v| v.parse::<f64>().ok())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if mode == "discrete" {
        let i = if times.len() == n {
            times
                .iter()
                .take_while(|&&t| t <= fraction)
                .count()
                .saturating_sub(1)
        } else {
            ((fraction * n as f64) as usize).min(n - 1)
        };
        return values[i].clone();
    }
    if times.len() != n {
        if mode == "paced" {
            times = vec![0.];
            let mut sum = 0.;
            for pair in values.windows(2) {
                let (a, b) = (&pair[0], &pair[1]);
                sum += (0..a.len().max(b.len()))
                    .map(|i| (component(a, i) - component(b, i)).powi(2))
                    .sum::<f64>()
                    .sqrt();
                times.push(sum);
            }
            if sum > 0. {
                for t in &mut times {
                    *t /= sum;
                }
            }
        } else {
            times = (0..n).map(|i| i as f64 / (n - 1) as f64).collect();
        }
    }
    let i = times
        .windows(2)
        .position(|ts| fraction <= ts[1])
        .unwrap_or(n - 2);
    let span = times[i + 1] - times[i];
    let mut p = if span > 0. {
        ((fraction - times[i]) / span).clamp(0., 1.)
    } else {
        0.
    };
    if mode == "spline" {
        if let Some(s) = attrs.get("keySplines").and_then(|s| tokens(s).nth(i)) {
            p = ease(p, &vector(s));
        }
    }
    let (a, b) = (&values[i], &values[i + 1]);
    (0..a.len().max(b.len()))
        .map(|i| component(a, i) * (1. - p) + component(b, i) * p)
        .collect()
}

fn collect(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let [el, Value::Str(name), ..] = args else {
        return Ok(ctx.make_array(vec![]));
    };
    let number = ctx.member_get(el, "__node")?;
    let Some(target) = wrappers::node_id(ctx, &number) else {
        return Ok(ctx.make_array(vec![]));
    };
    // Resolve only matching wrappers, and release the DOM borrow before
    // entering Lumen. Wrapper construction can call back into the host.
    let ids = {
        let state = host_state(ctx);
        let doc = state.doc.borrow();
        let dom::NodeData::Element(element) = &doc.get(target).data else {
            return Ok(ctx.make_array(vec![]));
        };
        let id = element.id().unwrap_or_default();
        let mut stack = vec![doc.root()];
        let mut ids = Vec::new();
        while let Some(node) = stack.pop() {
            let n = doc.get(node);
            stack.extend(n.children.iter().rev().copied());
            let dom::NodeData::Element(e) = &n.data else {
                continue;
            };
            if e.attrs.get("attributeName").is_none_or(|v| v != &**name) {
                continue;
            }
            if !matches!(
                e.tag.to_ascii_lowercase().as_str(),
                "animate" | "set" | "animatecolor" | "animatetransform" | "animatemotion"
            ) {
                continue;
            }
            let href = e
                .attrs
                .get("href")
                .or_else(|| e.attrs.get("xlink:href"))
                .and_then(|s| s.strip_prefix('#'));
            if href.map_or(n.parent == Some(target), |v| v == id) {
                ids.push(node);
            }
        }
        ids
    };
    let mut out = Vec::new();
    for id in ids {
        out.push(ctx.invoke(root(ctx, "svg.nodeFor"), Undefined, &[Num(id.0 as f64)])?);
    }
    Ok(ctx.make_array(out))
}
fn attributes(ctx: &mut Ctx, obj: &Value) -> Js<(bool, dom::AttrMap)> {
    let n = ctx.member_get(obj, "__node")?;
    if let Some(id) = wrappers::node_id(ctx, &n) {
        if let dom::NodeData::Element(e) = &host_state(ctx).doc.borrow().get(id).data {
            return Ok((e.tag.eq_ignore_ascii_case("set"), e.attrs.clone()));
        }
    }
    Err(ctx.make_error("TypeError", "Expected SVG animation"))
}
fn read_vector(ctx: &mut Ctx, array: &Value) -> Js<Vec<f64>> {
    let n = ctx
        .member_get(array, "length")?
        .as_num_opt()
        .unwrap_or_default() as usize;
    let mut out = Vec::new();
    for i in 0..n {
        let v = ctx.member_get(array, &i.to_string())?;
        out.push(ctx.coerce_number(&v)?);
    }
    Ok(out)
}
fn array(ctx: &mut Ctx, v: Vec<f64>) -> Value {
    ctx.make_array(v.into_iter().map(Num).collect())
}
fn contribution(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let [el, Num(t), base, ..] = args else {
        return Ok(Null);
    };
    let (set, attrs) = attributes(ctx, el)?;
    let Some((fraction, iteration)) = timing(&attrs, *t) else {
        return Ok(Null);
    };
    let get = |name: &str| attrs.get(name).map(String::as_str);
    let mut additive = get("additive") == Some("sum");
    let mut parse = |s: &str| -> Js<Vec<f64>> {
        if let Some(f) = args.get(3).filter(|f| f.is_callable()) {
            let v = ctx.invoke(f.clone(), Undefined, &[Value::str(s)])?;
            read_vector(ctx, &v)
        } else {
            Ok(vector(s))
        }
    };
    let values = if set {
        vec![parse(get("to").or_else(|| get("values")).unwrap_or("0"))?]
    } else if let Some(s) = get("values") {
        tokens(s).map(&mut parse).collect::<Js<Vec<_>>>()?
    } else {
        match (get("from"), get("to"), get("by")) {
            (Some(a), Some(b), _) => vec![parse(a)?, parse(b)?],
            (Some(a), None, Some(by)) => {
                let start = parse(a)?;
                let delta = parse(by)?;
                let end = start
                    .iter()
                    .enumerate()
                    .map(|(i, x)| x + component(&delta, i))
                    .collect();
                vec![start, end]
            }
            (None, _, Some(s)) => {
                additive = true;
                let by = parse(s)?;
                vec![vec![0.; by.len()], by]
            }
            (None, Some(s), None) => {
                let end = parse(s)?;
                vec![read_vector(ctx, base)?, end]
            }
            (Some(s), None, None) => vec![parse(s)?],
            _ => return Ok(Null),
        }
    };
    let Some(last) = values.last() else {
        return Ok(Null);
    };
    let mut value = interpolate(&attrs, &values, fraction);
    if get("accumulate") == Some("sum") && iteration > 0. {
        for (x, y) in value.iter_mut().zip(last) {
            *x += iteration * y;
        }
    }
    let obj = ctx.new_object_with_proto(&Null);
    let value = array(ctx, value);
    ctx.member_set(&obj, "value", value)?;
    ctx.member_set(&obj, "additive", Bool(additive))?;
    Ok(obj)
}

pub(super) fn prepare(ctx: &mut Ctx, helpers: &Value) -> Js<()> {
    ctx.set_realm_resource_for_host(&ctx.global_this(), Rc::new(Clock::default()));
    let now = ctx.new_native_fn(
        "currentTime",
        0,
        Rc::new(|ctx, _, _| Ok(Num(clock(ctx).time.get()))),
    );
    ctx.member_set(helpers, "currentTime", now)?;
    let vec_parse = ctx.new_native_fn(
        "vecParse",
        1,
        Rc::new(|ctx, _, args| {
            let s = ctx.coerce_string(args.first().unwrap_or(&Undefined))?;
            Ok(array(ctx, vector(&s)))
        }),
    );
    ctx.member_set(helpers, "vecParse", vec_parse)?;
    let sample = ctx.new_native_fn(
        "animTiming",
        2,
        Rc::new(|ctx, _, args| {
            let [el, Num(t), ..] = args else {
                return Ok(Null);
            };
            let (_, attrs) = attributes(ctx, el)?;
            let Some((f, i)) = timing(&attrs, *t) else {
                return Ok(Null);
            };
            let result = ctx.new_object_with_proto(&Null);
            ctx.member_set(&result, "fraction", Num(f))?;
            ctx.member_set(&result, "iteration", Num(i))?;
            Ok(result)
        }),
    );
    ctx.member_set(helpers, "animTiming", sample)?;
    for (name, n, f) in [
        (
            "animContribution",
            4,
            contribution as fn(&mut Ctx, Value, &[Value]) -> Js,
        ),
        ("collectAnimations", 2, collect),
    ] {
        let function = ctx.new_native_fn(name, n, Rc::new(f));
        ctx.member_set(helpers, name, function)?;
    }
    Ok(())
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let p = proto(ctx, "SVGSVGElement")?;
    let anim = proto(ctx, "SVGAnimationElement")?;
    for obj in [&p, &anim] {
        operation(
            ctx,
            obj,
            "getCurrentTime",
            0,
            Rc::new(|ctx, _, _| Ok(Num(clock(ctx).time.get()))),
        )?;
    }
    for (name, paused) in [("pauseAnimations", true), ("unpauseAnimations", false)] {
        operation(
            ctx,
            &p,
            name,
            0,
            Rc::new(move |ctx, _, _| {
                clock(ctx).paused.set(paused);
                Ok(Undefined)
            }),
        )?;
    }
    operation(
        ctx,
        &p,
        "animationsPaused",
        0,
        Rc::new(|ctx, _, _| Ok(Bool(clock(ctx).paused.get()))),
    )?;
    operation(
        ctx,
        &p,
        "setCurrentTime",
        1,
        Rc::new(|ctx, _, args| {
            let n = ctx.coerce_number(&args[0])?;
            clock(ctx).time.set(if n.is_finite() { n } else { 0. });
            Ok(Undefined)
        }),
    )?;
    operation(
        ctx,
        &anim,
        "getStartTime",
        0,
        Rc::new(|ctx, this, _| Ok(Num(begin(&attributes(ctx, &this)?.1)))),
    )?;
    operation(
        ctx,
        &anim,
        "getSimpleDuration",
        0,
        Rc::new(|ctx, this, _| {
            if let Some(d) = attributes(ctx, &this)?
                .1
                .get("dur")
                .and_then(|s| seconds(s))
            {
                return Ok(Num(d));
            }
            let e = ctx.member_get(&ctx.global_this(), "DOMException")?;
            Err(ctx.construct_value(
                e,
                &[
                    Value::str("no simple duration"),
                    Value::str("NotSupportedError"),
                ],
            )?)
        }),
    )
}
