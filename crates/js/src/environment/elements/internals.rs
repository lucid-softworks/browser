use super::*;
const FLAGS:&str="valueMissing typeMismatch patternMismatch tooLong tooShort rangeUnderflow rangeOverflow stepMismatch badInput customError";
fn get(ctx: &mut Ctx, obj: Value, k: &str) -> Js {
    if !flag(ctx, &obj, "__formAssociated")? {
        return Err(exception(
            ctx,
            "NotSupportedError",
            "Expected a form-associated custom element.",
        ));
    }
    let host = ctx.member_get(&obj, "__host")?;
    match k {
        "form" => activation::forms::owner(ctx, &host),
        "labels" => {
            let id = field(ctx, &host, "id")?;
            let mut labels = vec![];
            if !id.is_empty() {
                for label in query(ctx, "label")? {
                    if matches!(attr(ctx,&label,"for")?,Value::Str(v) if &*v==id.as_ref()) {
                        labels.push(label)
                    }
                }
            }
            let mut node = ctx.member_get(&host, "parentNode")?;
            while node.as_obj().is_some() {
                if tag(ctx, &node) == "label" {
                    labels.push(node);
                    break;
                }
                node = ctx.member_get(&node, "parentNode")?;
            }
            Ok(ctx.make_array(labels))
        }
        "willValidate" => Ok(Bool(!has(ctx, &host, "disabled"))),
        "validity" => ctx.member_get(&obj, "__validity"),
        _ => ctx.member_get(&obj, "__message"),
    }
}
fn operation(ctx: &mut Ctx, obj: Value, op: &'static str, args: &[Value]) -> Js {
    if !flag(ctx, &obj, "__formAssociated")? {
        return Err(exception(
            ctx,
            "NotSupportedError",
            "Expected a form-associated custom element.",
        ));
    }
    let host = ctx.member_get(&obj, "__host")?;
    let validity = ctx.member_get(&obj, "__validity")?;
    let input = arg(args, 0);
    match op {
        "setFormValue" => {
            let state = arg(args, 1);
            ctx.member_set(&host, "__formValue", input.clone())?;
            ctx.member_set(
                &host,
                "__formState",
                if matches!(state, Undefined) {
                    input
                } else {
                    state
                }
                .clone(),
            )?;
        }
        "setValidity" => {
            let flags = dictionary(ctx, input)?;
            let mut invalid = false;
            for k in FLAGS.split_whitespace() {
                let on = flag(ctx, &flags, k)?;
                invalid |= on;
                ctx.member_set(&validity, k, Bool(on))?;
            }
            ctx.member_set(&validity, "valid", Bool(!invalid))?;
            let message = arg(args, 1);
            let message = if invalid && message.boolean_value(ctx) {
                Value::str(ctx.coerce_string(message)?)
            } else {
                Value::str("")
            };
            hidden(ctx, &obj, "__message", message.clone())?;
            let anchor = arg(args, 2);
            let valid_anchor = anchor.boolean_value(ctx);
            ctx.member_set(
                &obj,
                "validationAnchor",
                if valid_anchor { anchor.clone() } else { Null },
            )?;
            if invalid && !message.boolean_value(ctx) {
                return Err(ctx.make_error(
                    "TypeError",
                    "A validation message is required when invalid.",
                ));
            }
        }
        _ => {
            let valid = flag(ctx, &validity, "valid")?;
            if !valid {
                let ev = event(ctx, "Event", "invalid", &[("cancelable", Bool(true))])?;
                invoke(ctx, &host, "dispatchEvent", &[ev])?;
            }
            return Ok(Bool(valid));
        }
    }
    Ok(Undefined)
}
pub(super) fn attach(ctx: &mut Ctx, el: &Value) -> Js {
    let name = tag(ctx, el);
    let registry = global(ctx, "customElements")?;
    let ctor = invoke(ctx, &registry, "get", &[Value::str(name)])?;
    if !ctor.is_callable() {
        return Err(exception(
            ctx,
            "NotSupportedError",
            "Expected a custom element.",
        ));
    }
    if flag(ctx, el, "__internals")? {
        return Err(exception(
            ctx,
            "NotSupportedError",
            "ElementInternals already attached.",
        ));
    }
    let validity = object(ctx, &[("valid", Bool(true))])?;
    for k in FLAGS.split_whitespace() {
        ctx.member_set(&validity, k, Bool(false))?;
    }
    let set = global(ctx, "Set")?;
    let states = ctx.construct_value(set, &[])?;
    let shadow = ctx.member_get(el, "shadowRoot")?;
    let has_shadow = shadow.boolean_value(ctx);
    let proto = prototype(ctx, "ElementInternals")?;
    let obj = ctx.new_object_with_proto(&proto);
    let defaults = ctx.new_object_with_proto(&Null);
    hidden(ctx, &obj, "__ariaDefaults", defaults)?;
    hidden(ctx, &obj, "states", states)?;
    hidden(
        ctx,
        &obj,
        "shadowRoot",
        if has_shadow { shadow } else { Null },
    )?;
    let form_associated = matches!(ctx.member_get(&ctor, "formAssociated")?, Bool(true));
    hidden(ctx, &obj, "__formAssociated", Bool(form_associated))?;
    hidden(ctx, &obj, "__host", el.clone())?;
    hidden(ctx, &obj, "__validity", validity)?;
    hidden(ctx, &obj, "__message", Value::str(""))?;
    for k in [
        "form",
        "labels",
        "willValidate",
        "validity",
        "validationMessage",
    ] {
        let get = ctx.new_native_fn(
            &format!("get {k}"),
            0,
            Rc::new(move |ctx, obj, _| get(ctx, obj, k)),
        );
        ctx.define_accessor_value(&obj, k, Some(get), None, true);
    }
    methods(
        ctx,
        &obj,
        &[
            ("setFormValue", 2),
            ("setValidity", 3),
            ("checkValidity", 0),
            ("reportValidity", 0),
        ],
        operation,
    )?;
    hidden(ctx, el, "__internals", obj.clone())?;
    Ok(obj)
}

