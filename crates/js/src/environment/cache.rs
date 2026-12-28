//! In-memory CacheStorage. Each cache owns response snapshots, and reads
//! return fresh bodies that can be consumed independently.
use super::*;
use collections::root;
fn get(ctx: &mut Ctx, input: &Value) -> Js<bool> {
    Ok(input.as_obj().is_none()
        || !flag(ctx, input, "method")?
        || field(ctx, input, "method")?.eq_ignore_ascii_case("GET"))
}
fn url(ctx: &mut Ctx, input: &Value) -> Js<Rc<str>> {
    if input.as_obj().is_some() && !matches!(ctx.member_get(input, "url")?, Undefined | Null) {
        return field(ctx, input, "url");
    }
    let loc = global(ctx, "location")?;
    let base = ctx.member_get(&loc, "href")?;
    resolve(ctx, input, &base).or_else(|_| ctx.coerce_string(input))
}
fn find(ctx: &mut Ctx, list: &Value, input: &Value, opts: &Value) -> Js<Option<usize>> {
    let opts = dictionary(ctx, opts)?;
    if !flag(ctx, &opts, "ignoreMethod")? && !get(ctx, input)? {
        return Ok(None);
    }
    let ignore = flag(ctx, &opts, "ignoreSearch")?;
    let target = url(ctx, input)?;
    for (i, record) in items(ctx, list)?.into_iter().enumerate() {
        let stored = field(ctx, &record, "url")?;
        if stored == target || ignore && stored.split('?').next() == target.split('?').next() {
            return Ok(Some(i));
        }
    }
    Ok(None)
}
fn copy(ctx: &mut Ctx, v: Value) -> Js {
    if v.boolean_value(ctx) && ctx.member_get(&v, "clone")?.is_callable() {
        invoke(ctx, &v, "clone", &[])
    } else {
        Ok(v)
    }
}
fn put(ctx: &mut Ctx, list: &Value, input: &Value, response: &Value) -> Js {
    if !get(ctx, input)? {
        return Err(ctx.make_error("TypeError", "Cache.put: only GET requests can be cached."));
    }
    if !response.boolean_value(ctx) {
        return Err(ctx.make_error("TypeError", "Cache.put: response required."));
    }
    if matches!(ctx.member_get(response, "status")?, Num(206.)) {
        return Err(ctx.make_error("TypeError", "Cannot cache a partial response."));
    }
    if &*field(ctx, response, "type")? == "error" {
        return Err(ctx.make_error("TypeError", "Cannot cache a network error."));
    }
    let href = Value::str(url(ctx, input)?);
    let snapshot = copy(ctx, response.clone())?;
    let rec = object(ctx, &[("url", href.clone()), ("response", snapshot)])?;
    if let Some(i) = find(ctx, list, &href, &Undefined)? {
        ctx.member_set(list, &i.to_string(), rec)?;
    } else {
        invoke(ctx, list, "push", &[rec])?;
    }
    Ok(Undefined)
}
fn add(ctx: &mut Ctx, cache: Value, op: &str, input: &Value) -> Js {
    let reqs = if op == "add" {
        vec![input.clone()]
    } else if input.boolean_value(ctx) {
        items(ctx, input)?
    } else {
        vec![]
    };
    let mut promises = vec![];
    for request in reqs {
        let p = if get(ctx, &request)? {
            let p = call(ctx, "fetch", std::slice::from_ref(&request))?;
            let f = ctx.new_native_fn(
                "",
                2,
                Rc::new(|ctx, cache, args| {
                    let res = arg(args, 1);
                    if !res.boolean_value(ctx) || !flag(ctx, res, "ok")? {
                        return Err(ctx.make_error("TypeError", "Cache.addAll: request failed."));
                    }
                    invoke(ctx, &cache, "put", args)
                }),
            );
            let cb = bind(ctx, f, &[cache.clone(), request])?;
            invoke(ctx, &p, "then", &[cb])?
        } else {
            let e = ctx.make_error(
                "TypeError",
                "Cache.addAll: only GET requests can be cached.",
            );
            promise(ctx, Err(e))?
        };
        promises.push(p);
    }
    let ctor = global(ctx, "Promise")?;
    let list = ctx.make_array(promises);
    let all = invoke(ctx, &ctor, "all", &[list])?;
    invoke(ctx, &all, "then", &[root(ctx, "window.noop")])
}
fn lookup(ctx: &mut Ctx, cache: Value, op: &str, args: &[Value]) -> Js {
    let list = ctx.member_get(&cache, "__entries")?;
    let input = arg(args, 0);
    let opts = arg(args, 1);
    if op == "put" {
        return put(ctx, &list, input, opts);
    }
    if matches!(op, "add" | "addAll") {
        return add(ctx, cache, op, input);
    }
    let records = if matches!(input, Undefined) && matches!(op, "matchAll" | "keys") {
        items(ctx, &list)?
    } else {
        let i = find(ctx, &list, input, opts)?;
        if op == "delete" {
            if let Some(i) = i {
                invoke(ctx, &list, "splice", &[Num(i as f64), Num(1.)])?;
            }
            return Ok(Bool(i.is_some()));
        }
        if let Some(i) = i {
            vec![ctx.member_get(&list, &i.to_string())?]
        } else {
            vec![]
        }
    };
    let mut result = vec![];
    for rec in records {
        if op == "keys" {
            let url = ctx.member_get(&rec, "url")?;
            result.push(ctx.construct_value(root(ctx, "request.ctor"), &[url])?);
        } else {
            let res = ctx.member_get(&rec, "response")?;
            let cloned = copy(ctx, res)?;
            if op == "match" {
                return Ok(cloned);
            }
            result.push(cloned);
        }
    }
    Ok(if op == "match" {
        Undefined
    } else {
        ctx.make_array(result)
    })
}
fn storage(ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
    let store = root(ctx, "cache.store");
    if op == "keys" {
        let obj = global(ctx, "Object")?;
        return invoke(ctx, &obj, "keys", &[store]);
    }
    if op == "match" {
        let opts = dictionary(ctx, arg(args, 1))?;
        let names = if flag(ctx, &opts, "cacheName")? {
            vec![field(ctx, &opts, "cacheName")?.to_string()]
        } else {
            keys(ctx, &store)?
        };
        for name in names {
            let cache = ctx.member_get(&store, &name)?;
            if !matches!(cache, Undefined) {
                let result = lookup(ctx, cache, "match", args)?;
                if !matches!(result, Undefined) {
                    return Ok(result);
                }
            }
        }
        return Ok(Undefined);
    }
    let name = ctx.coerce_string(arg(args, 0))?;
    let cache = ctx.member_get(&store, &name)?;
    let present = !matches!(cache, Undefined);
    match op {
        "has" => Ok(Bool(present)),
        "delete" => {
            collections::reflect(ctx, "deleteProperty", &[store, Value::str(name)])?;
            Ok(Bool(present))
        }
        _ if present => Ok(cache),
        _ => {
            let cache = instance(ctx, "Cache")?;
            let list = ctx.make_array(vec![]);
            hidden(ctx, &cache, "__entries", list)?;
            ctx.member_set(&store, &name, cache.clone())?;
            Ok(cache)
        }
    }
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let store = ctx.new_object_with_proto(&Null);
    ctx.set_realm_value_for_host(&g, "cache.store", store);
    let api = wrappers::Interfaces::new(ctx)?;
    for name in ["Cache", "CacheStorage"] {
        api.install(ctx, name, None, false)?;
        let ctor = global(ctx, name)?;
        let p = ctx.member_get(&ctor, "prototype")?;
        if name == "Cache" {
            methods(
                ctx,
                &p,
                &[
                    ("match", 2),
                    ("matchAll", 2),
                    ("put", 2),
                    ("add", 1),
                    ("addAll", 1),
                    ("delete", 2),
                    ("keys", 2),
                ],
                |ctx, obj, op, args| {
                    let result = lookup(ctx, obj, op, args);
                    promise(ctx, result)
                },
            )?;
        } else {
            methods(
                ctx,
                &p,
                &[
                    ("open", 1),
                    ("has", 1),
                    ("delete", 1),
                    ("keys", 0),
                    ("match", 2),
                ],
                |ctx, _, op, args| {
                    let result = storage(ctx, op, args);
                    promise(ctx, result)
                },
            )?;
        }
    }
    let caches = instance(ctx, "CacheStorage")?;
    hidden(ctx, &g, "caches", caches)
}
