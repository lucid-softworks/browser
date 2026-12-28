//! WebSocketStream reuses the WebSocket transport and the streams' native controllers.
use super::*;

fn protocols(ctx: &mut Ctx, options: &Value) -> Js<String> {
    if matches!(options, Null | Undefined) {
        return Ok(String::new());
    }
    if options.as_obj().is_none() {
        return Err(ctx.make_error("TypeError", "Expected a WebSocketStreamOptions dictionary"));
    }
    let list = ctx.member_get(options, "protocols")?;
    if matches!(list, Undefined) {
        return Ok(String::new());
    }
    let iter = crate::url::iterable(ctx, &list)?
        .ok_or_else(|| ctx.make_error("TypeError", "Expected a sequence of protocols"))?;
    let mut names = Vec::new();
    let mut seen = std::collections::HashSet::new();
    while let Some(item) = crate::url::next(ctx, &iter)? {
        let token = ctx.coerce_string(&item)?;
        if token.is_empty()
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
            || !seen.insert(token.clone())
        {
            return Err(exception(
                ctx,
                "SyntaxError",
                "Invalid or duplicate WebSocket subprotocol",
            ));
        }
        names.push(token);
    }
    Ok(names.join(", "))
}

fn init(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let Some(raw) = args.first() else {
        return Err(ctx.make_error("TypeError", "WebSocketStream requires a URL"));
    };
    let input = ctx.coerce_string(raw)?;
    let protocols = protocols(ctx, arg(args, 1))?;
    let location = global(ctx, "location")?;
    let base = field(ctx, &location, "href")?;
    let mut url = wurl::Url::parse(&base)
        .and_then(|base| wurl::Url::parse_with_base(&input, &base))
        .or_else(|_| wurl::Url::parse(&input))
        .map_err(|_| exception(ctx, "SyntaxError", "Invalid WebSocket URL"))?;
    match url.scheme() {
        "http" => url.set("protocol", "ws"),
        "https" => url.set("protocol", "wss"),
        "ws" | "wss" => (),
        _ => {
            return Err(exception(
                ctx,
                "SyntaxError",
                "Invalid WebSocket URL scheme",
            ))
        }
    }
    let href = url.href();
    if href.contains('#') || url.hostname().is_empty() {
        return Err(exception(ctx, "SyntaxError", "Invalid WebSocket URL"));
    }
    let url = Value::str(href);
    readonly(ctx, obj, "url", url.clone())?;
    let state = ctx.new_object_with_proto(&Null);
    for (key, resolve, reject) in [
        ("opened", "open", "failOpen"),
        ("closed", "close", "failClose"),
    ] {
        let d = deferred(ctx)?;
        readonly(ctx, obj, key, d.promise)?;
        hidden(ctx, &state, resolve, d.resolve)?;
        hidden(ctx, &state, reject, d.reject)?;
    }
    hidden(ctx, &state, "readyState", Num(0.))?;
    hidden(ctx, obj, "__socket", state.clone())?;
    let id = ctx.invoke(
        root(ctx, "socket.connect"),
        Undefined,
        &[url, Value::str(protocols)],
    )?;
    let key = id.to_rust_string_lossy(ctx);
    hidden(ctx, &state, "__wsid", id)?;
    ctx.member_set(&root(ctx, "socket.streams"), &key, state)?;
    Ok(Undefined)
}

fn open(ctx: &mut Ctx, state: &Value, protocol: Value) -> Js {
    if number(ctx, state, "readyState")? != 0. {
        return Ok(Undefined);
    }
    hidden(ctx, state, "readyState", Num(1.))?;
    let reader = global(ctx, "ReadableStream")?;
    let readable = ctx.construct_value(reader, &[])?;
    let ctrl = ctx.member_get(&readable, "_controller")?;
    hidden(ctx, state, "controller", ctrl)?;
    let sink = object(ctx, &[("socket", state.clone())])?;
    methods(
        ctx,
        &sink,
        &[("write", 1), ("close", 0), ("abort", 1)],
        |ctx, sink, op, args| {
            let state = ctx.member_get(&sink, "socket")?;
            operation(
                ctx,
                state,
                if op == "write" { "send" } else { "close" },
                args,
            )
        },
    )?;
    let writer = global(ctx, "WritableStream")?;
    let writable = ctx.construct_value(writer, &[sink])?;
    let info = object(
        ctx,
        &[
            ("readable", readable),
            ("writable", writable),
            ("protocol", protocol),
            ("extensions", Value::str("")),
        ],
    )?;
    invoke(ctx, state, "open", &[info])
}

