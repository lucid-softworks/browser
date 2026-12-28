//! Form constraint validation uses live control values. Invalid event listeners
//! may remove controls or change their values, so snapshot failures first.
use super::*;
use activation::{control_type, forms};

#[derive(Default)]
struct Flags {
    value_missing: bool,
    type_mismatch: bool,
    pattern_mismatch: bool,
    range_underflow: bool,
    range_overflow: bool,
    step_mismatch: bool,
    too_short: bool,
    too_long: bool,
    custom_error: bool,
}

impl Flags {
    fn check_length(&mut self, ctx: &mut Ctx, el: &Value) -> Js<()> {
        let id = controls::node(ctx, el)?;
        if !host_state(ctx).doc.borrow().get(id).value_user_edited {
            return Ok(());
        }
        let textarea = tag(ctx, el) == "textarea";
        if !textarea
            && !matches!(
                control_type(ctx, el, "text").as_str(),
                "text" | "search" | "tel" | "url" | "email" | "password"
            )
        {
            return Ok(());
        }
        let value = field(ctx, el, "value")?;
        // The textarea API value counts a CRLF pair as one line break.
        let mut text = primitives::decode_lumen_string(&value);
        if textarea {
            text = text.replace("\r\n", "\n");
        }
        let length = text.encode_utf16().count() as f64;
        let min = number(ctx, el, "minLength")?;
        let max = number(ctx, el, "maxLength")?;
        self.too_short = length > 0. && length < min;
        self.too_long = max >= 0. && length > max;
        Ok(())
    }
    fn valid(&self) -> bool {
        !(self.value_missing
            || self.type_mismatch
            || self.pattern_mismatch
            || self.range_underflow
            || self.range_overflow
            || self.step_mismatch
            || self.too_short
            || self.too_long
            || self.custom_error)
    }
}

fn candidate(ctx: &mut Ctx, el: &Value) -> Js<bool> {
    let id = controls::node(ctx, el)?;
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    let dom::NodeData::Element(e) = &doc.get(id).data else {
        return Ok(false);
    };
    let ty = input::kind(e);
    let barred = match e.tag.as_str() {
        "input" => {
            matches!(ty.as_str(), "hidden" | "button" | "reset") || e.attrs.contains_key("readonly")
        }
        "button" => matches!(ty.as_str(), "button" | "reset"),
        "textarea" => e.attrs.contains_key("readonly"),
        "select" => false,
        _ => true,
    };
    if barred || doc.control_disabled(id) || clear::disabled_by_fieldset(&doc, id) {
        return Ok(false);
    }
    let mut parent = doc.get(id).parent;
    while let Some(p) = parent {
        if matches!(&doc.get(p).data,dom::NodeData::Element(e) if e.tag=="datalist") {
            return Ok(false);
        }
        parent = doc.get(p).parent;
    }
    Ok(true)
}

