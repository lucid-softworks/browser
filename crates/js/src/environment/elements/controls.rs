//! Live form control properties and element-specific initialization.
use super::*;
pub(super) fn show_picker(ctx: &mut Ctx, el: Value, _: &[Value]) -> Js {
    let id = node(ctx, &el)?;
    let (kind, immutable) = {
        let state = host_state(ctx);
        let doc = state.doc.borrow();
        let NodeData::Element(e) = &doc.get(id).data else {
            return Err(ctx.make_error("TypeError", "Expected an input"));
        };
        if e.tag != "input" {
            return Err(ctx.make_error("TypeError", "Expected an input"));
        }
        let kind = input::kind(e);
        let readonly = e.attrs.contains_key("readonly")
            && !matches!(
                kind.as_str(),
                "button"
                    | "checkbox"
                    | "color"
                    | "file"
                    | "hidden"
                    | "image"
                    | "radio"
                    | "range"
                    | "reset"
                    | "submit"
            );
        (
            kind,
            readonly || doc.control_disabled(id) || doc.disabled_by_fieldset(id),
        )
    };
    if immutable {
        return Err(exception(
            ctx,
            "InvalidStateError",
            "The input is not mutable",
        ));
    }
    if !matches!(kind.as_str(), "file" | "color")
        && matches!(
            ctx.realm_value_for_host(&ctx.global_this(), "browser.crossOriginFrame"),
            Some(Bool(true))
        )
    {
        return Err(exception(ctx, "SecurityError", "Cross-origin input picker"));
    }
    if !navigator::consume_activation(ctx)? {
        return Err(exception(
            ctx,
            "NotAllowedError",
            "A user gesture is required to show a picker",
        ));
    }
    // A headless host has no picker UI. Even inputs without a picker
    // consume activation, and the command never moves focus.
    Ok(Undefined)
}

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
pub(super) fn option(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    if !ctx.is_constructing() {
        return Err(ctx.make_error("TypeError", "Option requires new"));
    }
    let el = creation::create(ctx, &[Value::str("option")], false)?;
    for (key, arg) in ["textContent", "value"].into_iter().zip(args) {
        if !matches!(arg, Undefined) {
            let text = ctx.coerce_string(arg)?;
            ctx.member_set(&el, key, Value::str(text))?;
        }
    }
    if args.get(2).is_some_and(|arg| arg.boolean_value(ctx)) {
        ctx.member_set(&el, "defaultSelected", Bool(true))?;
    }
    // Construction sets the live selection independently of the attribute,
    // without marking it dirty like a later assignment to .selected would.
    let selected = args.get(3).is_some_and(|arg| arg.boolean_value(ctx));
    let id = node(ctx, &el)?;
    host_state(ctx)
        .doc
        .borrow_mut()
        .set_option_selected(id, selected);
    Ok(el)
}

fn option_value(ctx: &mut Ctx, el: &Value) -> Js {
    let v = attr(ctx, el, "value")?;
    if !matches!(v, Null | Undefined) {
        return Ok(v);
    }
    let id = node(ctx, el)?;
    reflection::option_text(ctx, id)
}
use dom::{Document, NodeData, NodeId};
pub(crate) fn node(ctx: &mut Ctx, el: &Value) -> Js<NodeId> {
    let raw = ctx.member_get(el, "__node")?;
    wrappers::node_id(ctx, &raw).ok_or_else(|| ctx.make_error("TypeError", "Expected a control"))
}

/// Refresh the button's display copy, never its source options.
pub(crate) fn sync_content(doc: &mut Document, select: NodeId) {
    let mut stack = doc.get(select).children.clone();
    while let Some(id) = stack.pop() {
        let NodeData::Element(el) = &doc.get(id).data else {
            continue;
        };
        match el.tag.as_str() {
            "selectedcontent" => {
                let source = doc.selected_options(select).first().copied();
                for old in std::mem::take(&mut doc.get_mut(id).children) {
                    doc.get_mut(old).parent = None;
                }
                if let Some(option) = source {
                    for child in doc.get(option).children.clone() {
                        let copy = crate::primitives::clone_node_arena(doc, child, true);
                        doc.get_mut(copy).parent = Some(id);
                        doc.get_mut(id).children.push(copy);
                    }
                }
                break;
            }
            "select" | "option" | "optgroup" => {}
            _ => stack.extend(doc.get(id).children.iter().copied()),
        }
    }
}
pub(crate) fn default_selected_changed(doc: &mut Document, id: NodeId, selected: bool) {
    if doc.get(id).option_dirty
        || !matches!(&doc.get(id).data, NodeData::Element(e) if e.tag == "option")
    {
        return;
    }
    doc.set_option_selected(id, selected);
    if let Some(owner) = doc.option_owner(id) {
        sync_content(doc, owner);
    }
}

