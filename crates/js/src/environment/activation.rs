//! The first activation target on a click path owns the default action.
//! Toggle controls before listener dispatch and roll back on cancellation.
use super::*;
pub(crate) mod forms;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    ListOption,
    Check,
    Radio,
    Command,
    Popover,
    Submit,
    Reset,
    Link,
    Summary,
    Label,
    Inert,
}
use Kind::*;
pub(crate) struct Activation {
    el: Value,
    kind: Kind,
    prior: Vec<(Value, bool)>,
}
pub(super) fn tag(ctx: &mut Ctx, el: &Value) -> String {
    for key in ["localName", "tagName"] {
        if let Ok(Value::Str(s)) = ctx.member_get(el, key) {
            return s.to_ascii_lowercase();
        }
    }
    String::new()
}
pub(super) fn attr(ctx: &mut Ctx, el: &Value, k: &str) -> Js {
    invoke(ctx, el, "getAttribute", &[Value::str(k)])
}
pub(super) fn has(ctx: &mut Ctx, el: &Value, k: &str) -> bool {
    invoke(ctx, el, "hasAttribute", &[Value::str(k)]).is_ok_and(|v| v.boolean_value(ctx))
}
pub(super) fn control_type(ctx: &mut Ctx, el: &Value, default: &str) -> String {
    match attr(ctx, el, "type") {
        Ok(Value::Str(s)) if !s.is_empty() => s.to_ascii_lowercase(),
        _ => default.into(),
    }
}
fn interactive(ctx: &mut Ctx, el: &Value) -> bool {
    match tag(ctx, el).as_str() {
        "a" | "area" | "button" | "details" | "iframe" | "select" | "textarea" => true,
        "input" => control_type(ctx, el, "text") != "hidden",
        "audio" | "video" => has(ctx, el, "controls"),
        _ => false,
    }
}
fn queue_script_link(ctx: &mut Ctx, href: &Value) -> Js<()> {
    let loc = global(ctx, "location")?;
    let base = ctx.member_get(&loc, "href")?;
    let Ok(parsed) = resolve(ctx, href, &base) else {
        return Ok(());
    };
    let Some(source) = parsed.strip_prefix("javascript:") else {
        return Ok(());
    };
    let code = call(ctx, "decodeURIComponent", &[Value::str(source)])
        .unwrap_or_else(|_| Value::str(source));
    let task = ctx.new_native_fn(
        "",
        0,
        Rc::new(|ctx, _, args| {
            let _ = call(ctx, "eval", args);
            Ok(Undefined)
        }),
    );
    schedule(ctx, task, &[Undefined, code])
}

