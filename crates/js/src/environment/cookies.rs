//! Asynchronous Cookie Store bindings over the document's host cookie jar.
use super::*;
use indexmap::IndexMap;
mod manager;

type Snapshot = IndexMap<String, String>;
fn entries(ctx: &mut Ctx) -> Vec<(String, String)> {
    let Ok(Value::Str(raw)) = call(ctx, "__cookie", &[]) else {
        return vec![];
    };
    primitives::decode_lumen_string(&raw)
        .split(';')
        .map(str::trim_start)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let (name, value) = s.split_once('=').unwrap_or(("", s));
            (name.into(), value.into())
        })
        .collect()
}
pub(super) fn snapshot(ctx: &mut Ctx) -> Snapshot {
    entries(ctx).into_iter().collect()
}
fn item(ctx: &mut Ctx, k: &str, v: Option<&String>) -> Js {
    object(
        ctx,
        &[
            ("name", Value::str(k)),
            ("value", v.map_or(Undefined, |s| Value::str(s.as_str()))),
        ],
    )
}
pub(super) fn diff(ctx: &mut Ctx, store: Value, before: &Snapshot) -> Js<()> {
    let after = snapshot(ctx);
    let mut changed = vec![];
    let mut deleted = vec![];
    for (name, v) in &after {
        if before.get(name) != Some(v) {
            changed.push(item(ctx, name, Some(v))?)
        }
    }
    for name in before.keys() {
        if !after.contains_key(name) {
            deleted.push(item(ctx, name, None)?)
        }
    }
    if changed.is_empty() && deleted.is_empty() {
        return Ok(());
    }
    let fields = [
        ("changed", ctx.make_array(changed.clone())),
        ("deleted", ctx.make_array(deleted.clone())),
    ];
    let ev = event(ctx, "CookieChangeEvent", "change", &fields)?;
    let dispatch = ctx.member_get(&store, "dispatchEvent")?;
    let task = bind(ctx, dispatch, &[store, ev])?;
    let p = promise(ctx, Ok(Undefined))?;
    invoke(ctx, &p, "then", &[task])?;
    for (group, removed) in [(changed, false), (deleted, true)] {
        for entry in group {
            let name = ctx.member_get(&entry, "name")?;
            let one = ctx.make_array(vec![entry]);
            let empty = ctx.make_array(vec![]);
            let args = if removed {
                [name, empty, one]
            } else {
                [name, one, empty]
            };
            let _ = call(ctx, "__deliverCookieChangeToWorkers", &args);
        }
    }
    Ok(())
}
pub(super) fn notify(ctx: &mut Ctx, before: &Snapshot) {
    if let Ok(store) = global(ctx, "cookieStore") {
        let _ = diff(ctx, store, before);
    }
}
pub(super) fn after_fetch(ctx: &mut Ctx, p: Value, before: Snapshot) -> Js {
    let task = ctx.new_native_fn(
        "",
        1,
        Rc::new(move |ctx, _, args| {
            notify(ctx, &before);
            Ok(arg(args, 0).clone())
        }),
    );
    invoke(ctx, &p, "then", &[task])
}
fn invalid(ctx: &mut Ctx, msg: &str) -> Value {
    ctx.make_error("TypeError", msg)
}
fn brand(ctx: &mut Ctx, obj: &Value, name: &str) -> Js<()> {
    let ctor = global(ctx, name)?;
    if ctx.instance_of_value(obj, &ctor)? {
        Ok(())
    } else {
        Err(invalid(ctx, "Illegal invocation"))
    }
}
fn optional(ctx: &mut Ctx, v: &Value) -> Js<Option<String>> {
    if matches!(v, Null | Undefined) {
        Ok(None)
    } else {
        Ok(Some(ctx.coerce_string(v)?.to_string()))
    }
}
fn option(ctx: &mut Ctx, obj: &Value, key: &str) -> Js<Option<String>> {
    let v = ctx.member_get(obj, key)?;
    optional(ctx, &v)
}
fn query_cookie(ctx: &mut Ctx, store: &Value, first: bool, args: &[Value]) -> Js {
    let v = arg(args, 0);
    let name = if v.as_obj().is_some() {
        let name = option(ctx, v, "name")?;
        let url = ctx.member_get(v, "url")?;
        if !matches!(url, Null | Undefined) {
            let loc = global(ctx, "location")?;
            let base = ctx.member_get(&loc, "href")?;
            let ctor = global(ctx, "URL")?;
            let u = ctx.construct_value(ctor, &[url, base])?;
            if field(ctx, &u, "origin")? != field(ctx, &loc, "origin")?
                || (flag(ctx, store, "__isWindow")?
                    && field(ctx, &u, "pathname")? != field(ctx, &loc, "pathname")?)
            {
                return Err(invalid(ctx, "Cookie URL is not allowed."));
            }
        } else if first && name.is_none() {
            return Err(invalid(ctx, "CookieStore.get requires a name or url."));
        }
        name
    } else if matches!(v, Value::Str(_)) {
        optional(ctx, v)?
    } else {
        None
    };
    let mut result = vec![];
    for (k, v) in entries(ctx) {
        if name.as_deref().is_some_and(|n| n.trim_ascii() != k) {
            continue;
        }
        let entry = item(ctx, &k, Some(&v))?;
        if first {
            return Ok(entry);
        }
        result.push(entry);
    }
    Ok(if first { Null } else { ctx.make_array(result) })
}
fn write(ctx: &mut Ctx, store: Value, delete: bool, args: &[Value]) -> Js {
    let input = arg(args, 0);
    let (opts, name, value) = if input.as_obj().is_some() {
        (
            input.clone(),
            option(ctx, input, "name")?,
            if delete {
                None
            } else {
                option(ctx, input, "value")?
            },
        )
    } else {
        (
            Value::Obj(ctx.new_object()),
            optional(ctx, input)?,
            if delete {
                None
            } else {
                optional(ctx, arg(args, 1))?
            },
        )
    };
    let name = name.as_deref().unwrap_or_default().trim_ascii();
    let val = value.as_deref().unwrap_or_default().trim_ascii();
    let domain = option(ctx, &opts, "domain")?;
    let path = option(ctx, &opts, "path")?.unwrap_or_else(|| "/".into());
    let loc = global(ctx, "location")?;
    let secure = field(ctx, &loc, "protocol")?.as_ref() == "https:";
    let lower = name.to_ascii_lowercase();
    if name.contains(['=', ';'])
        || val.contains(';')
        || name
            .bytes()
            .chain(val.bytes())
            .any(|b| b.is_ascii_control())
        || (!delete && name.is_empty() && (val.is_empty() || val.contains('=')))
        || name.len() + val.len() > 4096
    {
        return Err(invalid(ctx, "Invalid cookie name or value."));
    }
    if !path.is_empty() && !path.starts_with('/')
        || path.len() > 1024
        || path.contains([';', '\r', '\n'])
    {
        return Err(invalid(ctx, "Invalid cookie path."));
    }
    if let Some(d) = domain.as_ref().filter(|s| !s.is_empty()) {
        let host = field(ctx, &loc, "hostname")?.to_ascii_lowercase();
        let d = d.to_ascii_lowercase();
        if d.starts_with('.')
            || d.len() > 1024
            || host != d && (!d.contains('.') || !host.ends_with(&format!(".{d}")))
        {
            return Err(invalid(ctx, "Cookie domain must match the current host."));
        }
    }
    if lower.starts_with("__host-") && (domain.is_some() || !delete && (!secure || path != "/"))
        || !delete
            && (lower.starts_with("__http-")
                || lower.starts_with("__host-http-")
                || lower.starts_with("__secure-") && !secure)
    {
        return Err(invalid(ctx, "Invalid cookie prefix for these attributes."));
    }
    let mut line = format!("{name}={val}; path={path}");
    if let Some(domain) = domain {
        line.push_str(&format!("; domain={domain}"))
    }
    if delete {
        line.push_str("; expires=Thu, 01 Jan 1970 00:00:00 GMT")
    } else {
        const MAX: f64 = 400. * 86400.;
        let age = ctx.member_get(&opts, "maxAge")?;
        let expires = ctx.member_get(&opts, "expires")?;
        if !matches!(age, Null | Undefined) {
            if !matches!(expires, Null | Undefined) {
                return Err(invalid(ctx, "Cannot set both maxAge and expires."));
            }
            let age = ctx.coerce_number(&age)?.trunc();
            line.push_str(&format!("; max-age={}", if age > MAX { MAX } else { age }));
        } else if !matches!(expires, Null | Undefined) {
            let date = global(ctx, "Date")?;
            let now = invoke(ctx, &date, "now", &[])?;
            let exp = ctx.coerce_number(&expires)?;
            if !exp.is_nan() {
                let limit = ctx.coerce_number(&now)? + MAX * 1000.;
                let d = ctx.construct_value(date, &[Num(exp.min(limit))])?;
                let s = invoke(ctx, &d, "toUTCString", &[])?;
                line.push_str(&format!("; expires={}", ctx.coerce_string(&s)?));
            }
        }
        let site = option(ctx, &opts, "sameSite")?.unwrap_or_else(|| "strict".into());
        if site.contains([';', '\r', '\n']) {
            return Err(invalid(ctx, "Invalid SameSite value."));
        }
        line.push_str(&format!("; samesite={site}"));
    }
    if secure {
        line.push_str("; secure")
    }
    let before = snapshot(ctx);
    call(ctx, "__setCookie", &[Value::str(line)])?;
    let _ = diff(ctx, store, &before);
    Ok(Undefined)
}
fn operation(ctx: &mut Ctx, store: Value, op: &'static str, args: &[Value]) -> Js {
    let _guard = enter_host(ctx);
    let result = (|| {
        brand(ctx, &store, "CookieStore")?;
        if global(ctx, "__opaqueOrigin")?.boolean_value(ctx) {
            return Err(exception(
                ctx,
                "SecurityError",
                "The cookie store is not available in an opaque origin.",
            ));
        }
        if args.is_empty() && matches!(op, "get" | "delete") {
            return Err(invalid(ctx, "A name or options are required."));
        }
        match op {
            "get" | "getAll" => query_cookie(ctx, &store, op == "get", args),
            _ => write(ctx, store, op == "delete", args),
        }
    })();
    promise(ctx, result)
}
pub(super) fn make(ctx: &mut Ctx, window: bool) -> Js {
    let store = instance(ctx, "CookieStore")?;
    events::handlers::target(ctx, &store)?;
    hidden(ctx, &store, "__isWindow", Bool(window))?;
    Ok(store)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let api = wrappers::Interfaces::new(ctx)?;
    api.install(ctx, "CookieStore", Some("EventTarget"), true)?;
    let ctor = global(ctx, "CookieStore")?;
    let proto = ctx.member_get(&ctor, "prototype")?;
    methods(
        ctx,
        &proto,
        &[("get", 0), ("getAll", 0), ("set", 1), ("delete", 1)],
        operation,
    )?;
    manager::install(ctx, &api)?;
    let store = make(ctx, true)?;
    ctx.set_realm_value_for_host(&g, "cookies.window", store);
    let get = ctx.new_native_fn(
        "get cookieStore",
        0,
        Rc::new(|ctx, this, _| {
            if !ctx.values_strict_equal(&this, &ctx.global_this()) {
                return Err(invalid(ctx, "Illegal invocation"));
            }
            Ok(collections::root(ctx, "cookies.window"))
        }),
    );
    ctx.define_accessor_value(&g, "cookieStore", Some(get), None, true);
    let make = ctx.new_native_fn("", 0, Rc::new(|ctx, _, _| make(ctx, false)));
    hidden(ctx, &g, "__makeWorkerCookieStore", make)?;
    let ctor = global(ctx, "ExtendableCookieChangeEvent")?;
    hidden(ctx, &g, "__ExtendableCookieChangeEvent", ctor)?;
    collections::reflect(
        ctx,
        "deleteProperty",
        &[g, Value::str("ExtendableCookieChangeEvent")],
    )?;
    Ok(())
}