pub(crate) fn inserted(doc: &mut Document, root: NodeId) -> bool {
    if let Some(owner) = doc.inserted_option(root) {
        sync_content(doc, owner);
        return true;
    }
    false
}
/// HTMLSelectElement.add and HTMLOptionsCollection.add share the flattened
/// index, but insertion happens inside the reference option's actual parent.
pub(super) fn add_option(ctx: &mut Ctx, el: Value, args: &[Value]) -> Js {
    let select = reflection::checked_receiver(ctx, &el, "HTMLSelectElement")?;
    let item = arg(args, 0);
    let child = reflection::checked_receiver(ctx, item, "HTMLOptionElement")
        .or_else(|_| reflection::checked_receiver(ctx, item, "HTMLOptGroupElement"))?;
    let state = host_state(ctx);
    let before = arg(args, 1);
    let reference = if matches!(before, Null | Undefined) {
        None
    } else if let Ok(id) = reflection::checked_receiver(ctx, before, "HTMLElement") {
        Some(id)
    } else {
        let n = ctx.coerce_number(before)?;
        let index = if n.is_finite() {
            n.trunc().rem_euclid(4294967296.) as u32
        } else {
            0
        };
        state
            .doc
            .borrow()
            .select_options(select)
            .get(index as usize)
            .copied()
    };
    let ancestor = |start, target| {
        let doc = state.doc.borrow();
        let mut cur = doc.get(start).parent;
        while let Some(id) = cur {
            if id == target {
                return true;
            }
            cur = doc.get(id).parent;
        }
        false
    };
    if ancestor(select, child) {
        return Err(exception(
            ctx,
            "HierarchyRequestError",
            "Cannot insert an ancestor",
        ));
    }
    let (parent, reference) = if let Some(id) = reference {
        if !ancestor(id, select) {
            return Err(exception(
                ctx,
                "NotFoundError",
                "Reference is outside the select",
            ));
        }
        if child == id {
            return Ok(Undefined);
        }
        let parent = state.doc.borrow().get(id).parent.unwrap();
        (parent, creation::document::wrap(ctx, id)?)
    } else {
        (select, Null)
    };
    crate::mutations::insert_before(ctx, parent, item.clone(), reference)?;
    Ok(Undefined)
}