pub(super) fn deliver(ctx: &mut Ctx, key: &str, kind: i32, payload: &Value) -> Js {
    let registry = root(ctx, "socket.streams");
    let state = &ctx.member_get(&registry, key)?;
    if matches!(state, Undefined) {
        return Ok(Undefined);
    }
    if kind == 3 {
        collections::reflect(ctx, "deleteProperty", &[registry, Value::str(key)])?;
    }
    let ctrl = ctx.member_get(state, "controller")?;
    match kind {
        0 => open(ctx, state, payload.clone()),
        1 | 2 if !matches!(ctrl, Undefined) => {
            let data = if kind == 1 {
                payload.clone()
            } else {
                let bytes = primitives::base64_decode(&payload.to_rust_string_lossy(ctx))
                    .unwrap_or_default();
                blob::buffer(ctx, &bytes)?
            };
            invoke(ctx, &ctrl, "enqueue", &[data])
        }
        3 if !matches!(ctrl, Undefined) && number(ctx, state, "readyState")? != 3. => {
            hidden(ctx, state, "readyState", Num(3.))?;
            let s = payload.to_rust_string_lossy(ctx);
            let (code, reason) = s.split_once(':').unwrap_or(("1005", ""));
            let info = object(
                ctx,
                &[
                    ("closeCode", Num(code.parse().unwrap_or(1005.))),
                    ("reason", Value::str(reason)),
                ],
            )?;
            invoke(ctx, &ctrl, "close", &[])?;
            invoke(ctx, state, "close", &[info])
        }
        3 | 4 if number(ctx, state, "readyState")? != 3. => {
            hidden(ctx, state, "readyState", Num(3.))?;
            let ctor = global(ctx, "WebSocketError")?;
            let error = ctx.construct_value(ctor, std::slice::from_ref(payload))?;
            if !matches!(ctrl, Undefined) {
                invoke(ctx, &ctrl, "error", std::slice::from_ref(&error))?;
            }
            invoke(ctx, state, "failOpen", std::slice::from_ref(&error))?;
            invoke(ctx, state, "failClose", &[error])
        }
        _ => Ok(Undefined),
    }
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let registry = ctx.new_object_with_proto(&Null);
    ctx.set_realm_value_for_host(&g, "socket.streams", registry);
    for (name, key) in [
        ("__wsConnect", "socket.connect"),
        ("__wsClose", "socket.close"),
    ] {
        let f = global(ctx, name)?;
        ctx.set_realm_value_for_host(&g, key, f);
    }
    install_constructor(ctx)?;
    let error = constructor(ctx, "WebSocketError", 0, |ctx, obj, args| {
        let msg = if matches!(arg(args, 0), Undefined) {
            Value::str("")
        } else {
            Value::str(ctx.coerce_string(arg(args, 0))?)
        };
        for (k, v) in [
            ("name", Value::str("WebSocketError")),
            ("message", msg),
            ("closeCode", Null),
            ("reason", Value::str("")),
        ] {
            readonly(ctx, obj, k, v)?;
        }
        Ok(Undefined)
    })?;
    hidden(ctx, &g, "WebSocketError", error)?;
    let p = prototype(ctx, "WebSocketError")?;
    let parent = prototype(ctx, "DOMException")?;
    collections::reflect(ctx, "setPrototypeOf", &[p, parent])?;
    Ok(())
}

fn install_constructor(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let ctor = constructor(ctx, "WebSocketStream", 1, init)?;
    hidden(ctx, &g, "WebSocketStream", ctor)?;
    let p = prototype(ctx, "WebSocketStream")?;
    methods(ctx, &p, &[("close", 0)], |ctx, obj, _, _| {
        let state = ctx.member_get(&obj, "__socket")?;
        operation(ctx, state, "close", &[])
    })
}

/// A service worker shares the page's event pump, but the constructor and
/// Web IDL conversion errors must belong to the worker's own realm.
pub(in crate::environment) fn install_service_worker(
    ctx: &mut Ctx,
    realm: &crate::realms::Realm,
) -> Js<()> {
    for key in [
        "socket.streams",
        "socket.connect",
        "socket.close",
        "collections.proxy",
        "browser.defineProperty",
        "browser.boolean",
        "window.bind",
        "url.reflectGet",
        "url.iterator",
    ] {
        let value = root(ctx, key);
        ctx.set_realm_value_for_host(&realm.global, key, value);
    }
    crate::realms::with_realm(ctx, realm, install_constructor)?
}
