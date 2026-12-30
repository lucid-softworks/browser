//! SVG values keep a traced reference to their owner. Read the current
//! attribute and sample the document clock each time a live value is read.
use super::*;
use matrix::Matrix;
pub(crate) mod items;

fn object(ctx: &mut Ctx, class: &str) -> Js {
    let p = proto(ctx, class)?;
    Ok(ctx.new_object_with_proto(&p))
}
fn bind(ctx: &mut Ctx, obj: &Value, el: &Value, name: &str, animated: bool) -> Js<()> {
    wrappers::hidden(ctx, obj, "__element", el.clone())?;
    wrappers::hidden(ctx, obj, "__attribute", Value::str(name))?;
    wrappers::hidden(ctx, obj, "__animated", Bool(animated))
}
struct Source {
    el: Value,
    name: String,
    raw: String,
    animated: bool,
}
impl Source {
    fn read(ctx: &mut Ctx, obj: &Value) -> Js<Self> {
        let el = ctx.member_get(obj, "__element")?;
        let animated = ctx.member_get(obj, "__animated")?.boolean_value(ctx);
        let name = match ctx.member_get(obj, "__attribute")? {
            Value::Str(s) => s.to_string(),
            _ => String::new(),
        };
        let raw = if matches!(el, Undefined) {
            String::new()
        } else {
            match attr(ctx, &el, &name)? {
                Value::Str(s) if !s.is_empty() => s.to_string(),
                _ => match ctx.member_get(obj, "__default")? {
                    Value::Str(s) => s.to_string(),
                    _ => String::new(),
                },
            }
        };
        Ok(Self {
            el,
            name,
            raw,
            animated,
        })
    }
    fn vector(&self, ctx: &mut Ctx) -> Js<Vec<f64>> {
        let base = animation::vector(&self.raw);
        if self.animated {
            animation::evaluate(ctx, &self.el, &self.name, base, |_, s| {
                Ok(animation::vector(s))
            })
        } else {
            Ok(base)
        }
    }
}
pub(super) fn rect(ctx: &mut Ctx, obj: &Value, i: usize) -> Js {
    let v = Source::read(ctx, obj)?.vector(ctx)?;
    Ok(Num(v.get(i).copied().unwrap_or_default()))
}

