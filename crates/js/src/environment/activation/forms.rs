//! Form ownership and GET submission in document order, including controls
//! associated by the form attribute outside the form subtree.
use super::*;

pub(crate) fn owner(ctx: &mut Ctx, el: &Value) -> Js {
    let name = attr(ctx, el, "form")?;
    if name.boolean_value(ctx) {
        let doc = global(ctx, "document")?;
        return invoke(ctx, &doc, "getElementById", &[name]);
    }
    let mut current = ctx.member_get(el, "parentNode")?;
    while current.boolean_value(ctx) {
        if tag(ctx, &current) == "form" {
            return Ok(current);
        }
        current = ctx.member_get(&current, "parentNode")?;
    }
    Ok(Null)
}
fn form_value(ctx: &mut Ctx, form: &Value, submitter: &Value, key: &str) -> Js {
    if submitter.boolean_value(ctx) {
        let v = attr(ctx, submitter, &format!("form{key}"))?;
        if v.boolean_value(ctx) {
            return Ok(v);
        }
    }
    attr(ctx, form, key)
}
fn add_options(ctx: &mut Ctx, params: &Value, el: &Value, name: &Value) -> Js<()> {
    let list = invoke(ctx, el, "querySelectorAll", &[Value::str("option")])?;
    let options = items(ctx, &list)?;
    let mut selected = false;
    for option in &options {
        if flag(ctx, option, "selected")? && !flag(ctx, option, "disabled")? {
            let v = ctx.member_get(option, "value")?;
            invoke(ctx, params, "append", &[name.clone(), v])?;
            selected = true;
        }
    }
    if !selected && !flag(ctx, el, "multiple")? {
        if let Some(first) = options.first() {
            if !flag(ctx, first, "disabled")? {
                let v = ctx.member_get(first, "value")?;
                invoke(ctx, params, "append", &[name.clone(), v])?;
            }
        }
    }
    Ok(())
}
pub(crate) fn submit(ctx: &mut Ctx, form: &Value, submitter: &Value, fire: bool) -> Js<()> {
    if !form.boolean_value(ctx) {
        return Ok(());
    }
    if fire {
        let e = event(
            ctx,
            "Event",
            "submit",
            &[("bubbles", Bool(true)), ("cancelable", Bool(true))],
        )?;
        ctx.member_set(&e, "submitter", submitter.clone())?;
        if !invoke(ctx, form, "dispatchEvent", &[e])?.boolean_value(ctx) {
            return Ok(());
        }
    }
    let method = form_value(ctx, form, submitter, "method")?;
    if method.boolean_value(ctx) {
        let method = ctx.coerce_string(&method)?;
        if !method.eq_ignore_ascii_case("get") {
            let console = global(ctx, "console")?;
            invoke(
                ctx,
                &console,
                "warn",
                &[Value::str(format!(
                    "Form submission method is not supported: {method}"
                ))],
            )?;
            return Ok(());
        }
    }
    let loc = global(ctx, "location")?;
    let mut action = form_value(ctx, form, submitter, "action")?;
    if !action.boolean_value(ctx) {
        action = ctx.member_get(&loc, "href")?;
    }
    let doc = global(ctx, "document")?;
    let base = ctx.member_get(&doc, "baseURI")?;
    let url = global(ctx, "URL")?;
    let Ok(dest) = ctx.construct_value(url, &[action, base]) else {
        return Ok(());
    };
    let ctor = global(ctx, "URLSearchParams")?;
    let params = ctx.construct_value(ctor, &[])?;
    for el in query(ctx, "input,select,textarea,button")? {
        let name = attr(ctx, &el, "name")?;
        if !name.boolean_value(ctx) {
            continue;
        }
        let parent = owner(ctx, &el)?;
        if !ctx.values_strict_equal(&parent, form) || has(ctx, &el, "disabled") {
            continue;
        }
        let tag = tag(ctx, &el);
        let ty = control_type(ctx, &el, if tag == "button" { "submit" } else { "text" });
        let toggle = matches!(ty.as_str(), "checkbox" | "radio");
        if toggle && !flag(ctx, &el, "checked")?
            || matches!(ty.as_str(), "reset" | "button" | "file" | "image")
            || (tag == "button" || ty == "submit") && !ctx.values_strict_equal(&el, submitter)
        {
            continue;
        }
        if tag == "select" {
            add_options(ctx, &params, &el, &name)?;
            continue;
        }
        let v = ctx.member_get(&el, "value")?;
        let s = if toggle && !has(ctx, &el, "value") {
            Value::str("on")
        } else if matches!(v, Null | Undefined) {
            Value::str("")
        } else {
            Value::str(
                ctx.coerce_string(&v)?
                    .replace("\r\n", "\n")
                    .replace('\n', "\r\n"),
            )
        };
        invoke(ctx, &params, "append", &[name, s])?;
    }
    let search = invoke(ctx, &params, "toString", &[])?;
    ctx.member_set(&dest, "search", search)?;
    let href = ctx.member_get(&dest, "href")?;
    ctx.member_set(&loc, "href", href)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let form = global(ctx, "HTMLFormElement")?;
    let proto = ctx.member_get(&form, "prototype")?;
    for op in ["submit", "requestSubmit"] {
        let f = ctx.new_native_fn(
            op,
            0,
            Rc::new(move |ctx, obj, args| {
                let raw = ctx.member_get(&obj, "__node")?;
                let cached = call(ctx, "__cachedNode", &[raw])?;
                if !ctx.values_strict_equal(&obj, &cached) || tag(ctx, &obj) != "form" {
                    return Err(ctx.make_error("TypeError", "Expected an HTMLFormElement"));
                }
                let v = arg(args, 0);
                let submitter = if op == "requestSubmit" && v.boolean_value(ctx) {
                    v
                } else {
                    &Null
                };
                submit(ctx, &obj, submitter, op == "requestSubmit")?;
                Ok(Undefined)
            }),
        );
        hidden(ctx, &proto, op, f)?;
    }
    Ok(())
}