fn kind(ctx: &mut Ctx, el: &Value, descendants: &[Value]) -> Js<Option<Kind>> {
    if ctx.member_get(el, "nodeType")?.as_num_opt() != Some(1.) || has(ctx, el, "disabled") {
        return Ok(None);
    }
    Ok(match tag(ctx, el).as_str() {
        "option" => Some(ListOption),
        "input" => match control_type(ctx, el, "text").as_str() {
            "checkbox" => Some(Check),
            "radio" => Some(Radio),
            "submit" | "image" => Some(Submit),
            "reset" => Some(Reset),
            "button" if has(ctx, el, "popovertarget") => Some(Popover),
            _ => None,
        },
        "button"
            if has(ctx, el, "commandfor")
                && !matches!(control_type(ctx, el, "").as_str(), "submit" | "reset") =>
        {
            if control_type(ctx, el, "") != "button" && forms::owner(ctx, el)?.boolean_value(ctx) {
                Some(Inert)
            } else {
                Some(Command)
            }
        }
        "button" => match control_type(ctx, el, "submit").as_str() {
            "submit" => Some(Submit),
            "reset" => Some(Reset),
            _ if has(ctx, el, "popovertarget") => Some(Popover),
            _ => None,
        },
        "a" | "area" if has(ctx, el, "href") => Some(Link),
        "summary" => {
            let parent = ctx.member_get(el, "parentNode")?;
            if tag(ctx, &parent) != "details" {
                return Ok(None);
            }
            let children = ctx.member_get(&parent, "children")?;
            items(ctx, &children)?
                .iter()
                .find(|v| tag(ctx, v) == "summary")
                .filter(|v| ctx.values_strict_equal(v, el))
                .map(|_| Summary)
        }
        // Interactive descendants suppress the label and any outer link.
        "label" => Some(if descendants.iter().any(|v| interactive(ctx, v)) {
            Inert
        } else {
            Label
        }),
        _ => None,
    })
}
fn set_checked(ctx: &mut Ctx, el: &Value, checked: bool) -> Js<()> {
    let raw = ctx.member_get(el, "__node")?;
    let Some(id) = wrappers::node_id(ctx, &raw) else {
        return Ok(());
    };
    let state = host_state(ctx);
    state.doc.borrow_mut().get_mut(id).checkedness = Some(checked);
    if checked {
        style_query::set_dom_attribute(&state, id, "checked".into(), String::new());
    } else {
        style_query::remove_dom_attribute(&state, id, "checked".into());
    }
    Ok(())
}
pub(super) fn radio_group(ctx: &mut Ctx, el: &Value) -> Js<Vec<Value>> {
    let form = forms::owner(ctx, el)?;
    // Group membership depends on both root and form owner. Controls with
    // a form attribute need not be descendants of their form.
    let scope = invoke(ctx, el, "getRootNode", &[])?;
    let name = attr(ctx, el, "name")?;
    let list = invoke(
        ctx,
        &scope,
        "querySelectorAll",
        &[Value::str("input[type=radio]")],
    )?;
    let mut group = vec![];
    for r in items(ctx, &list)? {
        let other = attr(ctx, &r, "name")?;
        if ctx.values_strict_equal(&name, &other)
            || !name.boolean_value(ctx) && !other.boolean_value(ctx)
        {
            let owner = forms::owner(ctx, &r)?;
            if ctx.values_strict_equal(&owner, &form) {
                group.push(r)
            }
        }
    }
    if !group.iter().any(|v| ctx.values_strict_equal(v, el)) {
        group.push(el.clone())
    }
    Ok(group)
}
pub(crate) fn prepare(ctx: &mut Ctx, path: &[Value]) -> Js<Option<Activation>> {
    for (i, el) in path.iter().enumerate() {
        let Some(kind) = kind(ctx, el, &path[..i])? else {
            continue;
        };
        let mut prior = vec![];
        if kind == Check {
            let old = flag(ctx, el, "checked")?;
            set_checked(ctx, el, !old)?;
            prior.push((el.clone(), old));
        } else if kind == Radio {
            for radio in radio_group(ctx, el)? {
                let old = flag(ctx, &radio, "checked")?;
                let new = ctx.values_strict_equal(el, &radio);
                set_checked(ctx, &radio, new)?;
                prior.push((radio, old));
            }
        }
        return Ok(Some(Activation {
            el: el.clone(),
            kind,
            prior,
        }));
    }
    Ok(None)
}
fn send(ctx: &mut Ctx, el: &Value, kind: &str, bubbles: bool, cancelable: bool) {
    if let Ok(e) = event(
        ctx,
        "Event",
        kind,
        &[("bubbles", Bool(bubbles)), ("cancelable", Bool(cancelable))],
    ) {
        let _ = invoke(ctx, el, "dispatchEvent", &[e]);
    }
}
fn invoke_command(ctx: &mut Ctx, button: &Value) -> Js<()> {
    let target = ctx.member_get(button, "commandForElement")?;
    if !flag(ctx, button, "isConnected")? || target.as_obj().is_none() {
        return Ok(());
    }
    // Resolve both the command and its target before listeners can mutate the button.
    let command = field(ctx, button, "command")?;
    let op = match &*command {
        "show-modal" => "showModal",
        "close" => "close",
        "request-close" => "requestClose",
        "show-popover" => "showPopover",
        "hide-popover" => "hidePopover",
        "toggle-popover" => "togglePopover",
        _ if command.starts_with("--") => "",
        _ => return Ok(()),
    };
    let popover = op.ends_with("Popover");
    if !op.is_empty() && !popover && tag(ctx, &target) != "dialog" {
        return Ok(());
    }
    if popover && field(ctx, &target, "namespaceURI")?.as_ref() != "http://www.w3.org/1999/xhtml" {
        return Ok(());
    }
    let init = object(
        ctx,
        &[
            ("source", button.clone()),
            ("command", Value::str(command)),
            ("cancelable", Bool(true)),
            ("composed", Bool(true)),
        ],
    )?;
    if !crate::events::dispatch::command(ctx, &target, &init)?.boolean_value(ctx)
        || !flag(ctx, &target, "isConnected")?
        || op.is_empty()
    {
        return Ok(());
    }
    if popover {
        if has(ctx, &target, "popover") {
            elements::popover(ctx, &target, op, &Undefined, button)?;
        }
        return Ok(());
    }
    let id = aria::receiver(ctx, &target)?;
    if host_state(ctx).doc.borrow().open_popovers.contains(&id)
        || (op == "showModal") == has(ctx, &target, "open")
    {
        return Ok(());
    }
    let value = attr(ctx, button, "value")?;
    let args = if matches!(value, Null | Undefined) {
        &[][..]
    } else {
        std::slice::from_ref(&value)
    };
    elements::controls::dialog(ctx, target, op, args)?;
    Ok(())
}
impl Activation {
    pub(crate) fn finish(self, ctx: &mut Ctx, canceled: bool, event: &Value) -> Js<()> {
        if canceled {
            for (el, old) in self.prior {
                set_checked(ctx, &el, old)?;
            }
            return Ok(());
        }
        let el = self.el;
        match self.kind {
            ListOption => {
                let id = ctx.member_get(&el, "__node")?;
                if let Some(option) = wrappers::node_id(ctx, &id) {
                    let owner = host_state(ctx).doc.borrow().option_owner(option);
                    if let Some(select) = owner {
                        let shift = flag(ctx, event, "shiftKey")?;
                        let toggle = flag(ctx, event, "ctrlKey")? || flag(ctx, event, "metaKey")?;
                        list_box::choose(ctx, select, Some(option), "", shift, toggle)?;
                    }
                }
            }
            Inert => {}
            Command => invoke_command(ctx, &el)?,
            Check | Radio => {
                for name in ["input", "change"] {
                    send(ctx, &el, name, true, false);
                }
            }
            Submit | Reset | Popover => {
                let form = forms::owner(ctx, &el)?;
                if self.kind == Popover || !form.boolean_value(ctx) {
                    let target = ctx.member_get(&el, "popoverTargetElement")?;
                    if target.as_obj().is_some() && has(ctx, &target, "popover") {
                        let action = field(ctx, &el, "popoverTargetAction")?;
                        let op = match &*action {
                            "show" => "showPopover",
                            "hide" => "hidePopover",
                            _ => "togglePopover",
                        };
                        elements::popover(ctx, &target, op, &Undefined, &el)?;
                    }
                } else if self.kind == Submit {
                    forms::submit(ctx, &form, &el, true)?;
                } else {
                    send(ctx, &form, "reset", false, true);
                }
            }
            Summary => {
                let details = ctx.member_get(&el, "parentNode")?;
                if has(ctx, &details, "open") {
                    let _ = invoke(ctx, &details, "removeAttribute", &[Value::str("open")]);
                } else {
                    let _ = invoke(
                        ctx,
                        &details,
                        "setAttribute",
                        &[Value::str("open"), Value::str("")],
                    );
                }
                let f = ctx.new_native_fn(
                    "",
                    0,
                    Rc::new(|ctx, obj, _| {
                        send(ctx, &obj, "toggle", false, false);
                        Ok(Undefined)
                    }),
                );
                let f = bind(ctx, f, &[details])?;
                call(ctx, "setTimeout", &[f, Num(0.)])?;
            }
            Label => {
                let id = attr(ctx, &el, "for")?;
                let mut control = Null;
                if id.boolean_value(ctx) {
                    let d = global(ctx, "document")?;
                    control = invoke(ctx, &d, "getElementById", &[id])?;
                }
                if !control.boolean_value(ctx) {
                    control = invoke(
                        ctx,
                        &el,
                        "querySelector",
                        &[Value::str("button,input,select,textarea")],
                    )?;
                }
                if control.boolean_value(ctx) {
                    let f = ctx.member_get(&control, "click")?;
                    if f.is_callable() {
                        ctx.invoke(f, control, &[])?;
                    }
                }
            }
            Link => {
                let mut href = ctx.member_get(&el, "href")?;
                if !href.boolean_value(ctx) {
                    href = attr(ctx, &el, "href")?;
                }
                if href.boolean_value(ctx) {
                    // Pointer, keyboard and programmatic clicks share this default
                    // action. Script URLs run in the current realm and must not
                    // also enqueue a network navigation.
                    if let Value::Str(url) = &href {
                        if url
                            .get(.."javascript:".len())
                            .is_some_and(|s| s.eq_ignore_ascii_case("javascript:"))
                        {
                            return queue_script_link(ctx, &href);
                        }
                        if crate::activate_blank_link(url) {
                            return Ok(());
                        }
                    }
                    if matches!(attr(ctx, &el, "target")?, Value::Str(t) if t.eq_ignore_ascii_case("_top"))
                    {
                        let doc = global(ctx, "document")?;
                        let base = ctx.member_get(&doc, "baseURI")?;
                        if let Ok(dest) = resolve(ctx, &href, &base) {
                            if crate::iframe::follow_frameset_link(ctx, &dest) {
                                return Ok(());
                            }
                        }
                    }
                    let loc = global(ctx, "location")?;
                    ctx.member_set(&loc, "href", href)?;
                }
            }
        }
        Ok(())
    }
}
#[derive(Default)]
pub(crate) struct Reporting(Cell<bool>);
pub(crate) fn report(ctx: &mut Ctx, error: Value) -> Js<()> {
    timers::report(ctx, &error);
    let guard = ctx
        .realm_resource_for_host::<Reporting>(&ctx.global_this())
        .unwrap();
    if guard.0.replace(true) {
        return Ok(());
    }
    let result = (|| {
        let msg = ctx.member_get(&error, "message").unwrap_or(Undefined);
        let msg = if msg.boolean_value(ctx) { &msg } else { &error };
        let s = ctx.coerce_string(msg)?;
        let e = event(
            ctx,
            "ErrorEvent",
            "error",
            &[
                ("error", error),
                ("message", Value::str(s)),
                ("cancelable", Bool(true)),
            ],
        )?;
        call(ctx, "dispatchEvent", &[e])
    })();
    guard.0.set(false);
    result.map(|_| ())
}