fn pattern_mismatch(ctx: &mut Ctx, el: &Value, values: &[&str]) -> Js<bool> {
    let Value::Str(pattern) = attr(ctx, el, "pattern")? else {
        return Ok(false);
    };
    let ctor = global(ctx, "RegExp")?;
    let flags = Value::str("v");
    // Check the supplied expression before grouping to prevent unmatched
    // parentheses from closing the whole-value anchor group.
    if ctx
        .construct_value(ctor.clone(), &[Value::str(pattern.clone()), flags.clone()])
        .is_err()
    {
        return Ok(false);
    }
    let re = ctx.construct_value(ctor, &[Value::str(format!("^(?:{pattern})$")), flags])?;
    for value in values {
        if !invoke(ctx, &re, "test", &[Value::str(*value)])?.boolean_value(ctx) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn email(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".!#$%&'*+-/=?^_`{|}~".contains(&b))
        && domain.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn radio_missing(ctx: &mut Ctx, el: &Value) -> Js<bool> {
    if !attr(ctx, el, "name")?.boolean_value(ctx) {
        return Ok(false);
    }
    let mut required = false;
    for radio in activation::radio_group(ctx, el)? {
        if flag(ctx, &radio, "checked")? {
            return Ok(false);
        }
        required |= has(ctx, &radio, "required");
    }
    Ok(required)
}

fn select_missing(ctx: &mut Ctx, el: &Value) -> Js<bool> {
    let id = controls::node(ctx, el)?;
    let placeholder = {
        let state = host_state(ctx);
        let doc = state.doc.borrow();
        let selected = doc.selected_options(id);
        let Some(&first) = selected.first() else {
            return Ok(true);
        };
        let dom::NodeData::Element(data) = &doc.get(id).data else {
            return Ok(false);
        };
        // Only the first direct option in a one-row, single-selection list
        // can be the placeholder. Other empty-valued options are choices.
        !data.attrs.contains_key("multiple")
            && !data
                .attrs
                .get("size")
                .is_some_and(|v| v.parse::<u32>().is_ok_and(|n| n > 1))
            && doc.get(first).parent == Some(id)
            && doc.select_options(id).first() == Some(&first)
    };
    Ok(placeholder && field(ctx, el, "value")?.is_empty())
}

fn flags(ctx: &mut Ctx, el: &Value) -> Js<Flags> {
    let mut result = Flags {
        custom_error: flag(ctx, el, "__customValidity")?,
        ..Flags::default()
    };
    result.check_length(ctx, el)?;
    let required = has(ctx, el, "required");
    let tag = tag(ctx, el);
    match tag.as_str() {
        "select" => {
            result.value_missing = required && select_missing(ctx, el)?;
            return Ok(result);
        }
        "textarea" => {
            result.value_missing =
                required && candidate(ctx, el)? && field(ctx, el, "value")?.is_empty();
            return Ok(result);
        }
        "input" => {}
        _ => return Ok(result),
    }
    let kind = control_type(ctx, el, "text");
    let value = field(ctx, el, "value")?;
    result.value_missing = match kind.as_str() {
        "hidden" | "button" | "submit" | "reset" | "image" | "color" | "range" => false,
        "checkbox" => required && !flag(ctx, el, "checked")?,
        "radio" => radio_missing(ctx, el)?,
        "file" => {
            required && {
                let files = ctx.member_get(el, "files")?;
                !flag(ctx, &files, "length")?
            }
        }
        _ => required && value.is_empty() && candidate(ctx, el)?,
    };
    if value.is_empty() {
        return Ok(result);
    }
    if matches!(
        kind.as_str(),
        "text" | "search" | "url" | "tel" | "email" | "password"
    ) {
        let values: Vec<_> = if kind == "email" && has(ctx, el, "multiple") {
            value.split(',').collect()
        } else {
            vec![value.as_ref()]
        };
        result.pattern_mismatch = pattern_mismatch(ctx, el, &values)?;
        result.type_mismatch = match kind.as_str() {
            "url" => wurl::Url::parse(&value).is_err(),
            "email" => values.iter().any(|v| !email(v)),
            _ => false,
        };
    } else {
        let id = controls::node(ctx, el)?;
        let state = host_state(ctx);
        let doc = state.doc.borrow();
        if let dom::NodeData::Element(e) = &doc.get(id).data {
            let bounds = input::constraints::evaluate(e, &kind, &value);
            result.range_underflow = bounds.underflow;
            result.range_overflow = bounds.overflow;
            result.step_mismatch = bounds.step_mismatch;
        }
    }
    Ok(result)
}

fn check(ctx: &mut Ctx, el: Value, op: &'static str, args: &[Value]) -> Js {
    if op == "setCustomValidity" {
        let message = ctx.coerce_string(arg(args, 0))?;
        hidden(ctx, &el, "__customValidity", Value::str(message))?;
        return Ok(Undefined);
    }
    let mut failures = Vec::new();
    if tag(ctx, &el) == "form" {
        let root = invoke(ctx, &el, "getRootNode", &[])?;
        let controls = invoke(
            ctx,
            &root,
            "querySelectorAll",
            &[Value::str("input,button,select,textarea")],
        )?;
        for control in items(ctx, &controls)? {
            let owner = forms::owner(ctx, &control)?;
            if ctx.values_strict_equal(&owner, &el)
                && candidate(ctx, &control)?
                && !flags(ctx, &control)?.valid()
            {
                failures.push(control)
            }
        }
    } else if candidate(ctx, &el)? && !flags(ctx, &el)?.valid() {
        failures.push(el)
    }
    let mut focus = None;
    for control in &failures {
        let ev = event(ctx, "Event", "invalid", &[("cancelable", Bool(true))])?;
        let uncanceled = invoke(ctx, control, "dispatchEvent", &[ev])?.boolean_value(ctx);
        if uncanceled && op == "reportValidity" && focus.is_none() {
            focus = Some(control)
        }
    }
    if let Some(control) = focus {
        invoke(ctx, control, "focus", &[])?;
    }
    Ok(Bool(failures.is_empty()))
}

// Keep a single object per control. The accessors read current values, including
// mutations made through attributes, without triggering validation events.
fn validity(ctx: &mut Ctx, el: Value, _: &[Value]) -> Js {
    let cached = ctx.member_get(&el, "__controlValidity")?;
    if !matches!(cached, Undefined) {
        return Ok(cached);
    }
    let state = object(ctx, &[])?;
    hidden(ctx, &state, "__control", el.clone())?;
    let proto = prototype(ctx, "ValidityState")?;
    collections::reflect(ctx, "setPrototypeOf", &[state.clone(), proto])?;
    hidden(ctx, &el, "__controlValidity", state.clone())?;
    Ok(state)
}

fn install_state(ctx: &mut Ctx) -> Js<()> {
    let proto = prototype(ctx, "ValidityState")?;
    for key in [
        "valid",
        "valueMissing",
        "patternMismatch",
        "typeMismatch",
        "rangeUnderflow",
        "rangeOverflow",
        "stepMismatch",
        "customError",
        "badInput",
        "tooShort",
        "tooLong",
    ] {
        let get = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, obj, _| {
                let el = ctx.member_get(&obj, "__control")?;
                let state = flags(ctx, &el)?;
                Ok(Bool(match key {
                    "valid" => state.valid(),
                    "valueMissing" => state.value_missing,
                    "patternMismatch" => state.pattern_mismatch,
                    "typeMismatch" => state.type_mismatch,
                    "rangeUnderflow" => state.range_underflow,
                    "rangeOverflow" => state.range_overflow,
                    "stepMismatch" => state.step_mismatch,
                    "tooShort" => state.too_short,
                    "tooLong" => state.too_long,
                    "customError" => state.custom_error,
                    _ => false,
                }))
            }),
        );
        ctx.define_accessor_value(&proto, key, Some(get), None, true);
    }
    Ok(())
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    install_state(ctx)?;
    for kind in [
        "HTMLFormElement",
        "HTMLInputElement",
        "HTMLTextAreaElement",
        "HTMLSelectElement",
        "HTMLButtonElement",
        "HTMLFieldSetElement",
        "HTMLOutputElement",
        "HTMLObjectElement",
    ] {
        let proto = prototype(ctx, kind)?;
        methods(
            ctx,
            &proto,
            &[("checkValidity", 0), ("reportValidity", 0)],
            check,
        )?;
        if kind != "HTMLFormElement" {
            let getter = ctx.new_native_fn("get validity", 0, Rc::new(validity));
            ctx.define_accessor_value(&proto, "validity", Some(getter), None, true);
            methods(ctx, &proto, &[("setCustomValidity", 1)], check)?;
            let will_validate = ctx.new_native_fn(
                "get willValidate",
                0,
                Rc::new(|ctx, el, _| candidate(ctx, &el).map(Bool)),
            );
            ctx.define_accessor_value(&proto, "willValidate", Some(will_validate), None, true);
        }
    }
    Ok(())
}
