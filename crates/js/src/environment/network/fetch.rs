use super::*;

pub(super) fn headers(ctx: &mut Ctx, source: &Value) -> Js<Headers> {
    let mut out = Headers::new();
    if !source.boolean_value(ctx) {
        return Ok(out);
    }
    if ctx.is_array_value(source)? {
        for pair in items(ctx, source)? {
            if !pair.boolean_value(ctx) {
                continue;
            }
            out.insert(
                field(ctx, &pair, "0")?.to_string(),
                field(ctx, &pair, "1")?.to_string(),
            );
        }
    } else if source.as_obj().is_some() {
        let values = if ctx.member_get(source, "forEach")?.is_callable()
            && ctx.member_get(source, "get")?.is_callable()
        {
            let h = headers::make(ctx, source)?;
            ctx.member_get(&h, "__headers")?
        } else {
            source.clone()
        };
        for k in keys(ctx, &values)? {
            out.insert(k.clone(), field(ctx, &values, &k)?.to_string());
        }
    }
    Ok(out)
}
fn payload(ctx: &mut Ctx, body: &Value, h: &mut Headers) -> Js {
    if matches!(body, Undefined | Null) {
        return Ok(Value::str(""));
    }
    if ctx.is_array_buffer(body)
        || ctx
            .invoke(
                root(ctx, "clone.view"),
                Undefined,
                std::slice::from_ref(body),
            )?
            .boolean_value(ctx)
    {
        let data = encoding::bytes(ctx, body)?;
        return blob::view(ctx, &data);
    }
    let form = flag(ctx, body, "__isFormData")?;
    let params = global(ctx, "URLSearchParams")?;
    if (form || ctx.instance_of_value(body, &params)?)
        && !h.keys().any(|k| k.eq_ignore_ascii_case("content-type"))
    {
        h.insert(
            "Content-Type".into(),
            "application/x-www-form-urlencoded;charset=UTF-8".into(),
        );
    }
    if form {
        form::encoded(ctx, body)
    } else {
        Ok(Value::str(ctx.coerce_string(body)?))
    }
}
fn reason(ctx: &mut Ctx, signal: &Value) -> Js {
    let v = ctx.member_get(signal, "reason")?;
    Ok(if v.boolean_value(ctx) {
        v
    } else {
        exception(ctx, "AbortError", "The operation was aborted.")
    })
}
fn abort(ctx: &mut Ctx, job: Value, args: &[Value]) -> Js {
    if flag(ctx, &job, "settled")? {
        return Ok(Undefined);
    }
    ctx.member_set(&job, "settled", Bool(true))?;
    let error = reason(ctx, arg(args, 0))?;
    let reader = ctx.member_get(&job, "reader")?;
    if reader.boolean_value(ctx) {
        if let Ok(p) = invoke(ctx, &reader, "cancel", std::slice::from_ref(&error)) {
            let _ = invoke(ctx, &p, "catch", &[root(ctx, "window.noop")]);
        }
    }
    invoke(ctx, &job, "reject", &[error])
}
// Read one chunk per promise turn. Copy it before asking the source for
// another, as a source can reuse and mutate its backing store.
fn upload(ctx: &mut Ctx, job: &Value, req: Request) -> Js<()> {
    let chunks = RefCell::new(Vec::new());
    let state = RefCell::new(Some(req));
    let read = ctx.new_native_fn(
        "",
        1,
        Rc::new(move |ctx, job, args| {
            if flag(ctx, &job, "settled")? {
                return Ok(Undefined);
            }
            let result = arg(args, 0);
            if flag(ctx, result, "done")? {
                ctx.member_set(&job, "reader", Null)?;
                let Some(req) = state.take() else {
                    return Ok(Undefined);
                };
                let data = blob::view(ctx, &chunks.take())?;
                return step(ctx, job, req, data);
            }
            let chunk = ctx.member_get(result, "value")?;
            if !ctx.instance_of_value(&chunk, &root(ctx, "buffers.u8"))? {
                return Err(ctx.make_error(
                    "TypeError",
                    "Request body stream must yield Uint8Array chunks",
                ));
            }
            let bytes = encoding::bytes(ctx, &chunk)?;
            chunks.borrow_mut().extend(bytes);
            let reader = ctx.member_get(&job, "reader")?;
            let next = invoke(ctx, &reader, "read", &[])?;
            let read = ctx.member_get(&job, "read")?;
            invoke(ctx, &next, "then", &[read])
        }),
    );
    let read = bind(ctx, read, std::slice::from_ref(job))?;
    ctx.member_set(job, "read", read.clone())?;
    let reader = ctx.member_get(job, "reader")?;
    let p = invoke(ctx, &reader, "read", &[])?;
    let p = invoke(ctx, &p, "then", &[read])?;
    let reject = ctx.new_native_fn(
        "",
        1,
        Rc::new(|ctx, job, args| {
            ctx.member_set(&job, "settled", Bool(true))?;
            ctx.member_set(&job, "reader", Null)?;
            invoke(ctx, &job, "reject", args)
        }),
    );
    let reject = bind(ctx, reject, std::slice::from_ref(job))?;
    invoke(ctx, &p, "catch", &[reject])?;
    Ok(())
}
fn option(ctx: &mut Ctx, opts: &Value, input: &Value, k: &str, default: &str) -> Js<String> {
    if flag(ctx, opts, k)? {
        return Ok(field(ctx, opts, k)?.to_string());
    }
    if input.boolean_value(ctx) && flag(ctx, input, k)? {
        return Ok(field(ctx, input, k)?.to_string());
    }
    Ok(default.into())
}
pub(super) fn start(ctx: &mut Ctx, args: &[Value]) -> Js {
    let input = arg(args, 0);
    let mut opts = dictionary(ctx, arg(args, 1))?;
    let request = !matches!(body::state(ctx, input)?, Undefined);
    let url = if request {
        let copy = ctx.construct_value(root(ctx, "request.ctor"), &[input.clone(), opts])?;
        opts = body::state(ctx, &copy)?;
        field(ctx, &opts, "url")?
    } else if input.boolean_value(ctx) && flag(ctx, input, "url")? {
        field(ctx, input, "url")?
    } else {
        ctx.coerce_string(input)?
    };
    if url.contains('<') && url.contains(['\n', '\r', '\t']) {
        return Err(failed(ctx));
    }
    let method = option(ctx, &opts, &Undefined, "method", "GET")?.to_uppercase();
    let no_body = matches!(method.as_str(), "GET" | "HEAD");
    if request && no_body && !matches!(ctx.member_get(&opts, "body")?, Null | Undefined) {
        return Err(ctx.make_error("TypeError", "GET and HEAD requests cannot have a body"));
    }
    if let Ok(f) = global(ctx, "__swInterceptFetch") {
        if f.is_callable() {
            let res = ctx.invoke(
                f,
                Undefined,
                &[
                    Value::str(method.clone()),
                    Value::str(url.clone()),
                    opts.clone(),
                ],
            )?;
            if res.boolean_value(ctx) {
                return Ok(res);
            }
        }
    }
    let signal = ctx.member_get(&opts, "signal")?;
    if signal.boolean_value(ctx) && flag(ctx, &signal, "aborted")? {
        return Err(reason(ctx, &signal)?);
    }
    let source = ctx.member_get(&opts, "headers")?;
    let mut h = headers(ctx, &source)?;
    let raw = ctx.member_get(&opts, "body")?;
    let stream = global(ctx, "ReadableStream")?;
    let streaming = stream.is_callable() && ctx.instance_of_value(&raw, &stream)?;
    if streaming && (no_body || flag(ctx, &raw, "locked")? || flag(ctx, &raw, "_disturbed")?) {
        return Err(ctx.make_error("TypeError", "Unusable request body stream"));
    }
    let data = if no_body || streaming {
        Value::str("")
    } else {
        payload(ctx, &raw, &mut h)?
    };
    let mode = option(ctx, &opts, input, "mode", "cors")?;
    let credentials = option(ctx, &opts, input, "credentials", "same-origin")? == "include";
    let abs = body::absolute(ctx, &Value::str(url))?.to_rust_string_lossy(ctx);
    let req = Request::new(ctx, method, abs, h, mode, credentials)?;
    let pending = deferred(ctx)?;
    let reader = if streaming {
        invoke(ctx, &raw, "getReader", &[])?
    } else {
        Null
    };
    let job = object(
        ctx,
        &[
            ("resolve", pending.resolve),
            ("reject", pending.reject),
            ("reader", reader),
            ("settled", Bool(false)),
        ],
    )?;
    if signal.boolean_value(ctx) && ctx.member_get(&signal, "addEventListener")?.is_callable() {
        let f = ctx.new_native_fn("", 1, Rc::new(abort));
        let f = bind(ctx, f, &[job.clone(), signal.clone()])?;
        invoke(ctx, &signal, "addEventListener", &[Value::str("abort"), f])?;
    }
    if streaming {
        upload(ctx, &job, req)?;
    } else {
        step(ctx, job, req, data)?;
    }
    Ok(pending.promise)
}
