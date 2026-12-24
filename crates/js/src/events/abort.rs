//! DOM exceptions and cancellation signals. Pending callbacks retain their
//! arguments through Lumen bound functions so they remain visible to GC.
use super::*;
const CODES: &[(&str, u8)] = &[
    ("INDEX_SIZE_ERR", 1),
    ("DOMSTRING_SIZE_ERR", 2),
    ("HIERARCHY_REQUEST_ERR", 3),
    ("WRONG_DOCUMENT_ERR", 4),
    ("INVALID_CHARACTER_ERR", 5),
    ("NO_DATA_ALLOWED_ERR", 6),
    ("NO_MODIFICATION_ALLOWED_ERR", 7),
    ("NOT_FOUND_ERR", 8),
    ("NOT_SUPPORTED_ERR", 9),
    ("INUSE_ATTRIBUTE_ERR", 10),
    ("INVALID_STATE_ERR", 11),
    ("SYNTAX_ERR", 12),
    ("INVALID_MODIFICATION_ERR", 13),
    ("NAMESPACE_ERR", 14),
    ("INVALID_ACCESS_ERR", 15),
    ("VALIDATION_ERR", 16),
    ("TYPE_MISMATCH_ERR", 17),
    ("SECURITY_ERR", 18),
    ("NETWORK_ERR", 19),
    ("ABORT_ERR", 20),
    ("URL_MISMATCH_ERR", 21),
    ("QUOTA_EXCEEDED_ERR", 22),
    ("TIMEOUT_ERR", 23),
    ("INVALID_NODE_TYPE_ERR", 24),
    ("DATA_CLONE_ERR", 25),
];
fn code(name: &str) -> u8 {
    match name {
        "IndexSizeError" => 1,
        "HierarchyRequestError" => 3,
        "WrongDocumentError" => 4,
        "InvalidCharacterError" => 5,
        "NoModificationAllowedError" => 7,
        "NotFoundError" => 8,
        "NotSupportedError" => 9,
        "InUseAttributeError" => 10,
        "InvalidStateError" => 11,
        "SyntaxError" => 12,
        "InvalidModificationError" => 13,
        "NamespaceError" => 14,
        "InvalidAccessError" => 15,
        "TypeMismatchError" => 17,
        "SecurityError" => 18,
        "NetworkError" => 19,
        "AbortError" => 20,
        "URLMismatchError" => 21,
        "QuotaExceededError" => 22,
        "TimeoutError" => 23,
        "InvalidNodeTypeError" => 24,
        "DataCloneError" => 25,
        _ => 0,
    }
}

fn init_exception(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let string = |ctx: &mut Ctx, index, default: &str| match arg(args, index) {
        Undefined => Ok(Value::str(default)),
        value => ctx.coerce_string(value).map(|v| Value::Str(v.into())),
    };
    let message = string(ctx, 1, "")?;
    let name = string(ctx, 2, "Error")?;
    let data = ctx.new_object_with_proto(&Null);
    let number = code(&name.to_rust_string_lossy(ctx));
    ctx.member_set(&data, "code", Num(number.into()))?;
    ctx.member_set(&data, "name", name)?;
    ctx.member_set(&data, "message", message.clone())?;
    wrappers::hidden(ctx, obj, "__dom", data)?;
    let error = ctx.construct_value(root(ctx, "events.Error"), &[message])?;
    let stack = ctx.member_get(&error, "stack")?;
    wrappers::hidden(ctx, obj, "stack", stack)?;
    Ok(Undefined)
}

fn reason(ctx: &mut Ctx, timeout: bool) -> Js {
    let (name, msg) = if timeout {
        ("TimeoutError", "The operation timed out.")
    } else {
        ("AbortError", "The operation was aborted.")
    };
    ctx.construct_value(
        root(ctx, "events.DOMException"),
        &[Value::str(msg), Value::str(name)],
    )
}

fn abort(ctx: &mut Ctx, signal: &Value, cause: &Value) -> Js {
    if flag(ctx, signal, "aborted")? {
        return Ok(Undefined);
    }
    let cause = if matches!(cause, Undefined) {
        reason(ctx, false)?
    } else {
        cause.clone()
    };
    let data = ctx.member_get(signal, "__abort")?;
    ctx.member_set(&data, "reason", cause)?;
    ctx.member_set(&data, "aborted", Bool(true))?;
    let event = construct(ctx, "Event", "abort", &Undefined)?;
    dispatch::dispatch(ctx, signal, &event)?;
    Ok(Undefined)
}

fn combine(ctx: &mut Ctx, signal: &Value, input: &Value) -> Js<()> {
    let list = ctx.invoke(
        root(ctx, "events.from"),
        root(ctx, "events.Array"),
        std::slice::from_ref(input),
    )?;
    let n = ctx
        .member_get(&list, "length")?
        .as_num_opt()
        .unwrap_or_default() as usize;
    let mut sources = Vec::new();
    for i in 0..n {
        let source = ctx.member_get_index(&list, i)?;
        if flag(ctx, &source, "aborted")? {
            let cause = ctx.member_get(&source, "reason")?;
            abort(ctx, signal, &cause)?;
            return Ok(());
        }
        sources.push(source);
    }
    let callback = ctx.new_native_fn(
        "followAbort",
        1,
        Rc::new(|ctx, signal, args| {
            let cause = ctx.member_get(arg(args, 0), "reason")?;
            abort(ctx, &signal, &cause)
        }),
    );
    let opts = ctx.new_object_with_proto(&Null);
    ctx.member_set(&opts, "once", Bool(true))?;
    for source in sources {
        let method = ctx.member_get(&source, "addEventListener")?;
        let bound = ctx.invoke(
            root(ctx, "events.bind"),
            callback.clone(),
            &[signal.clone(), source.clone()],
        )?;
        ctx.invoke(method, source, &[Value::str("abort"), bound, opts.clone()])?;
    }
    Ok(())
}

