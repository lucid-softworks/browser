//! Construct and serialize Typed OM values independently of property parsing.
use super::*;

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let classes = wrappers::Interfaces::new(ctx)?;
    for (name, parent) in [
        ("CSSNumericValue", Some("CSSStyleValue")),
        ("CSSMathValue", Some("CSSNumericValue")),
        ("CSSTransformComponent", None),
    ] {
        classes.install(ctx, name, parent, true)?;
    }
    for (name, base, arity) in [
        ("CSSKeywordValue", Some("CSSStyleValue"), 1),
        ("CSSUnitValue", Some("CSSNumericValue"), 2),
        ("CSSMathSum", Some("CSSMathValue"), 0),
        ("CSSUnparsedValue", Some("CSSStyleValue"), 1),
        ("CSSVariableReferenceValue", None, 1),
        ("CSSTransformValue", Some("CSSStyleValue"), 1),
        ("CSSTranslate", Some("CSSTransformComponent"), 2),
        ("CSSScale", Some("CSSTransformComponent"), 2),
        ("CSSRotate", Some("CSSTransformComponent"), 1),
        ("CSSSkew", Some("CSSTransformComponent"), 2),
        ("CSSSkewX", Some("CSSTransformComponent"), 1),
        ("CSSSkewY", Some("CSSTransformComponent"), 1),
        ("CSSPerspective", Some("CSSTransformComponent"), 1),
        ("CSSMatrixComponent", Some("CSSTransformComponent"), 1),
    ] {
        let ctor = constructor(ctx, name, arity, move |ctx, obj, args| {
            if args.len() < arity {
                return Err(ctx.make_error("TypeError", "Not enough arguments"));
            }
            init(ctx, obj, name, args)?;
            Ok(obj.clone())
        })?;
        hidden(ctx, &ctx.global_this(), name, ctor)?;
        classes.install(ctx, name, base, false)?;
        let proto = prototype(ctx, name)?;
        let f = ctx.new_native_fn(
            "toString",
            0,
            Rc::new(move |ctx, obj, _| serialize(ctx, &obj, name).map(Value::str)),
        );
        hidden(ctx, &proto, "toString", f)?;
        if matches!(name, "CSSUnparsedValue" | "CSSTransformValue") {
            let array = prototype(ctx, "Array")?;
            let values = ctx.member_get(&array, "values")?;
            install_iterator(ctx, &proto, values)?;
        }
    }
    Ok(())
}

fn unit(ctx: &mut Ctx, n: f64, s: &str) -> Js {
    let ctor = global(ctx, "CSSUnitValue")?;
    ctx.construct_value(ctor, &[Num(n), Value::str(s)])
}

fn init(ctx: &mut Ctx, obj: &Value, name: &str, args: &[Value]) -> Js<()> {
    let first = arg(args, 0);
    match name {
        "CSSKeywordValue" => {
            let text = ctx.coerce_string(first)?;
            if text.is_empty() {
                return Err(ctx.make_error("TypeError", "Empty CSS keyword"));
            }
            ctx.member_set(obj, "value", Value::str(text))?;
        }
        "CSSUnitValue" => {
            let n = ctx.coerce_number(first)?;
            let u = ctx.coerce_string(&args[1])?.to_ascii_lowercase();
            if !n.is_finite()
                || !(calc::unit(&u)
                    || matches!(
                        u.as_str(),
                        "number"
                            | "percent"
                            | "s"
                            | "ms"
                            | "deg"
                            | "grad"
                            | "turn"
                            | "rad"
                            | "fr"
                            | "hz"
                            | "khz"
                            | "dpi"
                            | "dppx"
                            | "dpcm"
                    ))
            {
                return Err(ctx.make_error("TypeError", "Invalid CSS unit value"));
            }
            ctx.member_set(obj, "value", Num(n))?;
            readonly(ctx, obj, "unit", Value::str(u))?;
        }
        "CSSVariableReferenceValue" => {
            let var = ctx.coerce_string(first)?;
            if !var.starts_with("--") {
                return Err(ctx.make_error("TypeError", "Expected a custom property"));
            }
            ctx.member_set(obj, "variable", Value::str(var))?;
            ctx.member_set(obj, "fallback", args.get(1).cloned().unwrap_or(Null))?;
        }
        "CSSMathSum" => {
            if args.is_empty() {
                return Err(exception(ctx, "SyntaxError", "An empty sum is invalid"));
            }
            let mut terms = Vec::new();
            for v in args {
                terms.push(match v {
                    Num(n) => unit(ctx, *n, "number")?,
                    _ => v.clone(),
                });
            }
            let values = ctx.make_array(terms);
            readonly(ctx, obj, "values", values)?;
            readonly(ctx, obj, "operator", Value::str("sum"))?;
        }
        "CSSTransformValue" | "CSSUnparsedValue" => {
            let array = global(ctx, "Array")?;
            let list = invoke(ctx, &array, "from", std::slice::from_ref(first))?;
            let entries = items(ctx, &list)?;
            if name == "CSSTransformValue" {
                if entries.is_empty() {
                    return Err(ctx.make_error("TypeError", "Expected a nonempty transform"));
                }
                let is_2d = entries
                    .iter()
                    .all(|v| flag(ctx, v, "is2D").unwrap_or(false));
                readonly(ctx, obj, "is2D", Bool(is_2d))?;
            }
            readonly(ctx, obj, "length", Num(entries.len() as f64))?;
            for (i, v) in entries.into_iter().enumerate() {
                ctx.member_set(obj, &i.to_string(), v)?;
            }
        }
        _ => component(ctx, obj, name, args)?,
    }
    Ok(())
}