/// CSS numbers require a digit after the decimal point, including before
/// an exponent. Rust's floating-point parser alone also accepts NaN and inf.
fn number_token(text: &str) -> Option<f64> {
    if let Some((_, fraction)) = text.split_once('.') {
        if !fraction.starts_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
    }
    text.parse::<f64>().ok().filter(|n| n.is_finite())
}
fn number_pair(text: &str) -> Option<[f64; 2]> {
    let (x, y) = if let Some((x, y)) = text.split_once(',') {
        (x.trim_ascii_end(), y.trim_ascii_start())
    } else {
        let mut parts = text.split_ascii_whitespace();
        let x = parts.next()?;
        let y = parts.next().unwrap_or(x);
        if parts.next().is_some() {
            return None;
        }
        (x, y)
    };
    Some([number_token(x)?, number_token(y)?])
}
fn numbers(text: &str, kind: Property, pair: bool) -> Vec<f64> {
    let text = text.trim_ascii();
    let default = if let Property::Number(n) = kind {
        n
    } else {
        0.
    };
    if pair {
        return number_pair(text).unwrap_or([default; 2]).to_vec();
    }
    if let (Property::Fraction, Some(n)) = (kind, text.strip_suffix('%')) {
        return vec![number_token(n).unwrap_or_default() / 100.];
    }
    vec![number_token(text).unwrap_or(default)]
}
pub(super) fn create(ctx: &mut Ctx, el: &Value, name: &str, kind: Property) -> Js {
    let (outer, inner) = match kind {
        Property::Length(_) => ("SVGAnimatedLength", "SVGLength"),
        Property::Rect => ("SVGAnimatedRect", "SVGRect"),
        Property::Aspect => ("SVGAnimatedPreserveAspectRatio", "SVGPreserveAspectRatio"),
        Property::Transform => ("SVGAnimatedTransformList", "SVGTransformList"),
        Property::Items if name == "rotate" => ("SVGAnimatedNumberList", "SVGNumberList"),
        Property::Items => ("SVGAnimatedLengthList", "SVGLengthList"),
        Property::OrientAngle => ("SVGAnimatedAngle", "SVGAngle"),
        Property::Strings | Property::Points => {
            let points = matches!(kind, Property::Points);
            let obj = object(
                ctx,
                if points {
                    "SVGPointList"
                } else {
                    "SVGStringList"
                },
            )?;
            bind(ctx, &obj, el, if points { "points" } else { name }, false)?;
            return Ok(obj);
        }
        Property::Number(_) | Property::Fraction | Property::OrientType => {
            let orient = matches!(kind, Property::OrientType);
            let pair = name.strip_suffix(['X', 'Y']).filter(|key| {
                matches!(
                    *key,
                    "stdDeviation" | "radius" | "kernelUnitLength" | "baseFrequency"
                )
            });
            let index = usize::from(pair.is_some() && name.ends_with('Y'));
            let attribute = if orient {
                "orient"
            } else {
                pair.unwrap_or(name)
            };
            let paired = pair.is_some();
            let obj = object(
                ctx,
                if orient {
                    "SVGAnimatedEnumeration"
                } else {
                    "SVGAnimatedNumber"
                },
            )?;
            bind(ctx, &obj, el, attribute, false)?;
            for (key, animated) in [("__bget", false), ("__aget", true)] {
                let get = ctx.new_native_fn(
                    key,
                    0,
                    Rc::new(move |ctx, this, _| {
                        let s = Source::read(ctx, &this)?;
                        if orient {
                            return Ok(Num(if auto(&s.raw) { 1. } else { 2. }));
                        }
                        let base = numbers(&s.raw, kind, paired);
                        if !animated {
                            return Ok(Num(base[index]));
                        }
                        let v = animation::evaluate(ctx, &s.el, &s.name, base, |_, raw| {
                            Ok(numbers(raw, kind, paired))
                        })?;
                        Ok(Num(v.get(index).copied().unwrap_or_default()))
                    }),
                );
                wrappers::hidden(ctx, &obj, key, get)?;
            }
            let set = ctx.new_native_fn(
                "set",
                1,
                Rc::new(move |ctx, this, args| {
                    let s = Source::read(ctx, &this)?;
                    let n = ctx.coerce_number(args.first().unwrap_or(&Undefined))?;
                    if !n.is_finite() {
                        return Err(ctx.make_error("TypeError", "Expected a finite SVG number"));
                    }
                    if paired {
                        let mut v = numbers(&s.raw, kind, true);
                        v[index] = n;
                        return write(
                            ctx,
                            &s.el,
                            &s.name,
                            Value::str(format!("{} {}", v[0], v[1])),
                        );
                    }
                    let v = if !orient {
                        Num(n)
                    } else if n == 1. {
                        Value::str("auto")
                    } else if n == 2. {
                        Num(angle(&s.raw).0)
                    } else {
                        return Ok(Undefined);
                    };
                    let text = ctx.coerce_string(&v)?;
                    write(ctx, &s.el, &s.name, Value::Str(text.into()))
                }),
            );
            wrappers::hidden(ctx, &obj, "__bset", set)?;
            return Ok(obj);
        }
        _ => unreachable!(),
    };
    let result = object(ctx, outer)?;
    for (key, animated) in [("__base", false), ("__anim", true)] {
        let obj = object(ctx, inner)?;
        if matches!(kind, Property::Aspect) {
            wrappers::hidden(ctx, &obj, "__align", Num(6.))?;
            wrappers::hidden(ctx, &obj, "__mos", Num(1.))?;
        } else {
            bind(
                ctx,
                &obj,
                el,
                if matches!(kind, Property::OrientAngle) {
                    "orient"
                } else {
                    name
                },
                animated,
            )?;
            if let Property::Length(default) = kind {
                wrappers::hidden(ctx, &obj, "__default", Value::str(default))?;
            }
        }
        wrappers::hidden(ctx, &result, key, obj)?;
    }
    Ok(result)
}
fn auto(raw: &str) -> bool {
    matches!(raw, "auto" | "auto-start-reverse")
}
fn angle(raw: &str) -> (f64, u8) {
    let raw = raw.trim();
    if raw.is_empty() || auto(raw) {
        return (0., 1);
    }
    let n = raw.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let Ok(v) = n.parse::<f64>() else {
        return (0., 0);
    };
    match &raw[n.len()..] {
        "rad" => (v.to_degrees(), 3),
        "grad" => (v * 0.9, 4),
        "" | "deg" => (v, 2),
        _ => (0., 0),
    }
}
const SUFFIX: [&str; 11] = ["", "", "%", "em", "ex", "px", "cm", "mm", "in", "pt", "pc"];
fn scale(u: usize) -> f64 {
    match u {
        3 | 10 => 16.,
        4 => 8.,
        6 => 96. / 2.54,
        7 => 96. / 25.4,
        8 => 96.,
        9 => 96. / 72.,
        _ => 1.,
    }
}
fn stored(ctx: &mut Ctx, obj: &Value, key: &str, default: f64) -> Js<f64> {
    Ok(ctx.member_get(obj, key)?.as_num_opt().unwrap_or(default))
}
fn read(ctx: &mut Ctx, obj: &Value, field: &str, is_angle: bool) -> Js {
    let s = Source::read(ctx, obj)?;
    let (mut px, n, u, text) = if matches!(s.el, Undefined) {
        let n = stored(ctx, obj, "__v", 0.)?;
        let u = stored(ctx, obj, "__unit", 1.)? as usize;
        let text = format!(
            "{}{}",
            ctx.coerce_string(&Num(n))?,
            SUFFIX.get(u).unwrap_or(&"")
        );
        (if is_angle { n } else { n * scale(u) }, n, u, text)
    } else if is_angle {
        let (v, u) = angle(&s.raw);
        (v, v, if s.animated { 2 } else { u as usize }, v.to_string())
    } else {
        // The content attribute retains its source text. A malformed value
        // exposes the property's initial length, including its unit, instead.
        let raw = s.raw.trim_ascii();
        let (v, n, u, suffix) = geometry::length(raw);
        if u != 0 && raw.strip_suffix(suffix).and_then(number_token).is_some() {
            (v, n, u as usize, raw.to_owned())
        } else {
            let fallback = match ctx.member_get(obj, "__default")? {
                Value::Str(s) => s.to_string(),
                _ => "0".into(),
            };
            let (v, n, u, _) = geometry::length(&fallback);
            (v, n, u as usize, fallback)
        }
    };
    if s.animated && (field == "value" || is_angle) {
        let values = animation::evaluate(ctx, &s.el, &s.name, vec![px], |_, v| {
            Ok(if is_angle {
                vec![angle(v).0]
            } else {
                animation::vector(v)
            })
        })?;
        px = values.first().copied().unwrap_or_default();
    }
    Ok(match field {
        "unitType" => Num(u as f64),
        "valueInSpecifiedUnits" if !is_angle => Num(n),
        "valueAsString" if is_angle => Value::Str(ctx.coerce_string(&Num(px))?.into()),
        "valueAsString" => Value::str(text),
        _ => Num(px),
    })
}
fn set(ctx: &mut Ctx, obj: &Value, field: &str, args: &[Value], is_angle: bool) -> Js {
    let s = Source::read(ctx, obj)?;
    if s.animated || ctx.member_get(obj, "__readonly")?.boolean_value(ctx) {
        let ctor = ctx.member_get(&ctx.global_this(), "DOMException")?;
        return Err(ctx.construct_value(
            ctor,
            &[
                Value::str("read-only"),
                Value::str("NoModificationAllowedError"),
            ],
        )?);
    }
    let arg = &args[0];
    if !matches!(s.el, Undefined) {
        if field == "convertToSpecifiedUnits" {
            return Ok(Undefined);
        }
        let text = ctx.coerce_string(args.last().unwrap())?;
        return write(ctx, &s.el, &s.name, Value::Str(text.into()));
    }
    let mut unit = stored(ctx, obj, "__unit", 1.)? as usize;
    let n = match field {
        "valueAsString" if !is_angle => {
            let text = ctx.coerce_string(arg)?;
            let (_, v, u, _) = geometry::length(&text);
            unit = u.max(1) as usize;
            v
        }
        "newValueSpecifiedUnits" => {
            unit = ctx.coerce_number(arg)? as usize;
            ctx.coerce_number(&args[1])?
        }
        "convertToSpecifiedUnits" => {
            if is_angle {
                return Ok(Undefined);
            }
            let pixels = stored(ctx, obj, "__v", 0.)? * scale(unit);
            unit = ctx.coerce_number(arg)? as usize;
            pixels / scale(unit)
        }
        "value" if !is_angle => ctx.coerce_number(arg)? / scale(unit),
        _ => ctx.coerce_number(arg)?,
    };
    wrappers::hidden(ctx, obj, "__unit", Num(unit as f64))?;
    wrappers::hidden(ctx, obj, "__v", Num(n))?;
    items::commit(ctx, obj, None)?;
    Ok(Undefined)
}

