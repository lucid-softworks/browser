//! Form ownership and URL-encoded submission in document order, including controls
//! associated by the form attribute outside the form subtree.
use super::*;

pub(crate) fn owner(ctx: &mut Ctx, el: &Value) -> Js {
    let name = attr(ctx, el, "form")?;
    // Connected controls resolve the first matching ID in their own tree.
    // An explicit but empty, missing or shadowed ID suppresses ancestor fallback.
    if matches!(name, Value::Str(_)) && flag(ctx, el, "isConnected")? {
        if !name.boolean_value(ctx) {
            return Ok(Null);
        }
        let root = invoke(ctx, el, "getRootNode", &[])?;
        let found = invoke(ctx, &root, "getElementById", &[name])?;
        return Ok(if tag(ctx, &found) == "form" {
            found
        } else {
            Null
        });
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
    let list = ctx.member_get(el, "selectedOptions")?;
    for option in items(ctx, &list)? {
        let raw = ctx.member_get(&option, "__node")?;
        if let Some(id) = wrappers::node_id(ctx, &raw) {
            if host_state(ctx).doc.borrow().control_disabled(id) {
                continue;
            }
        }
        let value = ctx.member_get(&option, "value")?;
        invoke(ctx, params, "append", &[name.clone(), value])?;
    }
    Ok(())
}
fn emit_cred_save(ctx: &mut Ctx, form: &Value) {
    let _host = enter_host(ctx);
    let Some(handler) = host_context::cred_save_handler() else {
        return;
    };
    let Ok(controls) = query(ctx, "input") else {
        return;
    };
    let mut username = String::new();
    let mut password = String::new();
    for el in controls {
        let Ok(parent) = owner(ctx, &el) else {
            continue;
        };
        if !ctx.values_strict_equal(&parent, form) || has(ctx, &el, "disabled") {
            continue;
        }
        let ty = control_type(ctx, &el, "text");
        let val = ctx
            .member_get(&el, "value")
            .ok()
            .and_then(|v| {
                if matches!(v, Null | Undefined) {
                    None
                } else {
                    ctx.coerce_string(&v).ok().map(|s| s.to_string())
                }
            })
            .unwrap_or_default();
        if ty == "password" {
            if !val.is_empty() && password.is_empty() {
                password = val;
            }
        } else if matches!(ty.as_str(), "text" | "email" | "tel" | "username") {
            let ac = attr(ctx, &el, "autocomplete")
                .ok()
                .and_then(|v| ctx.coerce_string(&v).ok().map(|s| s.to_ascii_lowercase()))
                .unwrap_or_default();
            let name = attr(ctx, &el, "name")
                .ok()
                .and_then(|v| ctx.coerce_string(&v).ok().map(|s| s.to_ascii_lowercase()))
                .unwrap_or_default();
            if !val.is_empty()
                && (username.is_empty()
                    || ty == "email"
                    || ac.contains("username")
                    || ac.contains("email")
                    || name.contains("user")
                    || name.contains("email")
                    || name.contains("login"))
            {
                username = val;
            }
        }
    }
    if password.is_empty() {
        return;
    }
    let page_url = host_state(ctx).page_url.borrow().clone();
    let origin = wurl::Url::parse(&page_url)
        .map(|u| u.origin())
        .unwrap_or(page_url);
    handler(CredSaveEvent {
        origin,
        username,
        password,
    });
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
            // Even when a SPA prevents default submission (e.g. XHR login), capture any non-empty
            // submitted password for the trusted embedder credential-save prompt.
            emit_cred_save(ctx, form);
            return Ok(());
        }
    }
    emit_cred_save(ctx, form);
    let method = form_value(ctx, form, submitter, "method")?;
    let mut post = false;
    if method.boolean_value(ctx) {
        let method = ctx.coerce_string(&method)?;
        post = method.eq_ignore_ascii_case("post");
        if !post && !method.eq_ignore_ascii_case("get") {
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
    if post {
        let encoding = form_value(ctx, form, submitter, "enctype")?;
        if encoding.boolean_value(ctx)
            && !ctx
                .coerce_string(&encoding)?
                .eq_ignore_ascii_case("application/x-www-form-urlencoded")
        {
            return Ok(());
        }
        let href = ctx.member_get(&dest, "href")?;
        let Ok(target) = wurl::Url::parse(&ctx.coerce_string(&href)?) else {
            return Ok(());
        };
        let Ok(source) = wurl::Url::parse(&host_state(ctx).page_url.borrow()) else {
            return Ok(());
        };
        if matches!(target.scheme(), "http" | "https")
            && source.origin() == target.origin()
            && target.username().is_empty()
            && target.password().is_empty()
        {
            crate::submit_post(target.href(), ctx.coerce_string(&search)?.to_string());
        }
        return Ok(());
    }
    ctx.member_set(&dest, "search", search)?;
    let href = ctx.member_get(&dest, "href")?;
    ctx.member_set(&loc, "href", href)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    // Share the live association with submission and constraint validation.
    for kind in [
        "HTMLButtonElement",
        "HTMLFieldSetElement",
        "HTMLInputElement",
        "HTMLObjectElement",
        "HTMLOutputElement",
        "HTMLSelectElement",
        "HTMLTextAreaElement",
    ] {
        let proto = prototype(ctx, kind)?;
        let get = ctx.new_native_fn("get form", 0, Rc::new(|ctx, el, _| owner(ctx, &el)));
        ctx.define_accessor_value(&proto, "form", Some(get), None, true);
    }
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

const LISTED: &str = "button,fieldset,input,object,output,select,textarea";

/// Resolve the current tree on every access, including detached forms and
/// controls outside the form subtree with an explicit owner.
pub(in crate::environment) fn form_controls(
    ctx: &mut Ctx,
    form: &Value,
    selector: &str,
) -> Js<Vec<Value>> {
    let root = invoke(ctx, form, "getRootNode", &[])?;
    let candidates = invoke(ctx, &root, "querySelectorAll", &[Value::str(selector)])?;
    let mut controls = Vec::new();
    for el in items(ctx, &candidates)? {
        if tag(ctx, &el) == "input" && control_type(ctx, &el, "text") == "image" {
            continue;
        }
        let parent = owner(ctx, &el)?;
        if ctx.values_strict_equal(&parent, form) {
            controls.push(el);
        }
    }
    Ok(controls)
}

/// Unlike a form, a fieldset lists its descendants, whoever owns them, and
/// keeps image buttons.
fn fieldset_controls(ctx: &mut Ctx, fieldset: &Value) -> Js<Vec<Value>> {
    let controls = invoke(ctx, fieldset, "querySelectorAll", &[Value::str(LISTED)])?;
    items(ctx, &controls)
}

pub(crate) fn install_collection(ctx: &mut Ctx) -> Js<()> {
    for (class, key) in [
        ("HTMLFormElement", "length"),
        ("HTMLFormElement", "elements"),
        ("HTMLFieldSetElement", "elements"),
    ] {
        let proto = prototype(ctx, class)?;
        let getter = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, el, _| {
                reflection::checked_receiver(ctx, &el, class)?;
                let state = reflection::wrapper_state(ctx, &el)?;
                let mut list = ctx.member_get(&state, "elements")?;
                if !list.boolean_value(ctx) {
                    let resolver = ctx.new_native_fn(
                        "resolveFormControls",
                        0,
                        Rc::new(move |ctx, el, _| {
                            let controls = if class == "HTMLFormElement" {
                                form_controls(ctx, &el, LISTED)?
                            } else {
                                fieldset_controls(ctx, &el)?
                            };
                            Ok(ctx.make_array(controls))
                        }),
                    );
                    let bound = bind(ctx, resolver, &[el])?;
                    list = call(ctx, "__makeFormControls", &[bound])?;
                    ctx.member_set(&state, "elements", list.clone())?;
                }
                if key == "length" {
                    ctx.member_get(&list, "length")
                } else {
                    Ok(list)
                }
            }),
        );
        ctx.define_accessor_value(&proto, key, Some(getter), None, true);
    }
    Ok(())
}
