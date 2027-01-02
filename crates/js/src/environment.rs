//! Native bindings for the browser global object and its associated objects.
use super::*;
use wrappers::hidden;
use Value::{Bool, Null, Num, Undefined};
pub(super) mod activation;
pub(super) mod animation;
pub(super) mod audio;
pub(super) mod blob;
pub(super) mod body;
pub(super) mod cache;
pub(super) mod canvas;
pub(super) mod channel;
pub(super) mod clear;
pub(super) mod clipboard;
pub(super) mod clone;
pub(super) mod cookies;
pub(crate) mod cssom;
pub(super) mod custom;
pub(super) mod dataset;
pub(super) mod documents;
mod editing;
pub(super) mod elements;
pub(super) mod focus;
pub(super) mod form;
pub(super) mod frames;
pub(super) mod headers;
pub(super) mod input;
pub(crate) mod lifecycle;
pub(super) mod location;
pub(super) mod locks;
pub(super) mod matrix;
pub(super) mod media;
pub(super) mod mse;
pub(crate) use media::time_ranges;
pub(super) mod navigator;
pub(super) mod network;
pub(super) mod nodes;
pub(super) mod observers;
pub(super) mod peer;
pub(super) mod performance;
pub(super) mod pip;
pub(super) mod points;
pub(super) mod ranges;
pub(crate) mod remote;
pub(crate) mod sanitizer;
pub(super) mod scroll;
pub(super) mod service;
pub(super) mod shadow;
pub(super) mod socket;
pub(super) mod streams;
pub(super) mod template;
mod viewport;
pub(super) mod webauthn;
pub(super) mod xml;
type Js<T = Value> = Result<T, Value>;
// A native method can be called through another window's proxy. Route
// host-side effects to the method's own realm just like DOM primitives.
pub(super) fn enter_host(ctx: &Ctx) -> Option<host_context::HostContextGuard> {
    ctx.realm_resource_for_host::<HostContext>(&ctx.global_this())
        .map(|host| host.enter())
}
fn arg(args: &[Value], i: usize) -> &Value {
    args.get(i).unwrap_or(&Undefined)
}
pub(crate) fn global(ctx: &mut Ctx, name: &str) -> Js {
    // Host-only primitives and state live in realm host storage; internal `__` names never
    // resolve from the page global, so page scripts can neither read nor shadow them.
    if name.starts_with("__") {
        return Ok(host_get(ctx, name));
    }
    ctx.member_get(&ctx.global_this(), name)
}
pub(crate) fn invoke(ctx: &mut Ctx, obj: &Value, op: &str, args: &[Value]) -> Js {
    let f = ctx.member_get(obj, op)?;
    ctx.invoke(f, obj.clone(), args)
}
pub(crate) fn call(ctx: &mut Ctx, name: &str, args: &[Value]) -> Js {
    let g = ctx.global_this();
    if name.starts_with("__") {
        let f = host_get(ctx, name);
        return ctx.invoke(f, g, args);
    }
    invoke(ctx, &g, name, args)
}
pub(crate) fn object(ctx: &mut Ctx, fields: &[(&str, Value)]) -> Js {
    let o = Value::Obj(ctx.new_object());
    for (k, v) in fields {
        ctx.member_set(&o, k, v.clone())?;
    }
    Ok(o)
}
fn readonly(ctx: &mut Ctx, obj: &Value, k: &str, v: Value) -> Js<()> {
    let desc = ctx.new_object_with_proto(&Null);
    for (key, value) in [
        ("value", v),
        ("configurable", Bool(true)),
        ("enumerable", Bool(true)),
    ] {
        ctx.member_set(&desc, key, value)?;
    }
    ctx.invoke(
        collections::root(ctx, "browser.defineProperty"),
        Undefined,
        &[obj.clone(), Value::str(k), desc],
    )?;
    Ok(())
}
fn flag(ctx: &mut Ctx, obj: &Value, k: &str) -> Js<bool> {
    Ok(ctx.member_get(obj, k)?.boolean_value(ctx))
}
pub(crate) fn exception(ctx: &mut Ctx, name: &str, msg: &str) -> Value {
    match global(ctx, "DOMException")
        .and_then(|f| ctx.construct_value(f, &[Value::str(msg), Value::str(name)]))
    {
        Ok(v) | Err(v) => v,
    }
}
fn promise(ctx: &mut Ctx, result: Js) -> Js {
    let p = global(ctx, "Promise")?;
    match result {
        Ok(v) => invoke(ctx, &p, "resolve", &[v]),
        Err(e) => invoke(ctx, &p, "reject", &[e]),
    }
}
pub(crate) fn bind(ctx: &mut Ctx, f: Value, args: &[Value]) -> Js {
    let bind = ctx
        .realm_value_for_host(&ctx.global_this(), "window.bind")
        .unwrap();
    ctx.invoke(bind, f, args)
}
fn methods(
    ctx: &mut Ctx,
    obj: &Value,
    entries: &[(&'static str, usize)],
    run: fn(&mut Ctx, Value, &'static str, &[Value]) -> Js,
) -> Js<()> {
    for &(name, n) in entries {
        let f = ctx.new_native_fn(
            name,
            n,
            Rc::new(move |ctx, obj, args| run(ctx, obj, name, args)),
        );
        if name.starts_with("__") && ctx.values_strict_equal(obj, &ctx.global_this()) {
            set_host_value(ctx, name, f)?;
        } else {
            ctx.member_set(obj, name, f)?;
        }
    }
    Ok(())
}
fn noop(ctx: &mut Ctx, obj: &Value, names: &str) -> Js<()> {
    let f = ctx
        .realm_value_for_host(&ctx.global_this(), "window.noop")
        .unwrap();
    for name in names.split_whitespace() {
        ctx.member_set(obj, name, f.clone())?;
    }
    Ok(())
}
fn substr(ctx: &mut Ctx, obj: Value, args: &[Value]) -> Js {
    let s = Value::str(ctx.coerce_string(&obj)?);
    let len = ctx
        .member_get(&s, "length")?
        .as_num_opt()
        .unwrap_or_default();
    let int = |ctx: &mut Ctx, v: &Value| -> Js<f64> {
        Ok((ctx.coerce_number(v)?.trunc().rem_euclid(4294967296.) as u32 as i32) as f64)
    };
    let start = int(ctx, arg(args, 0))?;
    let start = if start < 0. {
        (len + start).max(0.)
    } else {
        start
    };
    let count = if matches!(arg(args, 1), Undefined) {
        len - start
    } else {
        int(ctx, &args[1])?
    };
    if count <= 0. || start >= len {
        return Ok(Value::str(""));
    }
    invoke(
        ctx,
        &s,
        "slice",
        &[Num(start), Num((start + count).min(len))],
    )
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let f = ctx.new_native_fn("fn", 0, Rc::new(|_, _, _| Ok(Undefined)));
    let b = ctx.member_get(&f, "bind")?;
    ctx.set_realm_value_for_host(&g, "window.bind", b);
    ctx.set_realm_value_for_host(&g, "window.noop", f);
    let string = global(ctx, "String")?;
    let p = ctx.member_get(&string, "prototype")?;
    if !ctx.member_get(&p, "substr")?.is_callable() {
        let f = ctx.new_native_fn("substr", 2, Rc::new(substr));
        hidden(ctx, &p, "substr", f)?;
    }
    location::install(ctx, &g)?;
    sanitizer::install(ctx, &g)?;
    viewport::install(ctx, &g)?;
    lifecycle::install(ctx, &g)?;
    activation::install(ctx, &g)?;
    wrappers::Interfaces::new(ctx)?.install(ctx, "ScreenOrientation", Some("EventTarget"), true)?;
    let orientation = instance(ctx, "ScreenOrientation")?;
    const ORIENTATION: &str = "screen.orientation";
    ctx.set_realm_value_for_host(&g, ORIENTATION, orientation.clone());
    events::handlers::init_listeners(ctx, &orientation)?;
    ctx.member_set(&orientation, "onchange", Null)?;
    let proto = prototype(ctx, "ScreenOrientation")?;
    // The desktop screen is fixed, even when its window is resized.
    for (key, value) in [
        ("type", Value::str("landscape-primary")),
        ("angle", Num(0.)),
    ] {
        let get = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, this, _| {
                if !ctx.values_strict_equal(&this, &collections::root(ctx, ORIENTATION)) {
                    return Err(ctx.make_error("TypeError", "Illegal invocation"));
                }
                Ok(value.clone())
            }),
        );
        ctx.define_accessor_value(&proto, key, Some(get), None, true);
    }
    let screen = object(
        ctx,
        &[
            ("width", Num(1512.)),
            ("height", Num(982.)),
            ("availLeft", Num(0.)),
            ("availTop", Num(0.)),
            ("availWidth", Num(1512.)),
            ("availHeight", Num(944.)),
            ("colorDepth", Num(24.)),
            ("pixelDepth", Num(24.)),
            ("orientation", orientation),
        ],
    )?;
    ctx.member_set(&g, "screen", screen)?;
    noop(
        ctx,
        &g,
        "moveTo moveBy resizeTo resizeBy focus blur print close stop alert",
    )?;
    methods(
        ctx,
        &g,
        &[("confirm", 0), ("prompt", 0)],
        |_, _, name, _| Ok(if name == "confirm" { Bool(false) } else { Null }),
    )
}

fn field(ctx: &mut Ctx, obj: &Value, key: &str) -> Js<Rc<str>> {
    let v = ctx.member_get(obj, key)?;
    ctx.coerce_string(&v)
}
fn number(ctx: &mut Ctx, obj: &Value, key: &str) -> Js<f64> {
    let v = ctx.member_get(obj, key)?;
    ctx.coerce_number(&v)
}
fn items(ctx: &mut Ctx, list: &Value) -> Js<Vec<Value>> {
    let n = number(ctx, list, "length")? as usize;
    (0..n)
        .map(|i| ctx.member_get(list, &i.to_string()))
        .collect()
}
fn query(ctx: &mut Ctx, selector: &str) -> Js<Vec<Value>> {
    let d = global(ctx, "document")?;
    let list = invoke(ctx, &d, "querySelectorAll", &[Value::str(selector)])?;
    items(ctx, &list)
}
pub(crate) fn event(ctx: &mut Ctx, ctor: &str, name: &str, fields: &[(&str, Value)]) -> Js {
    let c = global(ctx, ctor)?;
    let init = object(ctx, fields)?;
    ctx.construct_value(c, &[Value::str(name), init])
}

/// Lumen's host constructor callback receives no receiver or new.target.
/// Its construct trap supplies both the argument list and the actual target,
/// including when a page-defined subclass calls super().
pub(crate) fn constructor(
    ctx: &mut Ctx,
    name: &'static str,
    arity: usize,
    init: impl Fn(&mut Ctx, &Value, &[Value]) -> Js + 'static,
) -> Js {
    let target = ctx.new_native_fn(
        name,
        arity,
        Rc::new(|ctx, _, _| Err(ctx.make_error("TypeError", "Constructor requires new"))),
    );
    let proto = Value::Obj(ctx.new_object());
    ctx.set_constructor_prototype(&target, &proto);
    let trap = ctx.new_native_fn(
        "construct",
        3,
        Rc::new(move |ctx, _, args| {
            let p = ctx.member_get(arg(args, 2), "prototype")?;
            let obj = if p.as_obj().is_some() {
                ctx.new_object_with_proto(&p)
            } else {
                Value::Obj(ctx.new_object())
            };
            let args = items(ctx, arg(args, 1))?;
            init(ctx, &obj, &args)?;
            Ok(obj)
        }),
    );
    let handler = ctx.new_object_with_proto(&Null);
    ctx.member_set(&handler, "construct", trap)?;
    let ctor = ctx.construct_value(
        collections::root(ctx, "collections.proxy"),
        &[target, handler],
    )?;
    ctx.member_set(&proto, "constructor", ctor.clone())?;
    Ok(ctor)
}

pub(crate) fn json_result(ctx: &mut Ctx, op: &str) -> Js {
    let value = call(ctx, op, &[])?;
    let json = global(ctx, "JSON")?;
    invoke(ctx, &json, "stringify", &[value])
}
pub(crate) fn stylesheet_events(ctx: &mut Ctx, events: &[(usize, String, bool)]) -> Js {
    let doc = global(ctx, "document")?;
    for (id, href, ok) in events {
        let id = Num(*id as f64);
        let Some(n) = wrappers::node_id(ctx, &id) else {
            continue;
        };
        let link = creation::document::wrap(ctx, n)?;
        let root = ctx.member_get(&doc, "documentElement")?;
        if !invoke(ctx, &root, "contains", std::slice::from_ref(&link))?.boolean_value(ctx)
            || flag(ctx, &link, "disabled")?
        {
            continue;
        }
        if !matches!(activation::attr(ctx,&link,"href")?,Value::Str(v) if primitives::decode_lumen_string(&v)==*href)
        {
            continue;
        }
        if !matches!(activation::attr(ctx,&link,"rel")?,Value::Str(v) if v.split_whitespace().any(|s|s.eq_ignore_ascii_case("stylesheet")))
        {
            continue;
        }
        let e = event(ctx, "Event", if *ok { "load" } else { "error" }, &[])?;
        invoke(ctx, &link, "dispatchEvent", &[e])?;
    }
    Ok(Undefined)
}

fn iterator(ctx: &mut Ctx, obj: &Value, method: &str) -> Js<()> {
    let f = ctx.member_get(obj, method)?;
    install_iterator(ctx, obj, f)
}
fn install_iterator(ctx: &mut Ctx, obj: &Value, f: Value) -> Js<()> {
    let sym = global(ctx, "Symbol")?;
    let key = ctx.member_get(&sym, "iterator")?;
    let desc = object(
        ctx,
        &[
            ("value", f),
            ("writable", Bool(true)),
            ("configurable", Bool(true)),
        ],
    )?;
    ctx.invoke(
        collections::root(ctx, "browser.defineProperty"),
        Undefined,
        &[obj.clone(), key, desc],
    )?;
    Ok(())
}
/// The Promise constructor invokes its executor synchronously. Bind a
/// traced record so no native closure owns a hidden edge to a JS object.
struct Deferred {
    promise: Value,
    resolve: Value,
    reject: Value,
}
fn deferred(ctx: &mut Ctx) -> Js<Deferred> {
    let record = ctx.new_object_with_proto(&Null);
    let executor = ctx.new_native_fn(
        "",
        2,
        Rc::new(|ctx, d, args| {
            ctx.member_set(&d, "resolve", arg(args, 0).clone())?;
            ctx.member_set(&d, "reject", arg(args, 1).clone())?;
            Ok(Undefined)
        }),
    );
    let executor = bind(ctx, executor, std::slice::from_ref(&record))?;
    let ctor = global(ctx, "Promise")?;
    let promise = ctx.construct_value(ctor, &[executor])?;
    Ok(Deferred {
        promise,
        resolve: ctx.member_get(&record, "resolve")?,
        reject: ctx.member_get(&record, "reject")?,
    })
}
fn instance(ctx: &mut Ctx, name: &str) -> Js {
    let ctor = global(ctx, name)?;
    let p = ctx.member_get(&ctor, "prototype")?;
    Ok(ctx.new_object_with_proto(&p))
}
fn keys(ctx: &mut Ctx, obj: &Value) -> Js<Vec<String>> {
    let object = global(ctx, "Object")?;
    let list = invoke(ctx, &object, "keys", std::slice::from_ref(obj))?;
    Ok(items(ctx, &list)?
        .into_iter()
        .map(|v| v.to_rust_string_lossy(ctx))
        .collect())
}
fn schedule(ctx: &mut Ctx, task: Value, bindings: &[Value]) -> Js<()> {
    let cb = bind(ctx, task, bindings)?;
    call(ctx, "setTimeout", &[cb, Num(0.)])?;
    Ok(())
}
fn resolve(ctx: &mut Ctx, url: &Value, base: &Value) -> Js<Rc<str>> {
    let ctor = global(ctx, "URL")?;
    let parsed = ctx.construct_value(ctor, &[url.clone(), base.clone()])?;
    field(ctx, &parsed, "href")
}
fn dictionary(ctx: &mut Ctx, v: &Value) -> Js {
    Ok(if v.boolean_value(ctx) {
        v.clone()
    } else {
        ctx.new_object_with_proto(&Null)
    })
}

fn prototype(ctx: &mut Ctx, name: &str) -> Js {
    let c = global(ctx, name)?;
    ctx.member_get(&c, "prototype")
}