pub(super) mod keyboard;
mod list_box;
fn pick(ctx: &mut Ctx, el: &Value, id: &Value, index: &Value) -> Js<Option<bool>> {
    let list = ctx.member_get(el, "options")?;
    let options = items(ctx, &list)?;
    let Some(i) = index
        .as_num_opt()
        .filter(|i| *i >= 0. && i.fract() == 0.)
        .map(|v| v as usize)
    else {
        return Ok(None);
    };
    let Some(selected) = options.get(i) else {
        return Ok(None);
    };
    let was_selected = flag(ctx, selected, "selected")?;
    ctx.member_set(el, "selectedIndex", Num(i as f64))?;
    let mut value = attr(ctx, selected, "value")?;
    if matches!(value, Null | Undefined) {
        value = Value::str(
            field(ctx, selected, "textContent")?
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    let mut old = attr(ctx, el, "value")?;
    if !old.boolean_value(ctx) {
        old = Value::str("")
    }
    let changed = !was_selected || !ctx.values_strict_equal(&old, &value);
    call(ctx, "__setAttr", &[id.clone(), Value::str("value"), value])?;
    Ok(Some(changed))
}
fn control(ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
    let id = arg(args, 0);
    let Some(n) = wrappers::node_id(ctx, id) else {
        return Ok(Undefined);
    };
    let el = creation::document::wrap(ctx, n)?;
    let name = tag(ctx, &el);
    let init = Value::Obj(ctx.new_object());
    if op == "__toggleDetails" {
        if name == "details" {
            let f = if has(ctx, &el, "open") {
                "__removeAttr"
            } else {
                "__setAttr"
            };
            call(ctx, f, &[id.clone(), Value::str("open"), Value::str("")])?;
            call(
                ctx,
                "__dispatchSyntheticEventNonBubbling",
                &[id.clone(), Value::str("toggle"), init],
            )?;
        }
        return Ok(Undefined);
    }
    if has(ctx, &el, "disabled") {
        return Ok(Bool(false));
    }
    let result = if op == "__setSelectIndex" {
        if name != "select" {
            return Ok(Bool(false));
        }
        let index = arg(args, 1);
        let Some(changed) = pick(ctx, &el, id, index)? else {
            return Ok(Bool(false));
        };
        Bool(changed)
    } else {
        if name != "input" {
            return Ok(Undefined);
        }
        match control_type(ctx, &el, "").as_str() {
            "checkbox" => {
                let on = flag(ctx, &el, "checked")?;
                set_checked(ctx, &el, !on)?;
            }
            "radio" => {
                for item in radio_group(ctx, &el)? {
                    set_checked(ctx, &item, false)?;
                }
                set_checked(ctx, &el, true)?;
            }
            _ => return Ok(Undefined),
        }
        Undefined
    };
    for kind in ["input", "change"] {
        call(
            ctx,
            "__dispatchSyntheticEvent",
            &[id.clone(), Value::str(kind), init.clone()],
        )?;
    }
    Ok(result)
}
pub(super) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    for (op, n) in [
        ("__toggleDetails", 1),
        ("__toggleCheckable", 1),
        ("__setSelectIndex", 2),
    ] {
        let f = ctx.new_native_fn(op, n, Rc::new(move |ctx, _, args| control(ctx, op, args)));
        set_host_value(ctx, op, f)?;
    }
    keyboard::install(ctx, g)
}
