//! Indexed Web IDL collections. Membership is live or snapshotted, while
//! named properties always reflect the current id and name attributes.
use super::*;
use indexmap::IndexMap;
use Value::{Bool, Null, Num, Undefined};
type Js<T = Value> = Result<T, Value>;
pub(super) mod all;
mod deferred;
pub(super) mod files;
pub(super) mod queries;

pub(super) fn root(ctx: &Ctx, k: &str) -> Value {
    ctx.realm_value_for_host(&ctx.global_this(), k)
        .expect("collection intrinsic")
}
pub(super) fn reflect(ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
    let reflect = root(ctx, "collections.reflect");
    let f = ctx.member_get(&reflect, op)?;
    ctx.invoke(f, Undefined, args)
}
fn remember(ctx: &mut Ctx, obj: &Value, bag: &Value) -> Js {
    ctx.invoke(
        root(ctx, "collections.set"),
        root(ctx, "collections.map"),
        &[obj.clone(), bag.clone()],
    )
}
fn record(ctx: &mut Ctx, obj: &Value) -> Js {
    let bag = ctx.invoke(
        root(ctx, "collections.get"),
        root(ctx, "collections.map"),
        std::slice::from_ref(obj),
    )?;
    if matches!(bag, Undefined) {
        return Err(ctx.make_error("TypeError", "Illegal invocation"));
    }
    Ok(bag)
}
fn len(ctx: &mut Ctx, items: &Value) -> Js<usize> {
    Ok(ctx
        .member_get(items, "length")?
        .as_num_opt()
        .unwrap_or_default() as usize)
}
fn items(ctx: &mut Ctx, bag: &Value) -> Js {
    let resolver = ctx.member_get(bag, "resolver")?;
    if matches!(resolver, Undefined) {
        return ctx.member_get(bag, "items");
    }
    if !ctx.member_get(bag, "html")?.boolean_value(ctx) {
        return ctx.invoke(resolver, Undefined, &[]);
    }
    let version = host_state(ctx).dom_version.get() as f64;
    if ctx.member_get(bag, "version")?.as_num_opt() != Some(version) {
        let list = ctx.invoke(resolver, Undefined, &[])?;
        ctx.member_set(bag, "items", list)?;
        ctx.member_set(bag, "version", Num(version))?;
    }
    ctx.member_get(bag, "items")
}
fn item(ctx: &mut Ctx, list: &Value, i: usize) -> Js {
    let v = ctx.member_get(list, &i.to_string())?;
    if let Some(id) = wrappers::node_id(ctx, &v) {
        return deferred::element(ctx, id);
    }
    Ok(v)
}
fn names(ctx: &mut Ctx, list: &Value, all: bool) -> Js<IndexMap<String, usize>> {
    let mut names = IndexMap::new();
    let state = host_state(ctx);
    for i in 0..len(ctx, list)? {
        let value = ctx.member_get(list, &i.to_string())?;
        let number = if matches!(value, Num(_)) {
            value
        } else if value.boolean_value(ctx) {
            ctx.member_get(&value, "__node")?
        } else {
            continue;
        };
        let Some(id) = wrappers::node_id(ctx, &number) else {
            continue;
        };
        let doc = state.doc.borrow();
        let dom::NodeData::Element(e) = &doc.get(id).data else {
            continue;
        };
        for key in ["id", "name"] {
            if key == "name" && !all::supports_name(e, all) {
                continue;
            }
            if let Some(s) = e.attrs.get(key).filter(|s| !s.is_empty()) {
                names.entry(s.clone()).or_insert(i);
            }
        }
    }
    Ok(names)
}
fn index(key: &str) -> Option<usize> {
    let n = key.parse::<u32>().ok()?;
    (n != u32::MAX && n.to_string() == key).then_some(n as usize)
}
fn keys(ctx: &mut Ctx, target: &Value, bag: &Value, html: bool) -> Js {
    let list = items(ctx, bag)?;
    let n = len(ctx, &list)?;
    let mut keys: indexmap::IndexSet<String> = (0..n).map(|i| i.to_string()).collect();
    if html {
        let all = all::root_id(ctx, bag)?.is_some();
        keys.extend(names(ctx, &list, all)?.into_keys())
    }
    let own = reflect(ctx, "ownKeys", std::slice::from_ref(target))?;
    let mut symbols = vec![];
    for i in 0..len(ctx, &own)? {
        match ctx.member_get(&own, &i.to_string())? {
            Value::Str(name) => {
                keys.insert(name.to_string());
            }
            symbol => symbols.push(symbol),
        }
    }
    Ok(ctx.make_array(keys.into_iter().map(Value::str).chain(symbols).collect()))
}
fn trap(ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
    let obj = &args[0];
    let bag = record(ctx, obj)?;
    let html = ctx.member_get(&bag, "html")?.boolean_value(ctx);
    if op == "ownKeys" {
        return keys(ctx, obj, &bag, html);
    }
    let Value::Str(key) = &args[1] else {
        return reflect(ctx, op, args);
    };
    let pos = index(key);
    if op == "defineProperty" || op == "set" && pos.is_some() {
        return if pos.is_some() {
            Ok(Bool(false))
        } else {
            reflect(ctx, op, args)
        };
    }
    if pos.is_none() {
        if !html {
            return reflect(ctx, op, args);
        }
        if op == "get" && reflect(ctx, "has", &args[..2])?.boolean_value(ctx) {
            return reflect(ctx, op, args);
        }
    }
    let list = items(ctx, &bag)?;
    let all = all::root_id(ctx, &bag)?;
    let i = if let Some(i) = pos {
        if i >= len(ctx, &list)? {
            return match op {
                "has" => Ok(Bool(false)),
                _ => Ok(Undefined),
            };
        }
        i
    } else if let Some(i) = names(ctx, &list, all.is_some())?.get(&**key) {
        *i
    } else {
        return reflect(ctx, op, args);
    };
    let value = |ctx: &mut Ctx| match (all, pos) {
        (Some(id), None) => all::named(ctx, id, key),
        _ => item(ctx, &list, i),
    };
    match op {
        "has" => Ok(Bool(true)),
        "set" => Ok(Bool(false)),
        "getOwnPropertyDescriptor" => {
            let desc = ctx.new_object_with_proto(&Null);
            let value = value(ctx)?;
            for (k, v) in [
                ("value", value),
                ("writable", Bool(false)),
                ("enumerable", Bool(pos.is_some())),
                ("configurable", Bool(true)),
            ] {
                ctx.member_set(&desc, k, v)?;
            }
            Ok(desc)
        }
        _ => value(ctx),
    }
}
fn method(ctx: &mut Ctx, obj: Value, class: &str, op: &str, args: &[Value]) -> Js {
    let bag = record(ctx, &obj)?;
    if class == "HTMLAllCollection" && op != "length" {
        let id = all::root_id(ctx, &bag)?
            .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))?;
        return all::lookup(ctx, id, args.first(), op == "namedItem");
    }
    if class == "FileList" {
        files::check(ctx, &bag)?;
        if op == "item" && args.is_empty() {
            return Err(ctx.make_error("TypeError", "FileList.item requires an index"));
        }
    }
    let arg = args.first().unwrap_or(&Undefined);
    if op == "namedItem" {
        let key = ctx.coerce_string(arg)?;
        if key.is_empty() {
            return Ok(Null);
        }
        let list = items(ctx, &bag)?;
        return match names(ctx, &list, false)?.get(&*key) {
            Some(&i) => item(ctx, &list, i),
            None => Ok(Null),
        };
    }
    let list = items(ctx, &bag)?;
    match op {
        "length" => ctx.member_get(&list, "length"),
        "forEach" => {
            let this = args.get(1).unwrap_or(&Undefined);
            for i in 0..len(ctx, &list)? {
                let v = item(ctx, &list, i)?;
                ctx.invoke(arg.clone(), this.clone(), &[v, Num(i as f64), obj.clone()])?;
            }
            Ok(Undefined)
        }
        _ => {
            let i = ctx.coerce_number(arg)?.trunc().rem_euclid(4294967296.) as usize;
            let v = item(ctx, &list, i)?;
            Ok(if matches!(v, Undefined) { Null } else { v })
        }
    }
}
fn make(ctx: &mut Ctx, class: &str, html: bool, args: &[Value]) -> Js {
    let resolver = args.first().cloned().unwrap_or(Undefined);
    let bag = ctx.new_object_with_proto(&Null);
    ctx.member_set(&bag, "html", Bool(html))?;
    if html || args.get(1).is_some_and(|v| v.boolean_value(ctx)) {
        ctx.member_set(&bag, "resolver", resolver)?;
    } else {
        let list = ctx.invoke(resolver, Undefined, &[])?;
        let snapshot = ctx.invoke(root(ctx, "collections.slice"), list, &[])?;
        ctx.member_set(&bag, "items", snapshot)?;
    }
    proxy(ctx, class, bag)
}
fn proxy(ctx: &mut Ctx, class: &str, bag: Value) -> Js {
    let target = ctx.new_object_with_proto(&root(ctx, class));
    wrap_proxy(ctx, target, bag)
}
fn wrap_proxy(ctx: &mut Ctx, target: Value, bag: Value) -> Js {
    let proxy = ctx.construct_value(
        root(ctx, "collections.proxy"),
        &[target.clone(), root(ctx, "collections.handler")],
    )?;
    remember(ctx, &target, &bag)?;
    remember(ctx, &proxy, &bag)?;
    Ok(proxy)
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let weak = ctx.member_get(&g, "WeakMap")?;
    let map = ctx.construct_value(weak.clone(), &[])?;
    let all = ctx.construct_value(weak, &[])?;
    ctx.set_realm_value_for_host(&g, "collections.all", all);
    let reflect = ctx.member_get(&g, "Reflect")?;
    let copy = ctx.new_object_with_proto(&Null);
    let handler = ctx.new_object_with_proto(&Null);
    for (name, n) in [
        ("get", 3),
        ("set", 4),
        ("has", 2),
        ("ownKeys", 1),
        ("getOwnPropertyDescriptor", 2),
        ("defineProperty", 3),
        ("getPrototypeOf", 1),
        ("setPrototypeOf", 2),
        ("deleteProperty", 2),
        ("preventExtensions", 1),
    ] {
        let f = ctx.member_get(&reflect, name)?;
        ctx.member_set(&copy, name, f)?;
        if matches!(
            name,
            "get" | "set" | "has" | "ownKeys" | "getOwnPropertyDescriptor" | "defineProperty"
        ) {
            let f = ctx.new_native_fn(name, n, Rc::new(move |ctx, _, args| trap(ctx, name, args)));
            ctx.member_set(&handler, name, f)?;
        }
    }
    let array = ctx.member_get(&g, "Array")?;
    let a = ctx.member_get(&array, "prototype")?;
    for (key, obj, name) in [
        ("collections.get", &map, "get"),
        ("collections.set", &map, "set"),
        ("collections.proxy", &g, "Proxy"),
        ("collections.slice", &a, "slice"),
    ] {
        let f = ctx.member_get(obj, name)?;
        ctx.set_realm_value_for_host(&g, key, f);
    }
    ctx.set_realm_value_for_host(&g, "collections.reflect", copy);
    ctx.set_realm_value_for_host(&g, "collections.map", map);
    ctx.set_realm_value_for_host(&g, "collections.handler", handler);
    let api = wrappers::Interfaces::new(ctx)?;
    let sym = ctx.member_get(&g, "Symbol")?;
    let iterator = ctx.member_get(&sym, "iterator")?;
    for (class, html, factory) in [
        ("NodeList", false, "__makeNodeList"),
        ("StyleSheetList", false, ""),
        ("FileList", false, ""),
        ("HTMLCollection", true, "__makeHTMLCollection"),
        ("HTMLAllCollection", true, ""),
    ] {
        let ctor = api.define(ctx, class, None, true)?;
        let p = ctx.member_get(&ctor, "prototype")?;
        ctx.set_realm_value_for_host(&g, class, p.clone());
        let f = ctx.new_native_fn(
            factory,
            if html { 1 } else { 2 },
            Rc::new(move |ctx, _, args| make(ctx, class, html, args)),
        );
        if !factory.is_empty() {
            set_host_value(ctx, factory, f)?;
        }
        for (op, n) in [
            ("length", 0),
            ("item", if class == "HTMLAllCollection" { 0 } else { 1 }),
            if html {
                ("namedItem", 1)
            } else {
                ("forEach", 2)
            },
        ] {
            if matches!(class, "StyleSheetList" | "FileList") && op == "forEach" {
                continue;
            }
            let f = ctx.new_native_fn(
                op,
                n,
                Rc::new(move |ctx, obj, args| method(ctx, obj, class, op, args)),
            );
            if op == "length" {
                ctx.define_accessor_value(&p, op, Some(f), None, true);
            } else {
                wrappers::hidden(ctx, &p, op, f)?;
            }
        }
        if class == "NodeList" {
            for n in ["keys", "entries", "values"] {
                let f = ctx.member_get(&a, n)?;
                wrappers::hidden(ctx, &p, n, f)?;
            }
        }
        let values = ctx.member_get(&a, "values")?;
        let desc = ctx.new_object_with_proto(&Null);
        ctx.member_set(&desc, "value", values)?;
        ctx.member_set(&desc, "configurable", Bool(true))?;
        ctx.member_set(&desc, "writable", Bool(true))?;
        ctx.invoke(
            root(ctx, "browser.defineProperty"),
            Undefined,
            &[p, iterator.clone(), desc],
        )?;
    }
    deferred::install(ctx)?;
    queries::install(ctx)
}