pub(super) fn transforms(raw: &str) -> Vec<(String, Vec<f64>)> {
    // A malformed suffix invalidates the complete transform list, including
    // previously parsed functions. Do not update held items until parsing ends.
    let mut out = vec![];
    let mut rest = raw.trim();
    while !rest.is_empty() {
        let Some((name, tail)) = rest.split_once('(') else {
            return vec![];
        };
        let Some((body, tail)) = tail.split_once(')') else {
            return vec![];
        };
        let name = name.trim_end();
        if body.split(',').any(|part| part.trim().is_empty()) {
            return vec![];
        }
        let Some(values) = body
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .map(number_token)
            .collect::<Option<Vec<_>>>()
        else {
            return vec![];
        };
        if !matches!(
            (name, values.len()),
            ("matrix", 6)
                | ("translate" | "scale", 1 | 2)
                | ("rotate", 1 | 3)
                | ("skewX" | "skewY", 1)
        ) {
            return vec![];
        }
        out.push((name.to_ascii_lowercase(), values));
        rest = tail.trim_start();
        if let Some(tail) = rest.strip_prefix(',') {
            rest = tail.trim_start();
            if rest.is_empty() {
                return vec![];
            }
        }
    }
    out
}
fn list(ctx: &mut Ctx, obj: Value, class: &str, op: &str, args: &[Value]) -> Js {
    let source = Source::read(ctx, &obj)?;
    let mut strings = Vec::new();
    let mut transforms_list = Vec::new();
    let mut numbers = Vec::new();
    let base = (!source.animated && class != "SVGStringList" && matches!(op, "getItem" | "length"))
        .then(|| items::Values::parse(&source.name, &source.raw));
    let len = match (&base, class) {
        (Some(values), _) => values.len(),
        (_, "SVGStringList") => {
            strings = source
                .raw
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect();
            strings.len()
        }
        (_, "SVGTransformList") => {
            transforms_list = transforms(&source.raw);
            if source.animated {
                let mut extra = vec![];
                for sample in animation::samples(ctx, &source.el, &source.name)?
                    .into_iter()
                    .filter(|s| s.transform)
                {
                    if let Some((v, add)) =
                        sample.contribution(&[0.], |s| Ok(animation::vector(s)))?
                    {
                        if !add {
                            transforms_list.clear()
                        }
                        let ty = sample
                            .attrs
                            .get("type")
                            .cloned()
                            .unwrap_or_else(|| "translate".into());
                        extra.push((ty.to_ascii_lowercase(), v));
                    }
                }
                transforms_list.extend(extra);
            }
            transforms_list.len()
        }
        _ => {
            numbers = source.vector(ctx)?;
            if class == "SVGPointList" {
                numbers.len() / 2
            } else {
                numbers.len()
            }
        }
    };
    let arg = args.first().unwrap_or(&Undefined);
    let pos = match op {
        "getItem" | "removeItem" => ctx.coerce_number(arg)?,
        "replaceItem" | "insertItemBefore" => ctx.coerce_number(&args[1])?,
        _ => 0.,
    };
    let i = pos as usize;
    if matches!(op, "getItem" | "removeItem" | "replaceItem") && (pos < 0. || i >= len) {
        let ctor = ctx.member_get(&ctx.global_this(), "DOMException")?;
        return Err(
            ctx.construct_value(ctor, &[Value::str("index"), Value::str("IndexSizeError")])?
        );
    }
    if op == "length" {
        return Ok(Num(len as f64));
    }
    if op == "consolidate" {
        if len == 0 {
            return Ok(Null);
        }
        let m = transforms_list
            .iter()
            .fold(Matrix::IDENTITY, |m, (kind, v)| {
                m.product(Matrix::transform(kind, v).0)
            });
        return matrix::make(ctx, "matrix", &m.0);
    }
    if class == "SVGStringList" {
        let mut result = arg.clone();
        match op {
            "getItem" => return Ok(Value::str(&strings[i])),
            "clear" => {
                strings.clear();
                result = Undefined
            }
            "removeItem" => result = Value::str(strings.remove(i)),
            _ => {
                let text = ctx.coerce_string(arg)?.to_string();
                match op {
                    "initialize" => strings = vec![text],
                    "appendItem" => strings.push(text),
                    "insertItemBefore" => strings.insert(i.min(len), text),
                    "replaceItem" => strings[i] = text,
                    _ => unreachable!(),
                }
            }
        }
        write(ctx, &source.el, &source.name, Value::str(strings.join(" ")))?;
        return Ok(result);
    }
    if op == "clear" && !source.animated {
        write(ctx, &source.el, &source.name, Value::str(""))?;
        items::changed(ctx, &source.el, &source.name)?;
        return Ok(Undefined);
    }
    if !matches!(op, "getItem" | "removeItem") {
        return Ok(arg.clone());
    }
    if let Some(values) = base {
        return items::get(ctx, &obj, &source.name, &values, i);
    }
    match class {
        "SVGPointList" => geometry::make(ctx, "SVGPoint", &numbers[i * 2..i * 2 + 2]),
        "SVGTransformList" => matrix::make(ctx, &transforms_list[i].0, &transforms_list[i].1),
        _ => {
            let number = class == "SVGNumberList";
            let item = object(ctx, if number { "SVGNumber" } else { "SVGLength" })?;
            wrappers::hidden(ctx, &item, "__v", Num(numbers[i]))?;
            if !number {
                wrappers::hidden(ctx, &item, "__readonly", Bool(true))?;
            }
            Ok(item)
        }
    }
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let svg = proto(ctx, "SVGSVGElement")?;
    for (method, class) in [
        ("createSVGNumber", "SVGNumber"),
        ("createSVGLength", "SVGLength"),
        ("createSVGAngle", "SVGAngle"),
    ] {
        operation(
            ctx,
            &svg,
            method,
            0,
            Rc::new(move |ctx, _, _| object(ctx, class)),
        )?;
    }
    for (class, is_angle) in [("SVGLength", false), ("SVGAngle", true)] {
        let p = proto(ctx, class)?;
        for key in [
            "unitType",
            "value",
            "valueInSpecifiedUnits",
            "valueAsString",
        ] {
            let setter: Rc<Callback> =
                Rc::new(move |ctx, obj, args| set(ctx, &obj, key, args, is_angle));
            accessor(
                ctx,
                &p,
                key,
                Rc::new(move |ctx, obj, _| read(ctx, &obj, key, is_angle)),
                (key != "unitType").then_some(setter),
            );
        }
        for (name, n) in [
            ("newValueSpecifiedUnits", 2),
            ("convertToSpecifiedUnits", 1),
        ] {
            operation(
                ctx,
                &p,
                name,
                n,
                Rc::new(move |ctx, obj, args| set(ctx, &obj, name, args, is_angle)),
            )?;
        }
    }
    for (class, key, slot) in [
        ("SVGNumber", "value", "__v"),
        ("SVGPreserveAspectRatio", "align", "__align"),
        ("SVGPreserveAspectRatio", "meetOrSlice", "__mos"),
    ] {
        let p = proto(ctx, class)?;
        accessor(
            ctx,
            &p,
            key,
            Rc::new(move |ctx, obj, _| Ok(Num(stored(ctx, &obj, slot, 0.)?))),
            Some(Rc::new(move |ctx, obj, args| {
                let n = ctx.coerce_number(&args[0])?;
                wrappers::hidden(
                    ctx,
                    &obj,
                    slot,
                    Num(if key == "value" { n } else { n.trunc() }),
                )?;
                if key == "value" {
                    items::commit(ctx, &obj, None)?;
                }
                Ok(Undefined)
            })),
        );
    }
    for class in [
        "SVGLengthList",
        "SVGNumberList",
        "SVGStringList",
        "SVGPointList",
        "SVGTransformList",
    ] {
        let p = proto(ctx, class)?;
        for prop in ["numberOfItems", "length"] {
            accessor(
                ctx,
                &p,
                prop,
                Rc::new(move |ctx, obj, _| list(ctx, obj, class, "length", &[])),
                None,
            );
        }
        for (method, n) in [
            ("getItem", 1),
            ("clear", 0),
            ("initialize", 1),
            ("appendItem", 1),
            ("insertItemBefore", 2),
            ("removeItem", 1),
            ("replaceItem", 2),
            ("consolidate", 0),
        ] {
            if method == "consolidate" && class != "SVGTransformList" {
                continue;
            }
            operation(
                ctx,
                &p,
                method,
                n,
                Rc::new(move |ctx, obj, args| list(ctx, obj, class, method, args)),
            )?;
        }
    }
    for class in ["SVGTransformList", "SVGSVGElement"] {
        let p = proto(ctx, class)?;
        operation(
            ctx,
            &p,
            "createSVGTransformFromMatrix",
            0,
            Rc::new(|ctx, _, args| {
                let m = Matrix::read(ctx, args.first().unwrap_or(&Undefined))?;
                matrix::make(ctx, "matrix", &m.0)
            }),
        )?;
    }
    Ok(())
}
