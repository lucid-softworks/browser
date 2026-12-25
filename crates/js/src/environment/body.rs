//! Fetch API object bindings and lazy response streams. Request copies read
//! internal slots even if scripts have shadowed the public accessors.
use super::*;
use collections::root;

const FIELDS: [&str; 10] = [
    "url",
    "method",
    "headers",
    "body",
    "credentials",
    "mode",
    "cache",
    "redirect",
    "referrer",
    "signal",
];
pub(super) fn state(ctx: &mut Ctx, input: &Value) -> Js {
    let map = root(ctx, "request.states");
    invoke(ctx, &map, "get", std::slice::from_ref(input))
}
fn slot(ctx: &mut Ctx, input: &Value) -> Js {
    let s = state(ctx, input)?;
    if matches!(s, Undefined) {
        return Err(ctx.make_error("TypeError", "Illegal invocation"));
    }
    Ok(s)
}
pub(super) fn absolute(ctx: &mut Ctx, input: &Value) -> Js {
    let raw = if input.boolean_value(ctx) && flag(ctx, input, "url")? {
        ctx.member_get(input, "url")?
    } else {
        input.clone()
    };
    let raw = Value::str(ctx.coerce_string(&raw)?);
    let doc = global(ctx, "document")?;
    let base = if doc.boolean_value(ctx) && flag(ctx, &doc, "baseURI")? {
        ctx.member_get(&doc, "baseURI")?
    } else {
        let loc = global(ctx, "location")?;
        ctx.member_get(&loc, "href")?
    };
    Ok(resolve(ctx, &raw, &base).map(Value::str).unwrap_or(raw))
}
fn request(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let input = arg(args, 0);
    let opts = dictionary(ctx, arg(args, 1))?;
    let source = state(ctx, input)?;
    let from = !matches!(source, Undefined);
    let s = ctx.new_object_with_proto(&Null);
    let url = if from {
        ctx.member_get(&source, "url")?
    } else {
        absolute(ctx, input)?
    };
    ctx.member_set(&s, "url", url)?;
    for key in &FIELDS[1..] {
        let mut value = ctx.member_get(&opts, key)?;
        let exact = matches!(*key, "body" | "referrer" | "signal");
        if matches!(value, Undefined) || !exact && !value.boolean_value(ctx) {
            value = if from {
                ctx.member_get(&source, key)?
            } else {
                match *key {
                    "method" => Value::str("GET"),
                    "credentials" => Value::str("same-origin"),
                    "mode" => Value::str("cors"),
                    "cache" => Value::str("default"),
                    "redirect" => Value::str("follow"),
                    "referrer" => Value::str("about:client"),
                    _ => Null,
                }
            };
        }
        if *key == "method" {
            value = Value::str(ctx.coerce_string(&value)?.to_uppercase());
        }
        if *key == "headers" {
            value = headers::make(ctx, &value)?;
        }
        ctx.member_set(&s, key, value)?;
    }
    invoke(ctx, &root(ctx, "request.states"), "set", &[obj.clone(), s])?;
    Ok(Undefined)
}
fn mime(ctx: &mut Ctx, s: &Value) -> Js {
    let h = ctx.member_get(s, "headers")?;
    let ty = invoke(ctx, &h, "get", &[Value::str("content-type")])?;
    Ok(if ty.boolean_value(ctx) {
        ty
    } else {
        Value::str("")
    })
}
fn request_read(ctx: &mut Ctx, obj: Value, op: &str, _: &[Value]) -> Js {
    let s = slot(ctx, &obj)?;
    if op == "clone" {
        let ctor = root(ctx, "request.ctor");
        return ctx.construct_value(ctor, &[obj]);
    }
    let body = ctx.member_get(&s, "body")?;
    let result = (|| {
        if op == "formData" && body.as_obj().is_some() && flag(ctx, &body, "__isFormData")? {
            return form::copy(ctx, &body);
        }
        if matches!(op, "blob" | "formData")
            && body.as_obj().is_some()
            && flag(ctx, &body, "__blobBytes")?
        {
            if op == "blob" {
                return Ok(body);
            }
            let text = blob::text(blob::bytes(ctx, &body)?);
            let ty = if flag(ctx, &body, "type")? {
                ctx.member_get(&body, "type")?
            } else {
                mime(ctx, &s)?
            };
            let ty = ty.to_rust_string_lossy(ctx);
            return form::parse(ctx, &text, &ty);
        }
        let text = if matches!(body, Null | Undefined) {
            if op == "json" {
                "null".into()
            } else {
                "".into()
            }
        } else {
            ctx.coerce_string(&body)?
        };
        read_text(ctx, op, &s, text)
    })();
    promise(ctx, result)
}
fn read_text(ctx: &mut Ctx, op: &str, s: &Value, text: Rc<str>) -> Js {
    match op {
        "json" => {
            let json = global(ctx, "JSON")?;
            invoke(ctx, &json, "parse", &[Value::str(text)])
        }
        "formData" => {
            let ty = mime(ctx, s)?.to_rust_string_lossy(ctx);
            form::parse(ctx, &text, &ty)
        }
        "blob" => {
            let ty = mime(ctx, s)?;
            blob::make(ctx, primitives::decode_lumen_string(&text).as_bytes(), ty)
        }
        _ => Ok(Value::str(text)),
    }
}
fn set_type(ctx: &mut Ctx, h: &Value, ty: Value) -> Js<()> {
    let k = Value::str("content-type");
    if ty.boolean_value(ctx) && !invoke(ctx, h, "has", std::slice::from_ref(&k))?.boolean_value(ctx)
    {
        invoke(ctx, h, "set", &[k, ty])?;
    }
    Ok(())
}
fn body_init(ctx: &mut Ctx, v: &Value, h: &Value) -> Js {
    if matches!(v, Null | Undefined) {
        return Ok(Null);
    }
    if v.is_string() {
        return Ok(v.clone());
    }
    if ctx.is_array_buffer(v)
        || ctx
            .invoke(root(ctx, "clone.view"), Undefined, std::slice::from_ref(v))?
            .boolean_value(ctx)
    {
        let data = encoding::bytes(ctx, v)?;
        return blob::view(ctx, &data);
    }
    if flag(ctx, v, "__isFormData")? {
        let (text, ty) = form::multipart(ctx, v)?;
        set_type(ctx, h, Value::str(ty))?;
        return Ok(Value::str(text));
    }
    if flag(ctx, v, "__blobBytes")? {
        let ty = ctx.member_get(v, "type")?;
        set_type(ctx, h, ty)?;
        let data = blob::bytes(ctx, v)?;
        return blob::view(ctx, &data);
    }
    let ctor = global(ctx, "URLSearchParams")?;
    if ctx.instance_of_value(v, &ctor)? {
        set_type(
            ctx,
            h,
            Value::str("application/x-www-form-urlencoded;charset=UTF-8"),
        )?;
    }
    Ok(Value::str(ctx.coerce_string(v)?))
}
fn response(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let opts = dictionary(ctx, arg(args, 1))?;
    let status = ctx.member_get(&opts, "status")?;
    let code = if matches!(status, Undefined) {
        200
    } else {
        ctx.coerce_number(&status)?.trunc().rem_euclid(4294967296.) as u32 as i32
    };
    let text = ctx.member_get(&opts, "statusText")?;
    let text = if matches!(text, Undefined) {
        Value::str("")
    } else {
        Value::str(ctx.coerce_string(&text)?)
    };
    let h = ctx.member_get(&opts, "headers")?;
    let h = if h.boolean_value(ctx)
        && ctx.member_get(&h, "get")?.is_callable()
        && ctx.member_get(&h, "append")?.is_callable()
    {
        h
    } else {
        headers::make(ctx, &h)?
    };
    let url = if flag(ctx, &opts, "url")? {
        Value::str(field(ctx, &opts, "url")?)
    } else {
        Value::str("")
    };
    let redirected = flag(ctx, &opts, "redirected")?;
    let ty = if flag(ctx, &opts, "type")? {
        ctx.member_get(&opts, "type")?
    } else {
        Value::str("default")
    };
    let body = body_init(ctx, arg(args, 0), &h)?;
    for (k, v) in [
        ("status", Num(code.into())),
        ("statusText", text),
        ("ok", Bool((200..300).contains(&code))),
        ("headers", h),
        ("url", url),
        ("redirected", Bool(redirected)),
        ("type", ty),
        ("bodyUsed", Bool(false)),
        ("__body", body),
        ("__isResponse", Bool(true)),
    ] {
        ctx.member_set(obj, k, v)?;
    }
    Ok(Undefined)
}
fn bytes(ctx: &mut Ctx, body: &Value) -> Js<Vec<u8>> {
    match body {
        Null | Undefined => Ok(vec![]),
        Value::Str(s) => Ok(primitives::decode_lumen_string(s).into_bytes()),
        _ => encoding::bytes(ctx, body),
    }
}
fn consume(ctx: &mut Ctx, obj: Value, op: &str, _: &[Value]) -> Js {
    let body = ctx.member_get(&obj, "__body")?;
    if op == "clone" {
        return ctx.construct_value(root(ctx, "response.ctor"), &[body, obj]);
    }
    let stream = ctx.member_get(&obj, "__bodyStream")?;
    let result = (|| {
        if flag(ctx, &obj, "bodyUsed")?
            || stream.boolean_value(ctx) && flag(ctx, &stream, "locked")?
        {
            return Err(ctx.make_error("TypeError", "Body already used"));
        }
        ctx.member_set(&obj, "bodyUsed", Bool(!matches!(body, Null)))?;
        if matches!(op, "blob" | "arrayBuffer") {
            let data = bytes(ctx, &body)?;
            if op == "arrayBuffer" {
                return blob::buffer(ctx, &data);
            }
            let ty = mime(ctx, &obj)?;
            return blob::make(ctx, &data, ty);
        }
        let text = match body {
            Null => "".into(),
            Value::Str(_) => ctx.coerce_string(&body)?,
            _ => {
                let data = bytes(ctx, &body)?;
                let data = data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&data);
                String::from_utf8_lossy(data).into_owned().into()
            }
        };
        read_text(ctx, op, &obj, text)
    })();
    promise(ctx, result)
}
fn stream(ctx: &mut Ctx, obj: Value, _: &[Value]) -> Js {
    let existing = ctx.member_get(&obj, "__bodyStream")?;
    if existing.boolean_value(ctx) {
        return Ok(existing);
    }
    if matches!(ctx.member_get(&obj, "__body")?, Null) {
        return Ok(Null);
    }
    let f = ctx.new_native_fn(
        "pull",
        1,
        Rc::new(|ctx, obj, args| {
            let controller = arg(args, 0);
            if !flag(ctx, &obj, "bodyUsed")? {
                ctx.member_set(&obj, "bodyUsed", Bool(true))?;
                let body = ctx.member_get(&obj, "__body")?;
                let data = bytes(ctx, &body)?;
                let chunk = blob::view(ctx, &data)?;
                invoke(ctx, controller, "enqueue", &[chunk])?;
            }
            invoke(ctx, controller, "close", &[])
        }),
    );
    let pull = bind(ctx, f, std::slice::from_ref(&obj))?;
    let source = object(ctx, &[("pull", pull)])?;
    let ctor = global(ctx, "ReadableStream")?;
    let stream = ctx.construct_value(ctor, &[source])?;
    hidden(ctx, &obj, "__bodyStream", stream.clone())?;
    Ok(stream)
}
fn factory(ctx: &mut Ctx, _: Value, op: &str, args: &[Value]) -> Js {
    let value = arg(args, 0);
    let init = arg(args, 1);
    let opts = object(ctx, &[])?;
    let mut body = Value::str("");
    match op {
        "json" => {
            let init = dictionary(ctx, init)?;
            let h = ctx.member_get(&init, "headers")?;
            let h = headers::make(ctx, &h)?;
            set_type(ctx, &h, Value::str("application/json"))?;
            ctx.member_set(&opts, "headers", h)?;
            for k in ["status", "statusText"] {
                let v = ctx.member_get(&init, k)?;
                ctx.member_set(&opts, k, v)?;
            }
            let json = global(ctx, "JSON")?;
            body = invoke(ctx, &json, "stringify", std::slice::from_ref(value))?;
        }
        "redirect" => {
            let status = if init.boolean_value(ctx) {
                init.clone()
            } else {
                Num(302.)
            };
            ctx.member_set(&opts, "status", status)?;
            ctx.member_set(&opts, "redirected", Bool(true))?;
            let headers = object(ctx, &[("location", value.clone())])?;
            ctx.member_set(&opts, "headers", headers)?;
        }
        _ => {
            ctx.member_set(&opts, "status", Num(0.))?;
            ctx.member_set(&opts, "type", Value::str("error"))?;
        }
    }
    ctx.construct_value(root(ctx, "response.ctor"), &[body, opts])
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let ctor = global(ctx, "WeakMap")?;
    let map = ctx.construct_value(ctor, &[])?;
    ctx.set_realm_value_for_host(&g, "request.states", map);
    let ctor = constructor(ctx, "Request", 2, request)?;
    hidden(ctx, &g, "Request", ctor.clone())?;
    ctx.set_realm_value_for_host(&g, "request.ctor", ctor.clone());
    let p = ctx.member_get(&ctor, "prototype")?;
    for k in FIELDS {
        let f = ctx.new_native_fn(
            k,
            0,
            Rc::new(move |ctx, obj, _| {
                let s = slot(ctx, &obj)?;
                ctx.member_get(&s, k)
            }),
        );
        ctx.define_accessor_value(&p, k, Some(f), None, true);
    }
    methods(
        ctx,
        &p,
        &[
            ("clone", 0),
            ("text", 0),
            ("json", 0),
            ("blob", 0),
            ("formData", 0),
        ],
        request_read,
    )?;
    let f = ctx.new_native_fn(
        "__requestState",
        1,
        Rc::new(|ctx, _, args| state(ctx, arg(args, 0))),
    );
    hidden(ctx, &g, "__requestState", f)?;
    let ctor = constructor(ctx, "Response", 2, response)?;
    hidden(ctx, &g, "Response", ctor.clone())?;
    ctx.set_realm_value_for_host(&g, "response.ctor", ctor.clone());
    let p = ctx.member_get(&ctor, "prototype")?;
    let f = ctx.new_native_fn("get body", 0, Rc::new(stream));
    ctx.define_accessor_value(&p, "body", Some(f), None, true);
    methods(
        ctx,
        &p,
        &[
            ("clone", 0),
            ("text", 0),
            ("json", 0),
            ("arrayBuffer", 0),
            ("blob", 0),
            ("formData", 0),
        ],
        consume,
    )?;
    methods(
        ctx,
        &ctor,
        &[("json", 2), ("error", 0), ("redirect", 2)],
        factory,
    )?;
    let ctor = constructor(ctx, "EventSource", 1, |ctx, obj, args| {
        let url = absolute(ctx, arg(args, 0)).unwrap_or_else(|_| Value::str(""));
        ctx.member_set(obj, "url", url)?;
        ctx.member_set(obj, "readyState", Num(0.))?;
        ctx.member_set(obj, "withCredentials", Bool(false))?;
        Ok(Undefined)
    })?;
    hidden(ctx, &g, "EventSource", ctor.clone())?;
    let p = ctx.member_get(&ctor, "prototype")?;
    for (i, k) in ["CONNECTING", "OPEN", "CLOSED"].into_iter().enumerate() {
        ctx.member_set(&ctor, k, Num(i as f64))?;
        ctx.member_set(&p, k, Num(i as f64))?;
    }
    methods(ctx, &p, &[("close", 0)], |ctx, obj, _, _| {
        ctx.member_set(&obj, "readyState", Num(2.))?;
        Ok(Undefined)
    })
}
