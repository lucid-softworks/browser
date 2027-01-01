//! Browser identity, transient user activation and contact picker.
use super::*;
const PROPERTIES: [&str; 5] = ["address", "email", "icon", "name", "tel"];

pub(super) fn activation(ctx: &mut Ctx, sticky: bool) -> Js {
    let Some(Num(stamp)) = ctx.realm_value_for_host(&ctx.global_this(), "browser.activationStamp")
    else {
        return Ok(Bool(false));
    };
    if sticky {
        return Ok(Bool(true));
    }
    let now = if global(ctx, "__loopNow")?.is_callable() {
        call(ctx, "__loopNow", &[])?
    } else {
        let date = global(ctx, "Date")?;
        invoke(ctx, &date, "now", &[])?
    };
    Ok(Bool(now.as_num_opt().unwrap_or_default() - stamp < 5000.))
}
/// Consumption expires transient activation while retaining sticky activation.
pub(super) fn consume_activation(ctx: &mut Ctx) -> Js<bool> {
    if !activation(ctx, false)?.boolean_value(ctx) {
        return Ok(false);
    }
    ctx.set_realm_value_for_host(
        &ctx.global_this(),
        "browser.activationStamp",
        Num(f64::NEG_INFINITY),
    );
    Ok(true)
}
fn deliver(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let [mock, list, properties, Bool(multiple), resolve, ..] = args else {
        return Ok(Undefined);
    };
    ctx.member_set(mock, "busy", Bool(false))?;
    let mut count = ctx
        .member_get(list, "length")?
        .as_num_opt()
        .unwrap_or_default() as usize;
    if !multiple {
        count = count.min(1)
    }
    let mut rows = Vec::new();
    for i in 0..count {
        let contact = ctx.member_get(list, &i.to_string())?;
        let row = Value::Obj(ctx.new_object());
        for key in PROPERTIES {
            if invoke(ctx, properties, "indexOf", &[Value::str(key)])?
                .as_num_opt()
                .is_some_and(|n| n >= 0.)
            {
                let v = if contact.boolean_value(ctx) {
                    ctx.member_get(&contact, key)?
                } else {
                    Null
                };
                let v = if matches!(v, Null | Undefined) {
                    ctx.make_array(vec![])
                } else {
                    v
                };
                ctx.member_set(&row, key, v)?;
            }
        }
        rows.push(row);
    }
    let rows = ctx.make_array(rows);
    ctx.invoke(resolve.clone(), Undefined, &[rows])
}
fn select(ctx: &mut Ctx, args: &[Value]) -> Js {
    let top = global(ctx, "top")?;
    if top.boolean_value(ctx) && !ctx.values_strict_equal(&top, &ctx.global_this()) {
        return Err(exception(
            ctx,
            "InvalidStateError",
            "The contacts API can only be used in the top-level frame.",
        ));
    }
    let nav = global(ctx, "navigator")?;
    let ua = ctx.member_get(&nav, "userActivation")?;
    if !ua.boolean_value(ctx) || !flag(ctx, &ua, "isActive")? {
        return Err(exception(
            ctx,
            "SecurityError",
            "The contacts API requires a user gesture.",
        ));
    }
    let props = arg(args, 0);
    if !ctx.is_array_value(props)? {
        return Err(ctx.make_error("TypeError", "At least one property must be provided."));
    }
    let n = ctx
        .member_get(props, "length")?
        .as_num_opt()
        .unwrap_or_default() as usize;
    if n == 0 {
        return Err(ctx.make_error("TypeError", "At least one property must be provided."));
    }
    for i in 0..n {
        let v = ctx.member_get(props, &i.to_string())?;
        let name = ctx.coerce_string(&v)?;
        if !PROPERTIES.contains(&name.as_ref()) {
            return Err(ctx.make_error("TypeError", format!("Invalid contact property: {name}")));
        }
    }
    let mock = global(ctx, "__contactsMock")?;
    if mock.boolean_value(ctx) && flag(ctx, &mock, "busy")? {
        return Err(exception(
            ctx,
            "InvalidStateError",
            "Contacts are already being selected.",
        ));
    }
    if !mock.boolean_value(ctx)
        || !flag(ctx, &mock, "configured")?
        || matches!(ctx.member_get(&mock, "contacts")?, Null)
    {
        return Err(ctx.make_error("TypeError", "The contacts picker could not be opened."));
    }
    ctx.member_set(&mock, "busy", Bool(true))?;
    let options = arg(args, 1);
    let multiple = options.boolean_value(ctx) && flag(ctx, options, "multiple")?;
    let list = ctx.member_get(&mock, "contacts")?;
    // Bound arguments keep pending picker state visible to the realm's GC.
    let executor = ctx.new_native_fn(
        "",
        2,
        Rc::new(|ctx, _, args| {
            let f = ctx.new_native_fn("", 0, Rc::new(deliver));
            let mut bound = vec![Undefined];
            bound.extend_from_slice(args);
            let callback = bind(ctx, f, &bound)?;
            call(ctx, "setTimeout", &[callback, Num(0.)])
        }),
    );
    let f = bind(
        ctx,
        executor,
        &[Undefined, mock, list, props.clone(), Bool(multiple)],
    )?;
    let p = global(ctx, "Promise")?;
    ctx.construct_value(p, &[f])
}
fn operation(ctx: &mut Ctx, _: Value, op: &str, args: &[Value]) -> Js {
    match op {
        "getProperties" => {
            let props = ctx.make_array(PROPERTIES.into_iter().map(Value::str).collect());
            promise(ctx, Ok(props))
        }
        "select" => match select(ctx, args) {
            Ok(p) => Ok(p),
            Err(e) => promise(ctx, Err(e)),
        },
        "javaEnabled" => Ok(Bool(false)),
        "watchPosition" => Ok(Num(0.)),
        "sendBeacon" => {
            let base = global(ctx, "location")
                .and_then(|v| ctx.member_get(&v, "href"))
                .unwrap_or(Null);
            let s = Value::str(ctx.coerce_string(arg(args, 0))?);
            if !url::valid(ctx, &[s, base])? {
                return Err(ctx.make_error("TypeError","Failed to execute 'sendBeacon' on 'Navigator': The URL argument is ill-formed."));
            }
            Ok(Bool(true))
        }
        _ => Ok(Undefined),
    }
}
// Browser has no inline PDF viewer. Expose the empty legacy collections
// so callers can still probe for a plugin or MIME type by name.
fn plugin_collections(ctx: &mut Ctx, nav: &Value) -> Js<()> {
    let api = wrappers::Interfaces::new(ctx)?;
    let array = prototype(ctx, "Array")?;
    let values = ctx.member_get(&array, "values")?;
    for (key, class) in [("plugins", "PluginArray"), ("mimeTypes", "MimeTypeArray")] {
        api.install(ctx, class, None, true)?;
        let proto = prototype(ctx, class)?;
        let list = ctx.new_object_with_proto(&proto);
        install_iterator(ctx, &proto, values.clone())?;
        for (method, arity) in [("length", 0), ("item", 1), ("namedItem", 1), ("refresh", 0)] {
            if method == "refresh" && key != "plugins" {
                continue;
            }
            let receiver = lumen::embed::WeakObject::new(&list);
            let f = ctx.new_native_fn(
                method,
                arity,
                Rc::new(move |ctx, obj, args| {
                    if !receiver
                        .as_ref()
                        .and_then(|w| w.upgrade())
                        .is_some_and(|v| ctx.values_strict_equal(&obj, &v))
                    {
                        return Err(ctx.make_error("TypeError", "Illegal invocation"));
                    }
                    match method {
                        "length" => Ok(Num(0.)),
                        "refresh" => Ok(Undefined),
                        _ => {
                            let value = args.first().ok_or_else(|| {
                                ctx.make_error("TypeError", "Expected one argument")
                            })?;
                            if method == "item" {
                                ctx.coerce_number(value)?;
                            } else {
                                ctx.coerce_string(value)?;
                            }
                            Ok(Null)
                        }
                    }
                }),
            );
            if method == "length" {
                ctx.define_accessor_value(&proto, method, Some(f), None, true);
            } else {
                ctx.member_set(&proto, method, f)?;
            }
        }
        ctx.member_set(nav, key, list)?;
    }
    Ok(())
}
pub(crate) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    let mock = object(
        ctx,
        &[
            ("configured", Bool(false)),
            ("contacts", Null),
            ("busy", Bool(false)),
        ],
    )?;
    set_host_value(ctx, "__contactsMock", mock)?;
    let ctor = constructor(ctx, "WebContactsTest", 0, |_, _, _| Ok(Undefined))?;
    let p = ctx.member_get(&ctor, "prototype")?;
    methods(ctx, &p, &[("setSelectedContacts", 1)], |ctx, _, _, args| {
        let mock = global(ctx, "__contactsMock")?;
        ctx.member_set(&mock, "configured", Bool(true))?;
        ctx.member_set(&mock, "contacts", arg(args, 0).clone())?;
        Ok(Undefined)
    })?;
    ctx.member_set(g, "WebContactsTest", ctor)?;
    let ua = browser_identity::user_agent();
    wrappers::Interfaces::new(ctx)?.install(ctx, "Navigator", None, true)?;
    let nav = instance(ctx, "Navigator")?;
    for (k, v) in [
        ("userAgent", Value::str(ua)),
        (
            "appVersion",
            Value::str(ua.strip_prefix("Mozilla/").unwrap_or(ua)),
        ),
        ("appName", Value::str("Netscape")),
        ("appCodeName", Value::str("Mozilla")),
        ("product", Value::str("Gecko")),
        ("platform", Value::str(browser_identity::NAVIGATOR_PLATFORM)),
        ("vendor", Value::str("")),
        ("vendorSub", Value::str("")),
        ("language", Value::str("en-US")),
    ] {
        ctx.member_set(&nav, k, v)?;
    }
    let langs = ctx.make_array(vec![Value::str("en-US"), Value::str("en")]);
    for (k, v) in [
        ("languages", langs),
        ("onLine", Bool(true)),
        ("cookieEnabled", Bool(true)),
        ("doNotTrack", Null),
        ("maxTouchPoints", Num(0.)),
        ("hardwareConcurrency", Num(8.)),
        ("deviceMemory", Num(8.)),
        ("webdriver", Bool(false)),
    ] {
        ctx.member_set(&nav, k, v)?;
    }
    plugin_collections(ctx, &nav)?;
    let active = Value::Obj(ctx.new_object());
    for (k, sticky) in [("isActive", false), ("hasBeenActive", true)] {
        let f = ctx.new_native_fn(k, 0, Rc::new(move |ctx, _, _| activation(ctx, sticky)));
        ctx.define_accessor_value(&active, k, Some(f), None, true);
    }
    ctx.member_set(&nav, "userActivation", active)?;
    methods(
        ctx,
        &nav,
        &[
            ("javaEnabled", 0),
            ("sendBeacon", 1),
            ("registerProtocolHandler", 0),
            ("unregisterProtocolHandler", 0),
        ],
        operation,
    )?;
    let clipboard = Value::Obj(ctx.new_object());
    ctx.member_set(&nav, "clipboard", clipboard)?;
    let contacts = Value::Obj(ctx.new_object());
    methods(
        ctx,
        &contacts,
        &[("getProperties", 0), ("select", 2)],
        operation,
    )?;
    ctx.member_set(&nav, "contacts", contacts)?;
    let geo = Value::Obj(ctx.new_object());
    methods(
        ctx,
        &geo,
        &[
            ("getCurrentPosition", 0),
            ("watchPosition", 0),
            ("clearWatch", 0),
        ],
        operation,
    )?;
    ctx.member_set(&nav, "geolocation", geo)?;
    ctx.member_set(g, "navigator", nav)
}