// Internal accessibility defaults are independent of the host's content attributes.
fn defaults(ctx: &mut Ctx, obj: &Value) -> Js {
    let table = ctx.member_get(obj, "__ariaDefaults")?;
    if table.as_obj().is_none() {
        return Err(ctx.make_error("TypeError", "Illegal invocation"));
    }
    Ok(table)
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let proto = prototype(ctx, "ElementInternals")?;
    for (name, reference) in aria::ATTRIBUTES
        .iter()
        .map(|&n| (n, false))
        .chain(references::PROPERTIES.iter().map(|&(n, _)| (n, true)))
    {
        let get = ctx.new_native_fn(
            &format!("get {name}"),
            0,
            Rc::new(move |ctx, obj, _| {
                let table = defaults(ctx, &obj)?;
                let value = ctx.member_get(&table, name)?;
                Ok(if matches!(value, Undefined) {
                    Null
                } else {
                    value
                })
            }),
        );
        let set = ctx.new_native_fn(
            &format!("set {name}"),
            1,
            Rc::new(move |ctx, obj, args| {
                let table = defaults(ctx, &obj)?;
                let input = arg(args, 0);
                let value = if matches!(input, Null | Undefined) {
                    Null
                } else if !reference {
                    Value::str(ctx.coerce_string(input)?)
                } else if name.ends_with("Elements") {
                    let values = references::elements(ctx, input, true)?;
                    let array = ctx.make_array(values);
                    let object = global(ctx, "Object")?;
                    invoke(ctx, &object, "freeze", &[array])?
                } else {
                    aria::receiver(ctx, input)?;
                    input.clone()
                };
                ctx.member_set(&table, name, value)?;
                Ok(Undefined)
            }),
        );
        ctx.define_accessor_value(&proto, name, Some(get), Some(set), true);
    }
    Ok(())
}
