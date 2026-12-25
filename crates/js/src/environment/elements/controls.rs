//! Live form control properties and element-specific initialization.
use super::*;
fn text_input(ctx: &mut Ctx, el: &Value) -> bool {
    matches!(
        activation::control_type(ctx, el, "text").as_str(),
        "" | "text" | "search" | "url" | "tel" | "password"
    )
}
fn caret(ctx: &mut Ctx, el: &Value, text: &Value) -> Js {
    let end = ctx.member_get(text, "length")?;
    activation::keyboard::range(ctx, el, end.clone(), end, &Undefined)
}
fn option_value(ctx: &mut Ctx, el: &Value) -> Js {
    let v = attr(ctx, el, "value")?;
    if !matches!(v, Null | Undefined) {
        return Ok(v);
    }
    Ok(Value::str(field(ctx, el, "textContent")?.trim()))
}
fn options(ctx: &mut Ctx, el: Value, _: &[Value]) -> Js {
    let list = invoke(ctx, &el, "querySelectorAll", &[Value::str("option")])?;
    let values = items(ctx, &list)?;
    Ok(ctx.make_array(values))
}
fn select(ctx: &mut Ctx, el: Value, key: &str, value: Option<&Value>) -> Js {
    if key == "options" {
        let prev = ctx.member_get(&el, "__options")?;
        if prev.as_obj().is_some() {
            return Ok(prev);
        }
        let resolve = ctx.new_native_fn("", 0, Rc::new(options));
        let resolve = bind(ctx, resolve, std::slice::from_ref(&el))?;
        let list = call(ctx, "__makeHTMLCollection", &[resolve])?;
        hidden(ctx, &el, "__options", list.clone())?;
        return Ok(list);
    }
    let list = invoke(ctx, &el, "querySelectorAll", &[Value::str("option")])?;
    let values = items(ctx, &list)?;
    let index = key == "selectedIndex";
    if let Some(v) = value {
        let target = if index {
            ctx.coerce_number(v)?.trunc().rem_euclid(4294967296.) as u32 as i32
        } else {
            let v = if matches!(v, Null | Undefined) {
                Value::str("")
            } else {
                Value::str(ctx.coerce_string(v)?)
            };
            let mut result = -1;
            for (i, el) in values.iter().enumerate() {
                let option = option_value(ctx, el)?;
                if ctx.values_strict_equal(&v, &option) {
                    result = i as i32;
                    break;
                }
            }
            result
        };
        for (i, option) in values.iter().enumerate() {
            if i as i32 == target {
                invoke(
                    ctx,
                    option,
                    "setAttribute",
                    &[Value::str("selected"), Value::str("")],
                )?;
            } else {
                invoke(ctx, option, "removeAttribute", &[Value::str("selected")])?;
            }
        }
        return Ok(Undefined);
    }
    let selected = values
        .iter()
        .position(|v| has(ctx, v, "selected"))
        .unwrap_or(0);
    if index {
        return Ok(Num(if values.is_empty() {
            -1.
        } else {
            selected as f64
        }));
    }
    if let Some(v) = values.get(selected) {
        option_value(ctx, v)
    } else {
        Ok(Value::str(""))
    }
}
fn value(ctx: &mut Ctx, el: Value, kind: &str, key: &str, v: Option<&Value>) -> Js {
    if kind == "select" {
        return select(ctx, el, key, v);
    }
    let raw = ctx.member_get(&el, "__node")?;
    let Some(v) = v else {
        if kind == "input" {
            return call(ctx, "__inputValue", &[raw]);
        }
        if kind == "textarea" {
            let value = attr(ctx, &el, "value")?;
            if !matches!(value, Null | Undefined) {
                return Ok(value);
            }
        }
        return ctx.member_get(&el, "textContent");
    };
    let text = if kind != "script" && matches!(v, Null | Undefined) {
        Value::str("")
    } else {
        Value::str(ctx.coerce_string(v)?)
    };
    if kind == "script" {
        ctx.member_set(&el, "textContent", text)?;
        return Ok(Undefined);
    }
    let old = ctx.member_get(&el, "value")?;
    if kind == "textarea"
        || matches!(
            activation::control_type(ctx, &el, "text").as_str(),
            "hidden" | "submit" | "image" | "reset" | "button" | "checkbox" | "radio"
        )
    {
        call(ctx, "__setAttr", &[raw, Value::str("value"), text.clone()])?;
    } else {
        call(ctx, "__setInputValue", &[raw, text.clone()])?;
    }
    if !ctx.values_strict_equal(&old, &text) && (kind == "textarea" || text_input(ctx, &el)) {
        caret(ctx, &el, &text)?;
    }
    Ok(Undefined)
}
fn dialog(ctx: &mut Ctx, el: Value, op: &'static str, args: &[Value]) -> Js {
    let raw = ctx.member_get(&el, "__node")?;
    if op != "close" {
        return call(ctx, "__setAttr", &[raw, Value::str("open"), Value::str("")]);
    }
    if has(ctx, &el, "open") {
        call(ctx, "__removeAttr", &[raw, Value::str("open")])?;
        if let Some(v) = args.first().filter(|v| !matches!(v, Undefined)) {
            let text = ctx.coerce_string(v)?;
            ctx.member_set(&el, "returnValue", Value::str(text))?;
        }
        let ev = event(ctx, "Event", "close", &[])?;
        invoke(ctx, &el, "dispatchEvent", &[ev])?;
    }
    Ok(Undefined)
}
pub(crate) fn init(ctx: &mut Ctx, el: &Value, tag: &str) -> Js<()> {
    let (kind, names) = match tag {
        "script" => ("script", "text"),
        "input" => ("input", "value"),
        "textarea" => ("textarea", "value"),
        "select" => ("select", "value options selectedIndex"),
        "style" | "link" => return hidden(ctx, el, "__sheetHost", Bool(true)),
        "dialog" => {
            ctx.member_set(el, "returnValue", Value::str(""))?;
            return methods(
                ctx,
                el,
                &[("show", 0), ("showModal", 0), ("close", 1)],
                dialog,
            );
        }
        _ => return Ok(()),
    };
    for key in names.split_whitespace() {
        let get = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, el, _| value(ctx, el, kind, key, None)),
        );
        let set = (key != "options").then(|| {
            ctx.new_native_fn(
                &format!("set {key}"),
                1,
                Rc::new(move |ctx, el, args| value(ctx, el, kind, key, Some(arg(args, 0)))),
            )
        });
        ctx.define_accessor_value(el, key, Some(get), set, true);
    }
    if kind == "textarea" || kind == "input" && text_input(ctx, el) {
        let initial = ctx.member_get(el, "value")?;
        caret(ctx, el, &initial)?;
    }
    Ok(())
}
pub(crate) fn attributes(ctx: &mut Ctx, el: &Value, id: dom::NodeId) -> Js<()> {
    let (handlers, body, popover) = {
        let host = host_state(ctx);
        let doc = host.doc.borrow();
        let dom::NodeData::Element(e) = &doc.get(id).data else {
            return Ok(());
        };
        let handlers = e
            .attrs
            .iter()
            .filter(|(k, _)| k.len() > 2 && k.starts_with("on"))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<Vec<_>>();
        (
            handlers,
            matches!(e.tag.as_str(), "body" | "frameset"),
            e.attrs.contains_key("popover"),
        )
    };
    for (key, code) in handlers {
        let reflected = global(ctx, "__windowReflectedBodyHandlers")?;
        let target = if body && flag(ctx, &reflected, &key)? {
            ctx.global_this()
        } else {
            el.clone()
        };
        if !ctx.member_get(&target, &key)?.is_callable() {
            let ctor = global(ctx, "Function")?;
            // Only the author's inline handler source is compiled.
            if let Ok(f) = ctx.construct_value(ctor, &[Value::str("event"), Value::str(code)]) {
                let _ = ctx.member_set(&target, &key, f);
            }
        }
    }
    if popover {
        let style = ctx.member_get(el, "style")?;
        let display = ctx.member_get(&style, "display")?;
        hidden(ctx, el, "__popoverOpen", Bool(false))?;
        hidden(ctx, el, "__popoverDisplay", display)?;
        ctx.member_set(&style, "display", Value::str("none"))?;
    }
    Ok(())
}