fn static_method(ctx: &mut Ctx, op: &str, value: &Value) -> Js {
    let signal = ctx.construct_value(root(ctx, "events.AbortSignal"), &[])?;
    match op {
        "abort" => {
            abort(ctx, &signal, value)?;
        }
        "timeout" => {
            let delay = ctx.coerce_number(value)?;
            let callback = ctx.new_native_fn(
                "timeout",
                0,
                Rc::new(|ctx, signal, _| {
                    let cause = reason(ctx, true)?;
                    abort(ctx, &signal, &cause)
                }),
            );
            let bound = ctx.invoke(
                root(ctx, "events.bind"),
                callback,
                std::slice::from_ref(&signal),
            )?;
            ctx.invoke(root(ctx, "events.timer"), Undefined, &[bound, Num(delay)])?;
        }
        _ => combine(ctx, &signal, value)?,
    }
    Ok(signal)
}

pub(super) fn install(ctx: &mut Ctx, factory: &Value) -> Js<()> {
    let api = wrappers::Interfaces::new(ctx)?;
    let g = ctx.global_this();
    let error = ctx.member_get(&g, "Error")?;
    let array = ctx.member_get(&g, "Array")?;
    let from = ctx.member_get(&array, "from")?;
    let timer = ctx.member_get(&g, "setTimeout")?;
    for (key, v) in [
        ("events.Error", error.clone()),
        ("events.Array", array),
        ("events.from", from),
        ("events.timer", timer),
    ] {
        ctx.set_realm_value_for_host(&g, key, v);
    }
    for (name, key) in [
        ("DOMException", "events.DOMException"),
        ("AbortSignal", "events.AbortSignal"),
        ("AbortController", "events.AbortController"),
    ] {
        let init = ctx.new_native_fn(
            name,
            3,
            Rc::new(move |ctx, _, args| {
                let obj = arg(args, 0);
                match name {
                    "DOMException" => return init_exception(ctx, obj, args),
                    "AbortSignal" => {
                        let data = ctx.new_object_with_proto(&Null);
                        ctx.member_set(&data, "aborted", Bool(false))?;
                        wrappers::hidden(ctx, obj, "__abort", data)?;
                        ctx.member_set(obj, "onabort", Null)?;
                        handlers::target(ctx, obj)?;
                    }
                    _ => {
                        let signal = ctx.construct_value(root(ctx, "events.AbortSignal"), &[])?;
                        wrappers::hidden(ctx, obj, "__signal", signal)?;
                    }
                }
                Ok(Undefined)
            }),
        );
        let ctor = ctx.invoke(factory.clone(), Undefined, &[init, Bool(true)])?;
        api.builtin(ctx, &g, name, ctor.clone())?;
        api.define(ctx, name, (name == "DOMException").then_some(&error), false)?;
        ctx.set_realm_value_for_host(&g, key, ctor.clone());
        let proto = ctx.member_get(&ctor, "prototype")?;
        let (slot, keys): (&str, &[&'static str]) = match name {
            "DOMException" => ("__dom", &["name", "message", "code"]),
            "AbortSignal" => ("__abort", &["aborted", "reason"]),
            _ => ("__signal", &["signal"]),
        };
        for &field in keys {
            let get = ctx.new_native_fn(
                &format!("get {field}"),
                0,
                Rc::new(move |ctx, obj, _| {
                    let data = ctx.member_get(&obj, slot)?;
                    if data.as_obj().is_none() {
                        return Err(ctx.make_error("TypeError", "Illegal invocation"));
                    }
                    if field == "signal" {
                        Ok(data)
                    } else {
                        ctx.member_get(&data, field)
                    }
                }),
            );
            ctx.define_accessor_value(&proto, field, Some(get), None, true);
        }
        match name {
            "DOMException" => api.constants(ctx, name, CODES)?,
            "AbortSignal" => {
                let check = ctx.new_native_fn(
                    "throwIfAborted",
                    0,
                    Rc::new(|ctx, obj, _| {
                        if flag(ctx, &obj, "aborted")? {
                            return Err(ctx.member_get(&obj, "reason")?);
                        }
                        Ok(Undefined)
                    }),
                );
                api.builtin(ctx, &proto, "throwIfAborted", check)?;
                for op in ["abort", "timeout", "any"] {
                    let f = ctx.new_native_fn(
                        op,
                        usize::from(op != "abort"),
                        Rc::new(move |ctx, _, args| static_method(ctx, op, arg(args, 0))),
                    );
                    api.builtin(ctx, &ctor, op, f)?;
                }
            }
            _ => {
                let f = ctx.new_native_fn(
                    "abort",
                    0,
                    Rc::new(|ctx, obj, args| {
                        let signal = ctx.member_get(&obj, "signal")?;
                        abort(ctx, &signal, arg(args, 0))
                    }),
                );
                api.builtin(ctx, &proto, "abort", f)?;
            }
        }
    }
    Ok(())
}