fn select(ctx: &mut Ctx, el: Value, key: &str, value: Option<&Value>) -> Js {
    let id = if key == "selected" {
        node(ctx, &el)?
    } else {
        reflection::checked_receiver(ctx, &el, "HTMLSelectElement")?
    };
    let state = host_state(ctx);
    if key == "selected" {
        if let Some(value) = value {
            let selected = value.boolean_value(ctx);
            state.bump_dom_version();
            let mut doc = state.doc.borrow_mut();
            doc.get_mut(id).option_dirty = true;
            doc.set_option_selected(id, selected);
            if let Some(owner) = doc.option_owner(id) {
                sync_content(&mut doc, owner);
            }
            return Ok(Undefined);
        }
        return Ok(Bool(state.doc.borrow().option_selected(id)));
    }
    if matches!(key, "options" | "selectedOptions") {
        let selected = key == "selectedOptions";
        let cache = if selected {
            "__selectedOptions"
        } else {
            "__options"
        };
        let prev = ctx.member_get(&el, cache)?;
        if prev.as_obj().is_some() {
            return Ok(prev);
        }
        let resolve = ctx.new_native_fn(
            "",
            0,
            Rc::new(move |ctx, el, _| {
                let id = node(ctx, &el)?;
                let ids = {
                    let state = host_state(ctx);
                    let doc = state.doc.borrow();
                    if selected {
                        doc.selected_options(id)
                    } else {
                        doc.select_options(id)
                    }
                };
                let values = ids
                    .into_iter()
                    .map(|id| creation::document::wrap(ctx, id))
                    .collect::<Js<Vec<_>>>()?;
                Ok(ctx.make_array(values))
            }),
        );
        let resolve = bind(ctx, resolve, std::slice::from_ref(&el))?;
        let list = call(ctx, "__makeHTMLCollection", &[resolve])?;
        if !selected {
            let add = ctx.new_native_fn("add", 1, Rc::new(add_option));
            let bound = bind(ctx, add, std::slice::from_ref(&el))?;
            hidden(ctx, &list, "add", bound)?;
        }
        hidden(ctx, &el, cache, list.clone())?;
        return Ok(list);
    }
    let index = key == "selectedIndex";
    if let Some(v) = value {
        let target = if index {
            let n = ctx.coerce_number(v)?.trunc().rem_euclid(4294967296.) as u32;
            state
                .doc
                .borrow()
                .select_options(id)
                .get(n as usize)
                .copied()
        } else {
            let v = if matches!(v, Null | Undefined) {
                Value::str("")
            } else {
                Value::str(ctx.coerce_string(v)?)
            };
            let options = state.doc.borrow().select_options(id);
            let mut target = None;
            for option in options {
                let el = creation::document::wrap(ctx, option)?;
                let text = option_value(ctx, &el)?;
                if ctx.values_strict_equal(&v, &text) {
                    target = Some(option);
                    break;
                }
            }
            target
        };
        state.bump_dom_version();
        let mut doc = state.doc.borrow_mut();
        doc.choose_option(id, target);
        if let Some(target) = target {
            doc.get_mut(target).option_dirty = true;
        }
        sync_content(&mut doc, id);
        return Ok(Undefined);
    }
    let current = state.doc.borrow().selected_options(id).first().copied();
    if index {
        let options = state.doc.borrow().select_options(id);
        return Ok(Num(options
            .iter()
            .position(|&v| Some(v) == current)
            .map_or(-1., |i| i as f64)));
    }
    if let Some(current) = current {
        let option = creation::document::wrap(ctx, current)?;
        option_value(ctx, &option)
    } else {
        Ok(Value::str(""))
    }
}
/// Checking a radio button unchecks the rest of its group.
pub(crate) fn set_checked(ctx: &mut Ctx, el: &Value, id: NodeId, value: bool) -> Js<()> {
    let state = host_state(ctx);
    if value
        && activation::control_type(ctx, el, "text") == "radio"
        && attr(ctx, el, "name")?.boolean_value(ctx)
    {
        for peer in activation::radio_group(ctx, el)? {
            let other = node(ctx, &peer)?;
            if other != id && state.doc.borrow().input_checked(other) {
                state.doc.borrow_mut().get_mut(other).checkedness = Some(false);
            }
        }
    }
    state.bump_dom_version();
    state.doc.borrow_mut().get_mut(id).checkedness = Some(value);
    Ok(())
}
pub(super) fn install_checkedness(ctx: &mut Ctx, prototype: &Value) {
    for key in ["checked", "indeterminate"] {
        let get = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, el, _| {
                let id = node(ctx, &el)?;
                let state = host_state(ctx);
                let doc = state.doc.borrow();
                Ok(Bool(if key == "checked" {
                    doc.input_checked(id)
                } else {
                    doc.get(id).indeterminate
                }))
            }),
        );
        let set = ctx.new_native_fn(
            &format!("set {key}"),
            1,
            Rc::new(move |ctx, el, args| {
                let id = node(ctx, &el)?;
                let value = arg(args, 0).boolean_value(ctx);
                if key == "checked" {
                    set_checked(ctx, &el, id, value)?;
                } else {
                    let state = host_state(ctx);
                    state.bump_dom_version();
                    state.doc.borrow_mut().get_mut(id).indeterminate = value;
                }
                Ok(Undefined)
            }),
        );
        ctx.define_accessor_value(prototype, key, Some(get), Some(set), true);
    }
}

