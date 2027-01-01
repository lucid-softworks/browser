//! Owner-backed and constructed CSSStyleSheets share a stable live rule list.
use super::*;
use activation::attr;

fn init(ctx: &mut Ctx, sheet: &Value, owner: &Value, constructed: bool) -> Js<()> {
    let list = list::new(ctx)?;
    let media = media::make(ctx, owner, &Null, "")?;
    for (k, v) in [
        ("__rules", list),
        ("__constructed", Bool(constructed)),
        ("__ownerNode", owner.clone()),
        ("__ownerRule", Null),
        ("__media", media),
        ("__href", Null),
        ("__originClean", Bool(true)),
        ("__rendering", Bool(false)),
        ("__disabled", Bool(false)),
    ] {
        hidden(ctx, sheet, k, v)?;
    }
    Ok(())
}
fn construct(ctx: &mut Ctx, sheet: &Value, args: &[Value]) -> Js {
    init(ctx, sheet, &Null, true)?;
    let doc = global(ctx, "document")?;
    hidden(ctx, sheet, "__constructorDocument", doc.clone())?;
    let options = dictionary(ctx, arg(args, 0))?;
    let media = ctx.member_get(&options, "media")?;
    if !matches!(media, Null | Undefined) {
        ctx.member_set(sheet, "media", media)?;
    }
    if flag(ctx, &options, "disabled")? {
        hidden(ctx, sheet, "__disabled", Bool(true))?;
    }
    let url = ctx.member_get(&options, "baseURL")?;
    if !matches!(url, Null | Undefined) {
        let base = ctx.member_get(&doc, "baseURI")?;
        let absolute = resolve(ctx, &url, &base)
            .map_err(|_| exception(ctx, "NotAllowedError", "Invalid stylesheet base URL"))?;
        hidden(ctx, sheet, "__baseURL", Value::str(absolute))?;
    }
    Ok(Undefined)
}
pub(super) fn imported(ctx: &mut Ctx, rule: &Value) -> Js {
    let sheet = instance(ctx, "CSSStyleSheet")?;
    init(ctx, &sheet, &Null, false)?;
    hidden(ctx, &sheet, "__ownerRule", rule.clone())?;
    for (key, source) in [("__media", "media"), ("__href", "href")] {
        let val = ctx.member_get(rule, source)?;
        hidden(ctx, &sheet, key, val)?;
    }
    Ok(sheet)
}
fn origin_clean(ctx: &mut Ctx, href: &str) -> Js<bool> {
    if href.is_empty() || href.starts_with("data:") || href.starts_with("about:") {
        return Ok(true);
    }
    let doc = global(ctx, "document")?;
    let base = ctx.member_get(&doc, "baseURI")?;
    let loc = global(ctx, "location")?;
    let origin = field(ctx, &loc, "origin")?;
    let ctor = global(ctx, "URL")?;
    let same = |ctx: &mut Ctx, url: Value| -> Js<bool> {
        let absolute = ctx.construct_value(ctor.clone(), &[url, base.clone()])?;
        Ok(field(ctx, &absolute, "origin")? == origin)
    };
    if !same(ctx, Value::str(href))? {
        return Ok(false);
    }
    if let Some(dest) = href
        .split(['?', '&'])
        .skip(1)
        .find_map(|s| s.strip_prefix("location="))
    {
        let url = call(ctx, "decodeURIComponent", &[Value::str(dest)])?;
        return same(ctx, url);
    }
    Ok(true)
}
fn linked(ctx: &mut Ctx, href: &str) -> Js<Rc<str>> {
    let v = if let Some((meta, data)) = href.strip_prefix("data:").and_then(|h| h.split_once(',')) {
        call(
            ctx,
            if meta.contains(";base64") {
                "atob"
            } else {
                "decodeURIComponent"
            },
            &[Value::str(data)],
        )?
    } else {
        call(ctx, "__fetch", &[Value::str(href)])?
    };
    string(ctx, &v)
}
fn associated(ctx: &mut Ctx, el: &Value) -> Js {
    if !flag(ctx, el, "__sheetHost")? || !flag(ctx, el, "parentNode")? {
        return Ok(Null);
    }
    let cached = ctx.member_get(el, "__sheetObj")?;
    if cached.as_obj().is_some() {
        return Ok(cached);
    }
    let sheet = instance(ctx, "CSSStyleSheet")?;
    init(ctx, &sheet, el, false)?;
    if let Some(id) = nodes::check(ctx, el)? {
        if host_state(ctx)
            .doc
            .borrow()
            .disabled_stylesheets
            .contains(&id)
        {
            hidden(ctx, &sheet, "__disabled", Bool(true))?;
        }
    }
    let mut text = field(ctx, el, "textContent")?;
    if activation::tag(ctx, el) == "link" {
        let href = attr(ctx, el, "href")?;
        let href = string(ctx, &href)?;
        let same_origin = origin_clean(ctx, &href).unwrap_or(false);
        if same_origin && text.is_empty() && !href.is_empty() {
            text = linked(ctx, &href).unwrap_or_else(|_| "".into())
        }
        let clean = same_origin
            && !(href
                .split(['?', '#'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
                .ends_with(".asis")
                && !text.is_empty()
                && !text.trim_start().to_ascii_uppercase().starts_with("HTTP/"));
        // Keep inaccessible CSS out of the script-visible backing list and text cache.
        if !clean {
            text = "".into();
        }
        hidden(ctx, &sheet, "__originClean", Bool(clean))?;
    }
    list::replace(ctx, &sheet, &Null, &text, false, 0)?;
    hidden(ctx, &sheet, "__lastText", Value::str(text))?;
    hidden(ctx, el, "__sheetObj", sheet.clone())?;
    Ok(sheet)
}
fn sync(ctx: &mut Ctx, sheet: &Value) -> Js<()> {
    if !flag(ctx, sheet, "__originClean")? {
        return Err(exception(
            ctx,
            "SecurityError",
            "Cannot read a cross-origin stylesheet",
        ));
    }
    let owner = ctx.member_get(sheet, "__ownerNode")?;
    if owner.as_obj().is_some()
        && !flag(ctx, sheet, "__rendering")?
        && activation::tag(ctx, &owner) != "link"
    {
        let text = field(ctx, &owner, "textContent")?;
        if field(ctx, sheet, "__lastText")? != text {
            list::replace(ctx, sheet, &Null, &text, false, 0)?;
            hidden(ctx, sheet, "__lastText", Value::str(text))?;
        }
    }
    Ok(())
}
pub(super) fn dirty(ctx: &mut Ctx, sheet: &Value) -> Js<()> {
    if sheet.as_obj().is_none() || flag(ctx, sheet, "__rendering")? {
        return Ok(());
    }
    let owner = ctx.member_get(sheet, "__ownerNode")?;
    if owner.as_obj().is_some() {
        hidden(ctx, sheet, "__rendering", Bool(true))?;
        let result = list::serialize(ctx, sheet, false).and_then(|s| {
            let text = Value::str(s);
            ctx.member_set(&owner, "textContent", text.clone())?;
            hidden(ctx, sheet, "__lastText", text)
        });
        hidden(ctx, sheet, "__rendering", Bool(false))?;
        result?;
    }
    let hosts = ctx.member_get(sheet, "__adoptHosts")?;
    if hosts.as_obj().is_some() {
        hidden(ctx, sheet, "__adoptedText", Undefined)?;
        for host in items(ctx, &hosts)? {
            invoke(ctx, &host, "__refreshAdopted", &[])?;
        }
    }
    Ok(())
}
fn operation(ctx: &mut Ctx, sheet: Value, op: &'static str, args: &[Value]) -> Js {
    if !flag(ctx, &sheet, "__rules")? {
        return Err(ctx.make_error("TypeError", "Expected a CSSStyleSheet"));
    }
    if matches!(op, "replace" | "replaceSync") {
        let result = if !flag(ctx, &sheet, "__constructed")? {
            Err(exception(
                ctx,
                "NotAllowedError",
                "Only constructed stylesheets can be replaced",
            ))
        } else {
            let text = ctx.coerce_string(arg(args, 0))?;
            list::replace(ctx, &sheet, &Null, &text, true, 0).and_then(|_| dirty(ctx, &sheet))
        };
        return if op == "replace" {
            promise(ctx, result.map(|_| sheet))
        } else {
            result.map(|_| Undefined)
        };
    }
    if args.is_empty() && matches!(op, "insertRule" | "deleteRule") {
        return Err(ctx.make_error("TypeError", "Missing CSS rule argument"));
    }
    sync(ctx, &sheet)?;
    let result = list::edit(ctx, &sheet, &Null, op, args);
    if op == "addRule" {
        if let Err(e) = result {
            if field(ctx, &e, "name")?.as_ref() == "IndexSizeError" {
                return Err(e);
            }
        }
        return Ok(Num(-1.));
    }
    result
}
fn property(ctx: &mut Ctx, sheet: Value, key: &'static str, value: Option<&Value>) -> Js {
    match key {
        "type" => Ok(Value::str("text/css")),
        "disabled" => {
            if let Some(v) = value {
                let disabled = v.boolean_value(ctx);
                hidden(ctx, &sheet, "__disabled", Bool(disabled))?;
                let owner = ctx.member_get(&sheet, "__ownerNode")?;
                // Namespaced XHTML nodes use canonical wrappers without
                // a native handle. Validate either representation.
                let owner_id = if owner.as_obj().is_some() {
                    nodes::check(ctx, &owner)?
                } else {
                    None
                };
                if let Some(id) = owner_id {
                    let state = host_state(ctx);
                    let mut doc = state.doc.borrow_mut();
                    let sheets = std::sync::Arc::make_mut(&mut doc.disabled_stylesheets);
                    let changed = if disabled {
                        sheets.insert(id)
                    } else {
                        sheets.shift_remove(&id)
                    };
                    if changed {
                        state.bump_dom_version();
                    }
                } else {
                    // Constructed sheets update all adoption hosts.
                    dirty(ctx, &sheet)?;
                }
            }
            ctx.member_get(&sheet, "__disabled")
        }
        "ownerNode" => {
            let owner = ctx.member_get(&sheet, "__ownerNode")?;
            if owner.as_obj().is_none()
                || activation::tag(ctx, &owner) == "link" && flag(ctx, &owner, "disabled")?
            {
                return Ok(Null);
            }
            let doc = global(ctx, "document")?;
            let root = ctx.member_get(&doc, "documentElement")?;
            if root.as_obj().is_some()
                && !invoke(ctx, &root, "contains", std::slice::from_ref(&owner))?.boolean_value(ctx)
            {
                return Ok(Null);
            }
            Ok(owner)
        }
        "ownerRule" => ctx.member_get(&sheet, "__ownerRule"),
        "parentStyleSheet" => {
            let owner = ctx.member_get(&sheet, "__ownerRule")?;
            if owner.as_obj().is_some() {
                ctx.member_get(&owner, "parentStyleSheet")
            } else {
                Ok(Null)
            }
        }
        "href" => ctx.member_get(&sheet, "__href"),
        "title" => {
            let owner = ctx.member_get(&sheet, "__ownerNode")?;
            if owner.as_obj().is_none() {
                return Ok(Null);
            }
            let title = attr(ctx, &owner, "title")?;
            Ok(if title.boolean_value(ctx) {
                title
            } else {
                Null
            })
        }
        "media" => {
            let m = ctx.member_get(&sheet, "__media")?;
            if let Some(v) = value {
                ctx.member_set(&m, "mediaText", v.clone())?;
            }
            Ok(m)
        }
        "rules" | "cssRules" => {
            sync(ctx, &sheet)?;
            ctx.member_get(&sheet, "__rules")
        }
        "cssText" => {
            sync(ctx, &sheet)?;
            Ok(Value::str(list::serialize(ctx, &sheet, false)?))
        }
        _ => Ok(Undefined),
    }
}
fn link_load(ctx: &mut Ctx, el: &Value) -> Js<()> {
    let rel = attr(ctx, el, "rel")?;
    if !string(ctx, &rel)?
        .split_whitespace()
        .any(|s| s.eq_ignore_ascii_case("stylesheet"))
        || !attr(ctx, el, "href")?.boolean_value(ctx)
        || !flag(ctx, el, "isConnected")?
    {
        return Ok(());
    }
    let f = ctx.new_native_fn(
        "linkLoad",
        0,
        Rc::new(|ctx, el, _| {
            let e = event(ctx, "Event", "load", &[])?;
            invoke(ctx, &el, "dispatchEvent", &[e])
        }),
    );
    schedule(ctx, f, std::slice::from_ref(el))
}
fn element(ctx: &mut Ctx, el: Value, key: &'static str, value: Option<&Value>) -> Js {
    if key == "sheet" {
        return associated(ctx, &el);
    }
    if activation::tag(ctx, &el) == "link" {
        if let Some(v) = value {
            let disabled = v.boolean_value(ctx);
            if disabled {
                invoke(
                    ctx,
                    &el,
                    "setAttribute",
                    &[Value::str("disabled"), Value::str("")],
                )?;
            } else {
                invoke(ctx, &el, "removeAttribute", &[Value::str("disabled")])?;
                link_load(ctx, &el)?;
            }
            hidden(ctx, &el, "__sheetDisabled", Bool(disabled))?;
        }
        return Ok(Bool(
            activation::has(ctx, &el, "disabled") || flag(ctx, &el, "__sheetDisabled")?,
        ));
    }
    let sheet = associated(ctx, &el)?;
    if sheet.as_obj().is_none() {
        return Ok(Bool(false));
    }
    if let Some(v) = value {
        ctx.member_set(&sheet, "disabled", v.clone())?;
    }
    ctx.member_get(&sheet, "disabled")
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let ctor = constructor(ctx, "CSSStyleSheet", 0, construct)?;
    hidden(ctx, &g, "CSSStyleSheet", ctor)?;
    wrappers::Interfaces::new(ctx)?.install(ctx, "CSSStyleSheet", Some("StyleSheet"), false)?;
    let p = prototype(ctx, "CSSStyleSheet")?;
    properties(
        ctx,
        &p,
        &[
            "type",
            "ownerNode",
            "ownerRule",
            "parentStyleSheet",
            "href",
            "title",
            "media",
            "rules",
            "cssRules",
            "cssText",
            "disabled",
        ],
        &["media", "disabled"],
        property,
    );
    methods(
        ctx,
        &p,
        &[
            ("insertRule", 2),
            ("deleteRule", 1),
            ("removeRule", 1),
            ("addRule", 3),
            ("replace", 1),
            ("replaceSync", 1),
        ],
        operation,
    )?;
    for name in ["HTMLStyleElement", "HTMLLinkElement"] {
        let proto = prototype(ctx, name)?;
        properties(ctx, &proto, &["sheet", "disabled"], &["disabled"], element);
    }
    Ok(())
}
