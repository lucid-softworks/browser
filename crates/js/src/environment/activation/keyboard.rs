//! Host keyboard phases and editing. Dispatch checkpoints live in Session,
//! which drains microtasks between keydown, keypress, default and keyup.
use super::*;

fn dispatch(ctx: &mut Ctx, id: &Value, kind: &str, props: &Value) -> Js<bool> {
    Ok(call(
        ctx,
        "__dispatchSyntheticEvent",
        &[id.clone(), Value::str(kind), props.clone()],
    )?
    .boolean_value(ctx))
}
fn click(ctx: &mut Ctx, el: &Value, anchor: bool) -> Js<()> {
    if !flag(ctx, el, "isConnected")? {
        return Ok(());
    }
    match tag(ctx, el).as_str() {
        "a" if anchor && has(ctx, el, "href") => {}
        "button" if !has(ctx, el, "disabled") => {}
        "input"
            if !has(ctx, el, "disabled")
                && matches!(
                    control_type(ctx, el, "").as_str(),
                    "button" | "submit" | "reset" | "image"
                ) => {}
        _ => return Ok(()),
    }
    let id = ctx.member_get(el, "__node")?;
    let init = object(ctx, &[("detail", Num(0.)), ("button", Num(0.))])?;
    dispatch(ctx, &id, "click", &init)?;
    Ok(())
}
fn text_input(ty: &str) -> bool {
    matches!(
        ty,
        "" | "text" | "search" | "email" | "url" | "tel" | "password" | "number"
    )
}
fn implicit(ctx: &mut Ctx, el: &Value) -> Js<()> {
    let form = forms::owner(ctx, el)?;
    if !form.boolean_value(ctx) {
        return Ok(());
    }
    let mut blockers = 0;
    for control in query(ctx, "input,button")? {
        let owner = forms::owner(ctx, &control)?;
        if !ctx.values_strict_equal(&form, &owner) {
            continue;
        }
        let button = tag(ctx, &control) == "button";
        let ty = control_type(ctx, &control, if button { "submit" } else { "text" });
        if if button {
            !matches!(ty.as_str(), "reset" | "button")
        } else {
            matches!(ty.as_str(), "submit" | "image")
        } {
            if !invoke(ctx, &control, "matches", &[Value::str(":disabled")])?.boolean_value(ctx) {
                click(ctx, &control, false)?;
            }
            return Ok(());
        }
        if !button
            && (text_input(&ty)
                || matches!(
                    ty.as_str(),
                    "date" | "month" | "week" | "time" | "datetime-local"
                ))
        {
            blockers += 1;
        }
    }
    if blockers <= 1 {
        forms::submit(ctx, &form, &Null, true)?;
    }
    Ok(())
}
pub(crate) fn range(ctx: &mut Ctx, el: &Value, start: Value, end: Value, dir: &Value) -> Js {
    let direction = if matches!(dir,Value::Str(s) if matches!(&**s,"forward"|"backward")) {
        dir.clone()
    } else {
        Value::str("none")
    };
    hidden(ctx, el, "selectionStart", start)?;
    hidden(ctx, el, "selectionEnd", end)?;
    hidden(ctx, el, "selectionDirection", direction)?;
    Ok(Undefined)
}
fn caret(ctx: &mut Ctx, el: &Value, pos: usize) -> Js {
    range(ctx, el, Num(pos as f64), Num(pos as f64), &Undefined)
}
fn adjacent(text: &[u16], pos: usize, right: bool) -> usize {
    let mut n = if right {
        (pos + 1).min(text.len())
    } else {
        pos.saturating_sub(1)
    };
    if n > 0
        && n < text.len()
        && (0xd800..=0xdbff).contains(&text[n - 1])
        && (0xdc00..=0xdfff).contains(&text[n])
    {
        if right {
            n += 1
        } else {
            n -= 1
        }
    }
    n
}
fn offset(ctx: &mut Ctx, el: &Value, key: &str, max: usize) -> Js<usize> {
    let v = ctx.member_get(el, key)?;
    if matches!(v, Null | Undefined) {
        return Ok(max);
    }
    Ok((ctx.coerce_number(&v)?.trunc().rem_euclid(4294967296.) as usize).min(max))
}
fn edit(ctx: &mut Ctx, el: &Value, id: &Value, key: &str, character: bool) -> Js<bool> {
    let textarea = match tag(ctx, el).as_str() {
        "textarea" => true,
        "input" if text_input(&control_type(ctx, el, "")) => false,
        _ => return Ok(true),
    };
    if has(ctx, el, "disabled") || has(ctx, el, "readonly") {
        return Ok(true);
    }
    let cur = ctx.member_get(el, "value")?;
    let old = if matches!(cur, Null | Undefined) {
        String::new()
    } else {
        primitives::decode_lumen_string(&ctx.coerce_string(&cur)?)
    };
    let mut text: Vec<_> = old.encode_utf16().collect();
    let mut end = offset(ctx, el, "selectionEnd", text.len())?;
    let mut start = offset(ctx, el, "selectionStart", end)?;
    let pos = match key {
        "ArrowLeft" => Some(if start == end {
            adjacent(&text, start, false)
        } else {
            start
        }),
        "ArrowRight" => Some(if start == end {
            adjacent(&text, end, true)
        } else {
            end
        }),
        "Home" => Some(if textarea {
            text[..start]
                .iter()
                .rposition(|v| *v == 10)
                .map_or(0, |i| i + 1)
        } else {
            0
        }),
        "End" => Some(if textarea {
            text[end..]
                .iter()
                .position(|v| *v == 10)
                .map_or(text.len(), |i| end + i)
        } else {
            text.len()
        }),
        _ => None,
    };
    if let Some(pos) = pos {
        caret(ctx, el, pos)?;
        return Ok(true);
    }
    let insert = if character {
        key
    } else if key == "Enter" && textarea {
        "\n"
    } else {
        ""
    };
    if start == end {
        if key == "Backspace" {
            start = adjacent(&text, start, false)
        }
        if key == "Delete" {
            end = adjacent(&text, end, true)
        }
    }
    if !insert.is_empty() || matches!(key, "Backspace" | "Delete") && start != end {
        let kind = match key {
            "Backspace" => "deleteContentBackward",
            "Delete" => "deleteContentForward",
            "Enter" => "insertLineBreak",
            _ => "insertText",
        };
        let props = object(
            ctx,
            &[
                ("data", if character { Value::str(key) } else { Null }),
                ("inputType", Value::str(kind)),
            ],
        )?;
        if !dispatch(ctx, id, "beforeinput", &props)? {
            return Ok(false);
        }
        if matches!(ctx.member_get(el, "__userEditStart")?, Undefined) {
            let value = js_str(ctx, &old);
            ctx.member_set(el, "__userEditStart", value)?;
        }
        let insert = primitives::decode_lumen_string(insert);
        text.splice(start..end, insert.encode_utf16());
        let value = js_str(ctx, &String::from_utf16_lossy(&text));
        // Bypass own setters installed by framework value trackers.
        if textarea {
            call(ctx, "__setAttr", &[id.clone(), Value::str("value"), value])?;
        } else {
            call(ctx, "__setInputValue", &[id.clone(), value])?;
        }
        // Publish the edit before input listeners inspect live validity.
        if let Some(node) = wrappers::node_id(ctx, id) {
            host_state(ctx)
                .doc
                .borrow_mut()
                .get_mut(node)
                .value_user_edited = true;
        }
        caret(ctx, el, start + insert.encode_utf16().count())?;
        dispatch(ctx, id, "input", &props)?;
    }
    if key == "Enter" && !textarea {
        let old = ctx.member_get(el, "__userEditStart")?;
        let now = ctx.member_get(el, "value")?;
        if !matches!(old, Undefined) && !ctx.values_strict_equal(&old, &now) {
            let init = Value::Obj(ctx.new_object());
            dispatch(ctx, id, "change", &init)?;
        }
        ctx.member_set(el, "__userEditStart", Undefined)?;
        implicit(ctx, el)?;
    }
    Ok(true)
}
fn handle(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let mut id = arg(args, 0).clone();
    let key = ctx.coerce_string(arg(args, 1))?;
    let code = ctx.coerce_string(arg(args, 2))?;
    let phase = match arg(args, 3) {
        Value::Str(s) => &**s,
        _ => "",
    };
    let shift = arg(args, 5).boolean_value(ctx);
    let ctrl = arg(args, 6).boolean_value(ctx);
    let alt = arg(args, 7).boolean_value(ctx);
    let meta = arg(args, 8).boolean_value(ctx);
    if (&*key == "Tab" && phase == "keyup") || id.as_num_opt() == Some(0.) {
        let doc = global(ctx, "document")?;
        for key in ["activeElement", "body", "documentElement"] {
            let target = ctx.member_get(&doc, key)?;
            if target.boolean_value(ctx) {
                id = ctx.member_get(&target, "__node")?;
                break;
            }
        }
    }
    let Some(n) = wrappers::node_id(ctx, &id) else {
        return Ok(Undefined);
    };
    let el = creation::document::wrap(ctx, n)?;
    let single = crate::KeyInput::is_character(&primitives::decode_lumen_string(&key));
    let legacy = match &*key {
        "Enter" => 13,
        "Backspace" => 8,
        "Tab" => 9,
        "Escape" => 27,
        "Delete" => 46,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "Home" => 36,
        "End" => 35,
        _ if single => key.to_uppercase().encode_utf16().next().unwrap_or_default(),
        _ => 0,
    };
    let props = |ctx: &mut Ctx, press: bool| -> Js {
        let c = Num(if press && single {
            key.encode_utf16().next().unwrap_or_default()
        } else {
            legacy
        } as f64);
        object(
            ctx,
            &[
                ("shiftKey", Bool(shift)),
                ("ctrlKey", Bool(ctrl)),
                ("altKey", Bool(alt)),
                ("metaKey", Bool(meta)),
                (
                    "location",
                    Num(arg(args, 9).as_num_opt().unwrap_or_default()),
                ),
                ("repeat", Bool(matches!(arg(args, 10), Bool(true)))),
                ("key", Value::str(&*key)),
                ("code", Value::str(&*code)),
                ("keyCode", c.clone()),
                ("which", c.clone()),
                ("charCode", if press { c } else { Num(0.) }),
            ],
        )
    };
    let mut allowed = !matches!(arg(args, 4), Bool(false));
    if phase.is_empty() || phase == "keydown" {
        let p = props(ctx, false)?;
        allowed = dispatch(ctx, &id, "keydown", &p)?;
    }
    if (phase.is_empty() || phase == "keypress")
        && allowed
        && !(ctrl || alt || meta)
        && (single || &*key == "Enter")
    {
        let p = props(ctx, true)?;
        allowed = dispatch(ctx, &id, "keypress", &p)?;
    }
    if (phase.is_empty() || phase == "default") && allowed {
        if &*key == "Tab" {
            return Ok(if focus::advance(ctx, shift)? {
                Bool(true)
            } else {
                Value::str("leave-page")
            });
        }
        if !alt
            && matches!(&*key, "ArrowUp" | "ArrowDown" | "Home" | "End" | " ")
            && tag(ctx, &el) == "select"
        {
            list_box::choose(ctx, n, None, &key, shift, ctrl || meta)?;
        }
        if &*key == "Enter" {
            click(ctx, &el, true)?;
        }
        // Native controls edit their value even when the author also sets
        // contenteditable. The DOM editing path would edit child nodes.
        let editable_host = !(ctrl || alt || meta)
            && has(ctx, &el, "contenteditable")
            && !matches!(tag(ctx, &el).as_str(), "input" | "textarea");
        if editable_host && matches!(&*key, "Delete" | "Backspace") {
            let forward = &*key == "Delete";
            if let Some(plan) = editing::deletion::plan(ctx, &el, forward)? {
                let kind = if forward {
                    "deleteContentForward"
                } else {
                    "deleteContentBackward"
                };
                let ranges = ctx.make_array(vec![plan.range.clone()]);
                let props = object(
                    ctx,
                    &[("inputType", Value::str(kind)), ("targetRanges", ranges)],
                )?;
                if !dispatch(ctx, &id, "beforeinput", &props)? {
                    return Ok(Bool(false));
                }
                if plan.apply(ctx, &el)? {
                    let props = object(ctx, &[("inputType", Value::str(kind))])?;
                    dispatch(ctx, &id, "input", &props)?;
                }
            }
        } else if editable_host && (single || &*key == "Enter") {
            let (kind, text) = if single {
                ("insertText", &*key)
            } else if shift {
                ("insertLineBreak", "\n")
            } else {
                ("insertParagraph", "\n")
            };
            let props = object(
                ctx,
                &[
                    ("inputType", Value::str(kind)),
                    ("data", if single { Value::str(text) } else { Null }),
                ],
            )?;
            if !dispatch(ctx, &id, "beforeinput", &props)? {
                return Ok(Bool(false));
            }
            if editing::insert(ctx, Some(&el), text, shift)? {
                dispatch(ctx, &id, "input", &props)?;
            }
        } else if !(ctrl || alt || meta) && !edit(ctx, &el, &id, &key, single)? {
            return Ok(Bool(false));
        }
    }
    if phase.is_empty() || phase == "keyup" {
        let p = props(ctx, false)?;
        if dispatch(ctx, &id, "keyup", &p)? && allowed && &*key == " " {
            click(ctx, &el, false)?;
        }
    }
    Ok(Bool(allowed))
}
pub(super) fn install(ctx: &mut Ctx, _g: &Value) -> Js<()> {
    let f = ctx.new_native_fn("__handleKeyInput", 6, Rc::new(handle));
    set_host_value(ctx, "__handleKeyInput", f)
}