fn component(ctx: &mut Ctx, obj: &Value, name: &str, args: &[Value]) -> Js<()> {
    let (keys, flat): (&[&str], bool) = match name {
        "CSSTranslate" | "CSSScale" => (&["x", "y", "z"], args.len() < 3),
        "CSSRotate" if args.len() == 1 => {
            for (k, n) in [("x", 0.), ("y", 0.), ("z", 1.)] {
                let v = unit(ctx, n, "number")?;
                ctx.member_set(obj, k, v)?;
            }
            (&["angle"], true)
        }
        "CSSRotate" if args.len() >= 4 => (&["x", "y", "z", "angle"], false),
        "CSSSkew" => (&["ax", "ay"], true),
        "CSSSkewX" => (&["ax"], true),
        "CSSSkewY" => (&["ay"], true),
        "CSSPerspective" => (&["length"], false),
        "CSSMatrixComponent" => (&["matrix"], flag(ctx, &args[0], "is2D")?),
        _ => return Err(ctx.make_error("TypeError", "Invalid transform arguments")),
    };
    ctx.member_set(obj, "is2D", Bool(flat))?;
    for (i, key) in keys.iter().enumerate() {
        let v = match args.get(i) {
            None if name == "CSSScale" => unit(ctx, 1., "number")?,
            None => unit(ctx, 0., "px")?,
            Some(Num(n)) if matches!(name, "CSSScale" | "CSSRotate") => unit(ctx, *n, "number")?,
            Some(v) => v.clone(),
        };
        ctx.member_set(obj, key, v)?;
    }
    Ok(())
}

fn join(ctx: &mut Ctx, obj: &Value, sep: &str) -> Js<String> {
    let entries = items(ctx, obj)?;
    let strings = entries
        .iter()
        .map(|v| ctx.coerce_string(v))
        .collect::<Js<Vec<_>>>()?;
    Ok(strings.join(sep))
}
fn serialize(ctx: &mut Ctx, obj: &Value, name: &str) -> Js<String> {
    let (function, keys): (&str, &[&str]) = match name {
        "CSSKeywordValue" => return Ok(field(ctx, obj, "value")?.to_string()),
        "CSSUnitValue" => {
            let unit = field(ctx, obj, "unit")?;
            let suffix = match &*unit {
                "number" => "",
                "percent" => "%",
                other => other,
            };
            return Ok(format!("{}{suffix}", field(ctx, obj, "value")?));
        }
        "CSSMathSum" => {
            let terms = ctx.member_get(obj, "values")?;
            return Ok(format!("calc({})", join(ctx, &terms, " + ")?));
        }
        "CSSVariableReferenceValue" => {
            let var = field(ctx, obj, "variable")?;
            let fallback = ctx.member_get(obj, "fallback")?;
            return Ok(if matches!(fallback, Null | Undefined) {
                format!("var({var})")
            } else {
                format!("var({var}, {})", ctx.coerce_string(&fallback)?)
            });
        }
        "CSSUnparsedValue" => return join(ctx, obj, ""),
        "CSSTransformValue" => return join(ctx, obj, " "),
        "CSSTranslate" if flag(ctx, obj, "is2D")? => ("translate", &["x", "y"]),
        "CSSTranslate" => ("translate3d", &["x", "y", "z"]),
        "CSSScale" if flag(ctx, obj, "is2D")? => ("scale", &["x", "y"]),
        "CSSScale" => ("scale3d", &["x", "y", "z"]),
        "CSSRotate" if flag(ctx, obj, "is2D")? => ("rotate", &["angle"]),
        "CSSRotate" => ("rotate3d", &["x", "y", "z", "angle"]),
        "CSSSkew" => ("skew", &["ax", "ay"]),
        "CSSSkewX" => ("skewX", &["ax"]),
        "CSSSkewY" => ("skewY", &["ay"]),
        "CSSPerspective" => ("perspective", &["length"]),
        _ => return Ok(field(ctx, obj, "matrix")?.to_string()),
    };
    let fields = keys
        .iter()
        .map(|key| field(ctx, obj, key))
        .collect::<Js<Vec<_>>>()?;
    Ok(format!("{function}({})", fields.join(", ")))
}