fn value(ctx: &mut Ctx, el: Value, kind: &str, key: &str, v: Option<&Value>) -> Js {
    if matches!(kind, "select" | "option") {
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
    let text = if kind == "input" {
        let id = wrappers::node_id(ctx, &raw).ok_or(Undefined)?;
        let state = host_state(ctx);
        let sanitized = {
            let doc = state.doc.borrow();
            let dom::NodeData::Element(e) = &doc.get(id).data else {
                return Err(Undefined);
            };
            let value = primitives::decode_lumen_string(&ctx.coerce_string(&text)?);
            if input::kind(e) == "file" && !value.is_empty() {
                return Err(exception(
                    ctx,
                    "InvalidStateError",
                    "File inputs only accept the empty string",
                ));
            }
            input::sanitize(e, &value)
        };
        js_str(ctx, &sanitized)
    } else {
        text
    };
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
    let id = node(ctx, &el)?;
    host_state(ctx)
        .doc
        .borrow_mut()
        .get_mut(id)
        .value_user_edited = false;
    if !ctx.values_strict_equal(&old, &text) && (kind == "textarea" || text_input(ctx, &el)) {
        caret(ctx, &el, &text)?;
    }
    Ok(Undefined)
}
pub(crate) fn dialog(ctx: &mut Ctx, el: Value, op: &'static str, args: &[Value]) -> Js {
    let id = node(ctx, &el)?;
    let raw = ctx.member_get(&el, "__node")?;
    if matches!(op, "show" | "showModal") {
        let modal = op == "showModal";
        if has(ctx, &el, "open") {
            if host_state(ctx).doc.borrow().modal_dialogs.contains(&id) != modal {
                return Err(exception(
                    ctx,
                    "InvalidStateError",
                    "Dialog already open in another mode",
                ));
            }
            return Ok(Undefined);
        }
        if modal {
            if !flag(ctx, &el, "isConnected")?
                || host_state(ctx).doc.borrow().open_popovers.contains(&id)
            {
                return Err(exception(
                    ctx,
                    "InvalidStateError",
                    "Cannot show this dialog modally",
                ));
            }
            std::sync::Arc::make_mut(&mut host_state(ctx).doc.borrow_mut().modal_dialogs)
                .insert(id);
        }
        call(ctx, "__setAttr", &[raw, Value::str("open"), Value::str("")])?;
        focus::dialog(ctx, &el)?;
        return Ok(Undefined);
    }
    let result = args
        .first()
        .filter(|v| !matches!(v, Undefined))
        .map(|v| ctx.coerce_string(v))
        .transpose()?;
    if !has(ctx, &el, "open") {
        return Ok(Undefined);
    }
    if op == "requestClose" {
        let cancel = event(ctx, "Event", "cancel", &[("cancelable", Bool(true))])?;
        if !invoke(ctx, &el, "dispatchEvent", &[cancel])?.boolean_value(ctx)
            || !has(ctx, &el, "open")
        {
            return Ok(Undefined);
        }
    }
    call(ctx, "__removeAttr", &[raw, Value::str("open")])?;
    if let Some(text) = result {
        ctx.member_set(&el, "returnValue", Value::str(text))?;
    }
    // The open flag changes synchronously, but close is dispatched in a later task.
    let callback = ctx.new_native_fn(
        "",
        0,
        Rc::new(|ctx, dialog, _| {
            let ev = event(ctx, "Event", "close", &[])?;
            invoke(ctx, &dialog, "dispatchEvent", &[ev])
        }),
    );
    let task = bind(ctx, callback, &[el])?;
    call(ctx, "setTimeout", &[task, Num(0.)])?;
    Ok(Undefined)
}
pub(super) fn install_accessors(
    ctx: &mut Ctx,
    el: &Value,
    kind: &'static str,
    names: &'static str,
) {
    for key in names.split_whitespace() {
        let get = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, el, _| value(ctx, el, kind, key, None)),
        );
        let set = (!matches!(key, "options" | "selectedOptions")).then(|| {
            ctx.new_native_fn(
                &format!("set {key}"),
                1,
                Rc::new(move |ctx, el, args| value(ctx, el, kind, key, Some(arg(args, 0)))),
            )
        });
        ctx.define_accessor_value(el, key, Some(get), set, kind != "script");
    }
}

type Initializer = fn(&mut Ctx, &Value) -> Js<()>;

/// Select the initializer while borrowing the tag from the arena. Run it
/// after releasing the borrow so controls can call back into the DOM.
pub(crate) fn initialization(tag: &str) -> Option<Initializer> {
    Some(match tag {
        "script" => |ctx, el| init_value(ctx, el, "script", "text"),
        "input" => |ctx, el| init_value(ctx, el, "input", "value"),
        "textarea" => |ctx, el| init_value(ctx, el, "textarea", "value"),
        "option" => |ctx, el| init_value(ctx, el, "option", "selected"),
        "select" => |ctx, el| {
            let id = node(ctx, el)?;
            sync_content(&mut host_state(ctx).doc.borrow_mut(), id);
            Ok(())
        },
        "style" | "link" => |ctx, el| hidden(ctx, el, "__sheetHost", Bool(true)),
        "dialog" => |ctx, el| ctx.member_set(el, "returnValue", Value::str("")),
        _ => return None,
    })
}

fn init_value(ctx: &mut Ctx, el: &Value, kind: &'static str, names: &'static str) -> Js<()> {
    install_accessors(ctx, el, kind, names);
    if kind == "textarea" || kind == "input" && text_input(ctx, el) {
        let initial = ctx.member_get(el, "value")?;
        caret(ctx, el, &initial)?;
    } else if kind == "input" {
        input::selection(ctx, el)?;
    }
    Ok(())
}
pub(crate) fn attributes(ctx: &mut Ctx, el: &Value, id: dom::NodeId) -> Js<()> {
    let (handlers, body) = {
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
        (handlers, matches!(e.tag.as_str(), "body" | "frameset"))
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
    Ok(())
}
