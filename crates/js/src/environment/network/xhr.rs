use super::*;
mod mime;

fn fire(ctx: &mut Ctx, xhr: &Value, ty: &str) -> Js<()> {
    let e = event(ctx, "Event", ty, &[])?;
    invoke(ctx, xhr, "dispatchEvent", &[e])?;
    Ok(())
}
fn ready(ctx: &mut Ctx, xhr: &Value, n: f64) -> Js<()> {
    ctx.member_set(xhr, "readyState", Num(n))?;
    fire(ctx, xhr, "readystatechange")
}
fn reset(ctx: &mut Ctx, xhr: &Value) -> Js<()> {
    for k in ["statusText", "responseText", "response", "responseURL"] {
        ctx.member_set(xhr, k, Value::str(""))?;
    }
    ctx.member_set(xhr, "status", Num(0.))?;
    let headers = headers::make(ctx, &Undefined)?;
    hidden(ctx, xhr, "__responseHeaders", headers)?;
    hidden(ctx, xhr, "__xml", Undefined)
}
fn init(ctx: &mut Ctx, xhr: &Value, _: &[Value]) -> Js {
    events::handlers::init_listeners(ctx, xhr)?;
    for (i, k) in ["UNSENT", "OPENED", "HEADERS_RECEIVED", "LOADING", "DONE"]
        .into_iter()
        .enumerate()
    {
        ctx.member_set(xhr, k, Num(i as f64))?;
    }
    reset(ctx, xhr)?;
    let upload = instance(ctx, "XMLHttpRequestUpload")?;
    events::handlers::init_listeners(ctx, &upload)?;
    for k in [
        "onloadstart",
        "onprogress",
        "onload",
        "onloadend",
        "onerror",
        "onabort",
        "ontimeout",
    ] {
        ctx.member_set(xhr, k, Null)?;
        ctx.member_set(&upload, k, Null)?;
    }
    for (k, v) in [
        ("upload", upload),
        ("readyState", Num(0.)),
        ("onreadystatechange", Null),
        ("responseType", Value::str("")),
        ("withCredentials", Bool(false)),
        ("timeout", Num(0.)),
    ] {
        ctx.member_set(xhr, k, v)?;
    }
    Ok(Undefined)
}
fn stop(ctx: &mut Ctx, xhr: &Value) -> Js<()> {
    let job = ctx.member_get(xhr, "__job")?;
    if job.boolean_value(ctx) {
        ctx.member_set(&job, "settled", Bool(true))?;
    }
    hidden(ctx, xhr, "__job", Null)
}
fn xml(ctx: &mut Ctx, xhr: Value, _: &[Value]) -> Js {
    let cached = ctx.member_get(&xhr, "__xml")?;
    if !matches!(cached, Undefined) {
        return Ok(cached);
    }
    if number(ctx, &xhr, "readyState")? != 4.
        || !matches!(&*field(ctx, &xhr, "responseType")?, "" | "document")
    {
        return Ok(Null);
    }
    let h = ctx.member_get(&xhr, "__responseHeaders")?;
    let ty = invoke(ctx, &h, "get", &[Value::str("content-type")])?.to_rust_string_lossy(ctx);
    let ty = ty
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let mime = match ty.as_str() {
        "text/html" => "text/html",
        "application/xml" | "text/xml" => "application/xml",
        _ if ty.ends_with("+xml") => "application/xml",
        _ => return Ok(Null),
    };
    let ctor = global(ctx, "DOMParser")?;
    let parser = ctx.construct_value(ctor, &[])?;
    let text = ctx.member_get(&xhr, "responseText")?;
    let result = invoke(ctx, &parser, "parseFromString", &[text, Value::str(mime)]).unwrap_or(Null);
    ctx.member_set(&xhr, "__xml", result.clone())?;
    Ok(result)
}
pub(super) fn complete(ctx: &mut Ctx, xhr: &Value, result: Js<Envelope>, sync: bool) -> Js {
    let Ok(env) = result else {
        reset(ctx, xhr)?;
        if sync {
            ctx.member_set(xhr, "readyState", Num(4.))?;
            let url = field(ctx, xhr, "__url")?;
            return Err(exception(
                ctx,
                "NetworkError",
                &format!("Failed to load '{url}'."),
            ));
        }
        ready(ctx, xhr, 4.)?;
        fire(ctx, xhr, "error")?;
        fire(ctx, xhr, "loadend")?;
        return Ok(Undefined);
    };
    let headers = env.headers(ctx)?;
    ctx.member_set(xhr, "__responseHeaders", headers)?;
    ctx.member_set(xhr, "status", Num(env.status.into()))?;
    ctx.member_set(xhr, "statusText", Value::str(env.status_text))?;
    ctx.member_set(
        xhr,
        "responseURL",
        Value::str(env.url.split('#').next().unwrap_or_default()),
    )?;
    for n in [2., 3.] {
        ready(ctx, xhr, n)?;
        if number(ctx, xhr, "readyState")? != n {
            return Ok(Undefined);
        }
    }
    let text = js_str(ctx, &env.text);
    ctx.member_set(xhr, "responseText", text.clone())?;
    let response = match &*field(ctx, xhr, "responseType")? {
        kind @ ("arraybuffer" | "blob") => {
            let data = match env.binary {
                Some(encoded) => primitives::base64_decode(&encoded).ok_or_else(|| failed(ctx))?,
                None => env.text.into_bytes(),
            };
            if kind == "arraybuffer" {
                blob::buffer(ctx, &data)?
            } else {
                let mime = match ctx.member_get(xhr, "__overrideMime")? {
                    Value::Str(value) => Value::Str(value),
                    _ => Value::str(
                        env.headers
                            .get("content-type")
                            .and_then(|raw| mime::serialize(raw))
                            .unwrap_or_else(|| "text/xml".into()),
                    ),
                };
                blob::make(ctx, &data, mime)?
            }
        }
        "json" => {
            let json = global(ctx, "JSON")?;
            invoke(ctx, &json, "parse", &[text]).unwrap_or(Null)
        }
        _ => text,
    };
    ctx.member_set(xhr, "response", response)?;
    ready(ctx, xhr, 4.)?;
    fire(ctx, xhr, "load")?;
    fire(ctx, xhr, "loadend")?;
    Ok(Undefined)
}
fn send(ctx: &mut Ctx, xhr: &Value, data: &Value) -> Js {
    let method = field(ctx, xhr, "__method")?.to_string();
    let url = field(ctx, xhr, "__url")?.to_string();
    let h = ctx.member_get(xhr, "__requestHeaders")?;
    let mut headers = fetch::headers(ctx, &h)?;
    let body = if matches!(method.as_str(), "GET" | "HEAD") || matches!(data, Null | Undefined) {
        Value::str("")
    } else {
        if !headers
            .keys()
            .any(|k| k.eq_ignore_ascii_case("content-type"))
        {
            headers.insert("Content-Type".into(), "text/plain;charset=UTF-8".into());
        }
        Value::str(ctx.coerce_string(data)?)
    };
    let job = object(ctx, &[("xhr", xhr.clone()), ("settled", Bool(false))])?;
    ctx.member_set(xhr, "__job", job.clone())?;
    fire(ctx, xhr, "loadstart")?;
    if flag(ctx, &job, "settled")? {
        return Ok(Undefined);
    }
    let creds = flag(ctx, xhr, "withCredentials")?;
    let mut req = Request::new(ctx, method, url, headers, "cors".into(), creds)?;
    if flag(ctx, xhr, "__async")? {
        return step(ctx, job, req, body);
    }
    loop {
        let result = req
            .send(ctx, &body, true)
            .and_then(|raw| Envelope::parse(ctx, &raw))
            .and_then(|env| req.process(ctx, env));
        match result {
            Ok(None) => continue,
            Ok(Some(env)) => return complete(ctx, xhr, Ok(env), true),
            Err(e) => return complete(ctx, xhr, Err(e), true),
        }
    }
}
fn byte_string(ctx: &mut Ctx, value: &Value) -> Js<String> {
    let value = ctx.coerce_string(value)?;
    if value.chars().any(|c| c > '\u{ff}') {
        return Err(ctx.make_error("TypeError", "Header must be a ByteString"));
    }
    Ok(value.to_string())
}
fn method(ctx: &mut Ctx, xhr: Value, op: &str, args: &[Value]) -> Js {
    let v = arg(args, 0);
    let state = number(ctx, &xhr, "readyState")?;
    match op {
        "open" => {
            let method = normalize_method(&ctx.coerce_string(v)?);
            let url = ctx.coerce_string(arg(args, 1))?;
            let url = body::absolute(ctx, &Value::str(url))?;
            if wurl::Url::parse(&url.to_rust_string_lossy(ctx)).is_err() {
                return Err(exception(ctx, "SyntaxError", "Invalid URL"));
            }
            stop(ctx, &xhr)?;
            reset(ctx, &xhr)?;
            let h = ctx.new_object_with_proto(&Null);
            hidden(ctx, &xhr, "__requestHeaders", h)?;
            hidden(ctx, &xhr, "__url", url)?;
            hidden(ctx, &xhr, "__method", Value::str(method))?;
            let asynchronous = args.len() < 3 || arg(args, 2).boolean_value(ctx);
            hidden(ctx, &xhr, "__async", Bool(asynchronous))?;
            ready(ctx, &xhr, 1.)?;
        }
        "overrideMimeType" => {
            if args.is_empty() {
                return Err(ctx.make_error("TypeError", "Expected a MIME type"));
            }
            let input = ctx.coerce_string(v)?;
            if state >= 3. {
                return Err(exception(
                    ctx,
                    "InvalidStateError",
                    "Response is already loading",
                ));
            }
            let ty = mime::serialize(&input).unwrap_or_else(|| "application/octet-stream".into());
            hidden(ctx, &xhr, "__overrideMime", Value::str(ty))?;
        }
        "abort" => {
            let sent = flag(ctx, &xhr, "__job")?;
            stop(ctx, &xhr)?;
            ctx.member_set(&xhr, "status", Num(0.))?;
            if sent && state != 0. && state != 4. {
                ctx.member_set(&xhr, "statusText", Value::str(""))?;
                ready(ctx, &xhr, 4.)?;
                fire(ctx, &xhr, "abort")?;
                fire(ctx, &xhr, "loadend")?;
            }
            ctx.member_set(&xhr, "readyState", Num(0.))?;
        }
        "send" | "setRequestHeader" => {
            // Web IDL converts arguments before state and syntax checks.
            let header = if op == "setRequestHeader" {
                if args.len() < 2 {
                    return Err(ctx.make_error("TypeError", "Expected a header name and value"));
                }
                Some((byte_string(ctx, v)?, byte_string(ctx, &args[1])?))
            } else {
                None
            };
            if number(ctx, &xhr, "readyState")? != 1. || flag(ctx, &xhr, "__job")? {
                return Err(exception(
                    ctx,
                    "InvalidStateError",
                    "The object's state must be OPENED.",
                ));
            }
            let Some((name, value)) = header else {
                return send(ctx, &xhr, v);
            };
            let value = value.trim_matches([' ', '\t', '\r', '\n']);
            if !mime::token(&name) || value.contains(['\0', '\r', '\n']) {
                return Err(exception(
                    ctx,
                    "SyntaxError",
                    "Invalid HTTP header name or value",
                ));
            }
            let h = ctx.member_get(&xhr, "__requestHeaders")?;
            if let Some(k) = keys(ctx, &h)?
                .into_iter()
                .find(|k| k.eq_ignore_ascii_case(&name))
            {
                let old = field(ctx, &h, &k)?;
                ctx.member_set(&h, &k, Value::str(format!("{old}, {value}")))?;
            } else {
                ctx.member_set(&h, &name, Value::str(value))?;
            }
        }
        "getResponseHeader" => {
            if state < 2. {
                return Ok(Null);
            }
            let h = ctx.member_get(&xhr, "__responseHeaders")?;
            return invoke(ctx, &h, "get", args);
        }
        _ => {
            if state < 2. {
                return Ok(Value::str(""));
            }
            let h = ctx.member_get(&xhr, "__responseHeaders")?;
            let mut out = String::new();
            for (k, v) in fetch::headers(ctx, &h)? {
                out.push_str(&format!("{k}: {v}\r\n"));
            }
            return Ok(Value::str(out));
        }
    }
    Ok(Undefined)
}
pub(super) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    let ctor = constructor(ctx, "XMLHttpRequest", 0, init)?;
    hidden(ctx, g, "XMLHttpRequest", ctor.clone())?;
    let api = wrappers::Interfaces::new(ctx)?;
    api.install(ctx, "XMLHttpRequestEventTarget", Some("EventTarget"), true)?;
    api.install(
        ctx,
        "XMLHttpRequestUpload",
        Some("XMLHttpRequestEventTarget"),
        true,
    )?;
    api.install(
        ctx,
        "XMLHttpRequest",
        Some("XMLHttpRequestEventTarget"),
        false,
    )?;
    let p = ctx.member_get(&ctor, "prototype")?;
    let get = ctx.new_native_fn("get responseXML", 0, Rc::new(xml));
    ctx.define_accessor_value(&p, "responseXML", Some(get), None, true);
    methods(
        ctx,
        &p,
        &[
            ("open", 3),
            ("overrideMimeType", 1),
            ("send", 1),
            ("setRequestHeader", 2),
            ("getResponseHeader", 1),
            ("getAllResponseHeaders", 0),
            ("abort", 0),
        ],
        method,
    )
}
