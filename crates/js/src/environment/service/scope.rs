use super::*;
use crate::realms::Realm;
fn evaluate(ctx: &mut Ctx, scope: &Value, src: &Value) -> Js {
    let eval = ctx
        .realm_value_for_host(scope, "service.eval")
        .ok_or(Undefined)?;
    let strict = crate::embedding::has_use_strict_directive(&ctx.coerce_string(src)?);
    crate::embedding::evaluate_script(ctx, eval, src.clone(), strict)
}
fn import(ctx: &mut Ctx, scope: Value, args: &[Value]) -> Js {
    let location = ctx.member_get(&scope, "location")?;
    for arg in args {
        let url = resolve(ctx, arg, &location)?;
        let raw = call(
            ctx,
            "__request",
            &[
                Value::str("GET"),
                Value::str(url),
                Value::str(""),
                Value::str("{}"),
            ],
        )?;
        let json = global(ctx, "JSON")?;
        let parsed = invoke(ctx, &json, "parse", &[raw])?;
        if !flag(ctx, &parsed, "ok")? {
            return Err(ctx.make_error("TypeError", "Failed to import worker script"));
        }
        let src = ctx.member_get(&parsed, "body")?;
        evaluate(ctx, &scope, &src)?;
    }
    Ok(Undefined)
}
pub(super) fn run(ctx: &mut Ctx, reg: &Value, sw: &Value, source: &Value) -> Js {
    let realm = Realm::new(ctx)?;
    let scope = realm.global.clone();
    let g = ctx.global_this();
    let children = ctx
        .realm_resource_for_host::<Scopes>(&g)
        .unwrap_or_else(|| {
            let children = Rc::new(Scopes::default());
            ctx.set_realm_resource_for_host(&g, children.clone());
            children
        });
    children
        .0
        .borrow_mut()
        .push(lumen::embed::WeakObject::new(&scope).unwrap());
    hidden(ctx, sw, "__scope", scope.clone())?;
    let host = ctx.member_get(&scope, "$262")?;
    let eval = ctx.member_get(&host, "evalScript")?;
    let proto = ctx
        .realm_value_for_host(&scope, "browser.functionPrototype")
        .ok_or(Undefined)?;
    collections::reflect(ctx, "setPrototypeOf", &[eval.clone(), proto])?;
    ctx.set_realm_value_for_host(&scope, "service.eval", eval);
    let ctor = global(ctx, "ServiceWorkerGlobalScope")?;
    let proto = ctx.member_get(&ctor, "prototype")?;
    collections::reflect(ctx, "setPrototypeOf", &[scope.clone(), proto])?;
    events::handlers::target(ctx, &scope)?;
    for name in "ServiceWorkerGlobalScope ServiceWorker ServiceWorkerRegistration Clients Client WindowClient EventTarget Event CustomEvent MessageEvent ExtendableMessageEvent ExtendableEvent FetchEvent CookieChangeEvent CookieStore Request Response Headers File Blob FormData URL URLSearchParams caches MessageChannel MessagePort DOMException TextEncoder TextDecoder WebSocketError ReadableStream WritableStream TransformStream AbortController AbortSignal structuredClone setTimeout clearTimeout setInterval clearInterval queueMicrotask console btoa atob crypto performance".split_whitespace(){
        let value=global(ctx,name)?;
        hidden(ctx,&scope,name,value)?;
    }
    for name in ["oninstall", "onactivate", "onfetch", "oncookiechange"] {
        ctx.member_set(&scope, name, Null)?;
    }
    let ctor = global(ctx, "URL")?;
    let url = ctx.member_get(sw, "scriptURL")?;
    let loc = ctx.construct_value(ctor, &[url])?;
    let clients = clients::make(ctx, sw)?;
    let store = cookies::make(ctx, false)?;
    for (k, v) in [
        ("self", scope.clone()),
        ("registration", reg.clone()),
        ("serviceWorker", sw.clone()),
        ("location", loc),
        ("clients", clients),
        ("cookieStore", store),
    ] {
        readonly(ctx, &scope, k, v)?;
    }
    hidden(
        ctx,
        &scope,
        "ExtendableCookieChangeEvent",
        root(ctx, "service.cookieEvent"),
    )?;
    let skip = ctx.new_native_fn(
        "skipWaiting",
        0,
        Rc::new(|ctx, sw, _| {
            hidden(ctx, &sw, "__skipWaiting", Bool(true))?;
            promise(ctx, Ok(Undefined))
        }),
    );
    let skip = bind(ctx, skip, std::slice::from_ref(sw))?;
    hidden(ctx, &scope, "skipWaiting", skip)?;
    let imports = ctx.new_native_fn("importScripts", 0, Rc::new(import));
    let imports = bind(ctx, imports, std::slice::from_ref(&scope))?;
    hidden(ctx, &scope, "importScripts", imports)?;
    let fetch = ctx.new_native_fn(
        "fetch",
        2,
        Rc::new(|ctx, _, args| network::fetch_request(ctx, args, false)),
    );
    hidden(ctx, &scope, "fetch", fetch)?;
    socket::install_service_worker(ctx, &realm)?;
    evaluate(ctx, &scope, source)
}
pub(crate) fn intercept(ctx: &mut Ctx, url: &str, opts: &Value) -> Js<Option<Value>> {
    let sw = ctx.member_get(&container(ctx), "controller")?;
    if sw.as_obj().is_none() {
        return Ok(None);
    }
    let scope = ctx.member_get(&sw, "__scope")?;
    if scope.as_obj().is_none() || flag(ctx, &sw, "__inFetch")? {
        return Ok(None);
    }
    let reg = ctx.member_get(&sw, "__registration")?;
    let base = base(ctx)?;
    let abs = resolve(ctx, &Value::str(url), &base)?;
    if !abs.starts_with(field(ctx, &reg, "scope")?.as_ref()) {
        return Ok(None);
    }
    let req = ctx.construct_value(root(ctx, "request.ctor"), &[Value::str(abs), opts.clone()])?;
    let ev = event(
        ctx,
        "FetchEvent",
        "fetch",
        &[("request", req), ("clientId", Value::str("client-1"))],
    )?;
    let bag = events::storage(ctx, &ev)?;
    hidden(ctx, &sw, "__inFetch", Bool(true))?;
    let result = dispatch(ctx, &scope, ev);
    hidden(ctx, &sw, "__inFetch", Bool(false))?;
    result?;
    if !flag(ctx, &bag, "__responded")? {
        return Ok(None);
    }
    let p = ctx.member_get(&bag, "__response")?;
    let check = ctx.new_native_fn(
        "",
        1,
        Rc::new(|ctx, _, args| {
            let v = arg(args, 0);
            if v.as_obj().is_some() && ctx.member_get(v, "text")?.is_callable() {
                return Ok(v.clone());
            }
            Err(ctx.make_error("TypeError", "FetchEvent did not return a Response"))
        }),
    );
    let reject = ctx.new_native_fn(
        "",
        1,
        Rc::new(|ctx, _, _| Err(ctx.make_error("TypeError", "FetchEvent response rejected"))),
    );
    invoke(ctx, &p, "then", &[check, reject]).map(Some)
}
