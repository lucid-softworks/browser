//! Inline and computed style maps share the existing CSSOM storage and parser.
use super::*;

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let proto = prototype(ctx, "StylePropertyMap")?;
    methods(
        ctx,
        &proto,
        &[
            ("set", 2),
            ("get", 1),
            ("getAll", 1),
            ("has", 1),
            ("delete", 1),
            ("clear", 0),
        ],
        dispatch,
    )?;
    let el = prototype(ctx, "Element")?;
    let get = ctx.new_native_fn(
        "get attributeStyleMap",
        0,
        Rc::new(|ctx, el, _| {
            let existing = ctx.member_get(&el, "__inlineStyleMap")?;
            if !matches!(existing, Undefined) {
                return Ok(existing);
            }
            let map = instance(ctx, "StylePropertyMap")?;
            let style = ctx.member_get(&el, "style")?;
            hidden(ctx, &map, "__declaration", style)?;
            hidden(ctx, &el, "__inlineStyleMap", map.clone())?;
            Ok(map)
        }),
    );
    ctx.define_accessor_value(&el, "attributeStyleMap", Some(get), None, true);
    Ok(())
}

fn dispatch(ctx: &mut Ctx, map: Value, op: &str, args: &[Value]) -> Js {
    let style = ctx.member_get(&map, "__declaration")?;
    if op == "clear" {
        ctx.member_set(&style, "cssText", Value::str(""))?;
        return Ok(Undefined);
    }
    let name = syntax::property(&ctx.coerce_string(arg(args, 0))?);
    if !validation::known(&name) {
        return Err(ctx.make_error("TypeError", "Unknown CSS property"));
    }
    let key = Value::str(&name);
    if op == "set" {
        let text = ctx.coerce_string(arg(args, 1))?;
        let mut parsed = block::Block::default();
        parsed.set(&name, &text, false, false);
        if args.len() != 2 || parsed.entries.is_empty() {
            return Err(ctx.make_error("TypeError", "Invalid property value"));
        }
        return invoke(ctx, &style, "setProperty", &[key, Value::str(text)]);
    }
    if op == "delete" {
        invoke(ctx, &style, "removeProperty", &[key])?;
        return Ok(Undefined);
    }
    let value = invoke(ctx, &style, "getPropertyValue", &[key])?;
    if op == "has" {
        return Ok(Bool(value.boolean_value(ctx)));
    }
    let result = reify(ctx, &value)?;
    if op == "getAll" {
        let values = if matches!(result, Undefined) {
            vec![]
        } else {
            vec![result]
        };
        return Ok(ctx.make_array(values));
    }
    Ok(result)
}

pub(crate) fn reify(ctx: &mut Ctx, value: &Value) -> Js {
    let text = ctx.coerce_string(value)?;
    if text.is_empty() {
        return Ok(Undefined);
    }
    if let Some((n, suffix)) = syntax::numeric(&text) {
        let unit = match suffix {
            "" => "number",
            "%" => "percent",
            other => other,
        };
        let ctor = global(ctx, "CSSUnitValue")?;
        if let Ok(v) = ctx.construct_value(ctor, &[Num(n), Value::str(unit)]) {
            return Ok(v);
        }
    }
    if text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        let ctor = global(ctx, "CSSKeywordValue")?;
        return ctx.construct_value(ctor, std::slice::from_ref(value));
    }
    let obj = instance(ctx, "CSSStyleValue")?;
    hidden(ctx, &obj, "__cssText", value.clone())?;
    let f = ctx.new_native_fn(
        "toString",
        0,
        Rc::new(|ctx, obj, _| ctx.member_get(&obj, "__cssText")),
    );
    hidden(ctx, &obj, "toString", f)?;
    Ok(obj)
}
