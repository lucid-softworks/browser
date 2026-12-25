use super::*;

fn invalid(ctx: &mut Ctx) -> Value {
    ctx.make_error("TypeError", "Invalid service worker URL or response")
}
fn url(ctx: &mut Ctx, v: &Value, base: &Value, register: bool) -> Js {
    let ctor = global(ctx, "URL")?;
    let parsed = ctx.construct_value(ctor, &[v.clone(), base.clone()])?;
    ctx.member_set(&parsed, "hash", Value::str(""))?;
    if register {
        let path = field(ctx, &parsed, "pathname")?.to_ascii_lowercase();
        if !matches!(
            field(ctx, &parsed, "protocol")?.as_ref(),
            "http:" | "https:"
        ) || path.contains("%2f")
            || path.contains("%5c")
        {
            return Err(invalid(ctx));
        }
    }
    let loc = global(ctx, "location")?;
    if field(ctx, &parsed, "origin")? != field(ctx, &loc, "origin")? {
        return Err(exception(
            ctx,
            "SecurityError",
            "The service worker URL must have the document's origin.",
        ));
    }
    ctx.member_get(&parsed, "href")
}
pub(super) fn lookup(ctx: &mut Ctx, _: Value, op: &'static str, args: &[Value]) -> Js {
    let result = (|| {
        let base = base(ctx)?;
        let input = arg(args, 0);
        match op {
            "register" => {
                if matches!(input, Undefined | Null) {
                    return Err(invalid(ctx));
                }
                let script = url(ctx, input, &base, true)?;
                let opts = dictionary(ctx, arg(args, 1))?;
                let scope = ctx.member_get(&opts, "scope")?;
                let scope = if matches!(scope, Null | Undefined) {
                    url(ctx, &Value::str("./"), &script, true)?
                } else {
                    url(ctx, &scope, &base, true)?
                };
                let cache = ctx.member_get(&opts, "updateViaCache")?;
                let cache = if cache.boolean_value(ctx) {
                    cache
                } else {
                    Value::str("imports")
                };
                load(ctx, script, scope, cache, Null)
            }
            "getRegistration" => {
                let target = if input.boolean_value(ctx) {
                    url(ctx, input, &base, false)?
                } else {
                    base
                };
                let target = ctx.coerce_string(&target)?;
                let mut best = Undefined;
                let mut len = 0;
                for reg in items(ctx, &registry(ctx))? {
                    let scope = field(ctx, &reg, "scope")?;
                    if scope.len() > len && target.starts_with(scope.as_ref()) {
                        best = reg;
                        len = scope.len();
                    }
                }
                Ok(best)
            }
            _ => invoke(ctx, &registry(ctx), "slice", &[]),
        }
    })();
    promise(ctx, result)
}
fn load(ctx: &mut Ctx, script: Value, scope: Value, cache: Value, update: Value) -> Js {
    let p = network::fetch_request(ctx, std::slice::from_ref(&script), false)?;
    let read = ctx.new_native_fn("", 1, Rc::new(read));
    let read = bind(ctx, read, &[script.clone(), scope.clone()])?;
    let p = invoke(ctx, &p, "then", &[read])?;
    let start = ctx.new_native_fn("", 1, Rc::new(start));
    let start = bind(ctx, start, &[script, scope, cache, update])?;
    invoke(ctx, &p, "then", &[start])
}
fn read(ctx: &mut Ctx, script: Value, args: &[Value]) -> Js {
    let scope = ctx.coerce_string(&args[0])?;
    let res = &args[1];
    if !flag(ctx, res, "ok")? {
        return Err(invalid(ctx));
    }
    let headers = ctx.member_get(res, "headers")?;
    let mime = invoke(ctx, &headers, "get", &[Value::str("content-type")])?;
    if mime.boolean_value(ctx) {
        let mime = ctx.coerce_string(&mime)?;
        let mime = mime
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !matches!(
            mime.as_str(),
            "" | "text/javascript"
                | "application/javascript"
                | "application/x-javascript"
                | "text/ecmascript"
                | "application/ecmascript"
                | "text/x-javascript"
        ) {
            return Err(exception(
                ctx,
                "SecurityError",
                "Unsupported service worker MIME type.",
            ));
        }
    }
    let allowed = invoke(
        ctx,
        &headers,
        "get",
        &[Value::str("service-worker-allowed")],
    )?;
    let allowed = if allowed.boolean_value(ctx) {
        allowed
    } else {
        Value::str("./")
    };
    let max = resolve(ctx, &allowed, &script)?;
    if !scope.starts_with(max.as_ref()) {
        return Err(exception(
            ctx,
            "SecurityError",
            "Scope exceeds the allowed service worker path.",
        ));
    }
    invoke(ctx, res, "text", &[])
}
fn start(ctx: &mut Ctx, script: Value, args: &[Value]) -> Js {
    let [scope, cache, update, source] = args else {
        return Err(invalid(ctx));
    };
    let regs = registry(ctx);
    let mut existing = None;
    for reg in items(ctx, &regs)? {
        let url = ctx.member_get(&reg, "scope")?;
        if ctx.values_strict_equal(&url, scope) {
            existing = Some(reg);
            break;
        }
    }
    if update.as_obj().is_some()
        && !existing
            .as_ref()
            .is_some_and(|r| ctx.values_strict_equal(r, update))
    {
        return Ok(update.clone());
    }
    let new = existing.is_none();
    let reg = if let Some(reg) = existing {
        let sw = current(ctx, &reg)?;
        if sw.as_obj().is_some() {
            let old = ctx.member_get(&sw, "scriptURL")?;
            let text = ctx.member_get(&sw, "__source")?;
            if ctx.values_strict_equal(&old, &script) && ctx.values_strict_equal(&text, source) {
                return Ok(reg);
            }
        }
        reg
    } else {
        make(ctx, scope.clone(), cache.clone())?
    };
    let sw = target(ctx, "ServiceWorker")?;
    readonly(ctx, &sw, "scriptURL", script)?;
    readonly(ctx, &sw, "state", Value::str("installing"))?;
    ctx.member_set(&sw, "onstatechange", Null)?;
    hidden(ctx, &sw, "__source", source.clone())?;
    hidden(ctx, &sw, "__registration", reg.clone())?;
    let post = ctx.new_native_fn(
        "postMessage",
        2,
        Rc::new(|ctx, sw, args| clients::post(ctx, Some(&sw), args)),
    );
    hidden(ctx, &sw, "postMessage", post)?;
    if let Err(e) = scope::run(ctx, &reg, &sw, source) {
        let errors = global(ctx, "__timerErrors")?;
        let _ = invoke(ctx, &errors, "push", &[e]);
        lifecycle::retire(ctx, &sw)?;
        return Err(exception(
            ctx,
            "AbortError",
            "Service worker evaluation failed.",
        ));
    }
    if new {
        invoke(ctx, &regs, "push", std::slice::from_ref(&reg))?;
    }
    let old = ctx.member_get(&reg, "installing")?;
    lifecycle::retire(ctx, &old)?;
    readonly(ctx, &reg, "installing", sw.clone())?;
    lifecycle::queue(ctx, &sw, "updatefound")?;
    Ok(reg)
}
fn make(ctx: &mut Ctx, scope: Value, cache: Value) -> Js {
    let reg = target(ctx, "ServiceWorkerRegistration")?;
    let preload = instance(ctx, "NavigationPreloadManager")?;
    hidden(ctx, &preload, "__enabled", Bool(false))?;
    hidden(ctx, &preload, "__header", Value::str("true"))?;
    methods(
        ctx,
        &preload,
        &[
            ("enable", 0),
            ("disable", 0),
            ("setHeaderValue", 1),
            ("getState", 0),
        ],
        preload_op,
    )?;
    for (k, v) in [
        ("scope", scope),
        ("updateViaCache", cache),
        ("installing", Null),
        ("waiting", Null),
        ("active", Null),
        ("navigationPreload", preload),
    ] {
        readonly(ctx, &reg, k, v)?;
    }
    ctx.member_set(&reg, "onupdatefound", Null)?;
    methods(
        ctx,
        &reg,
        &[
            ("update", 0),
            ("unregister", 0),
            ("getNotifications", 0),
            ("showNotification", 0),
        ],
        operation,
    )?;
    Ok(reg)
}
fn preload_op(ctx: &mut Ctx, obj: Value, op: &'static str, args: &[Value]) -> Js {
    let result = (|| {
        match op {
            "getState" => {
                let enabled = ctx.member_get(&obj, "__enabled")?;
                let value = ctx.member_get(&obj, "__header")?;
                return object(ctx, &[("enabled", enabled), ("headerValue", value)]);
            }
            "setHeaderValue" => {
                let v = ctx.coerce_string(arg(args, 0))?;
                if args.is_empty()
                    || v.chars()
                        .any(|c| c as u32 > 255 || matches!(c, '\0' | '\r' | '\n'))
                {
                    return Err(ctx.make_error("TypeError", "Invalid navigation preload header"));
                }
                hidden(ctx, &obj, "__header", Value::str(v))?;
            }
            _ => hidden(ctx, &obj, "__enabled", Bool(op == "enable"))?,
        }
        Ok(Undefined)
    })();
    promise(ctx, result)
}
fn operation(ctx: &mut Ctx, reg: Value, op: &'static str, _: &[Value]) -> Js {
    let result = match op {
        "update" => {
            let sw = current(ctx, &reg)?;
            if sw.as_obj().is_none() {
                reg
            } else {
                let url = ctx.member_get(&sw, "scriptURL")?;
                let scope = ctx.member_get(&reg, "scope")?;
                let cache = ctx.member_get(&reg, "updateViaCache")?;
                return load(ctx, url, scope, cache, reg);
            }
        }
        "unregister" => {
            let regs = registry(ctx);
            let index = invoke(ctx, &regs, "indexOf", std::slice::from_ref(&reg))?;
            let found = ctx.coerce_number(&index)? >= 0.;
            if found {
                invoke(ctx, &regs, "splice", &[index, Num(1.)])?;
                for key in ["active", "waiting", "installing"] {
                    let sw = ctx.member_get(&reg, key)?;
                    readonly(ctx, &reg, key, Null)?;
                    lifecycle::retire(ctx, &sw)?;
                }
            }
            Bool(found)
        }
        "getNotifications" => ctx.make_array(vec![]),
        _ => Undefined,
    };
    promise(ctx, Ok(result))
}
