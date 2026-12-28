//! Live read-only CSS declarations. One proxy handler per realm, with the
//! owning element and the lazily populated name array traced by a WeakMap.
use super::*;
use svg_interfaces::members::presentation;
use Value::{Bool, Null, Num, Undefined};
type Js<T = Value> = Result<T, Value>;
fn root(ctx: &Ctx, key: &str) -> Value {
    ctx.realm_value_for_host(&ctx.global_this(), key)
        .expect("computed style intrinsic")
}
fn record(ctx: &mut Ctx, obj: &Value) -> Js {
    let value = ctx.invoke(
        root(ctx, "computed.lookup"),
        root(ctx, "computed.map"),
        std::slice::from_ref(obj),
    )?;
    if matches!(value, Undefined) {
        return Err(ctx.make_error("TypeError", "Illegal invocation"));
    }
    Ok(value)
}
fn names(ctx: &mut Ctx, bag: &Value) -> Js {
    let mut names = ctx.member_get(bag, "names")?;
    if matches!(names, Undefined) {
        let id = ctx.member_get(bag, "id")?;
        let pseudo = ctx.member_get(bag, "pseudo")?;
        names = if matches!(id, Num(_)) {
            ctx.invoke(root(ctx, "computed.names"), Undefined, &[id, pseudo])?
        } else {
            ctx.make_array(vec![])
        };
        ctx.member_set(bag, "names", names.clone())?;
    }
    Ok(names)
}
pub(super) fn query(ctx: &mut Ctx, el: &Value, key: &str) -> Js {
    let id = ctx.member_get(el, "__node")?;
    ctx.invoke(
        root(ctx, "computed.prop"),
        Undefined,
        &[id, Value::str(key), Value::str("")],
    )
}
fn get(ctx: &mut Ctx, bag: &Value, key: &str) -> Js {
    let id = ctx.member_get(bag, "id")?;
    if !matches!(id, Num(_)) {
        return Ok(Value::str(""));
    }
    let svg = ctx.member_get(bag, "svg")?;
    if !matches!(svg, Undefined) {
        if let Some(v) = presentation::computed(ctx, &svg, key)? {
            return Ok(Value::str(v));
        }
    }
    let foreign = ctx.member_get(bag, "foreign")?;
    if !matches!(foreign, Undefined) {
        if let Some(v) = presentation::foreign(ctx, &foreign, key)? {
            return Ok(Value::str(v));
        }
    }
    let pseudo = ctx.member_get(bag, "pseudo")?;
    ctx.invoke(
        root(ctx, "computed.prop"),
        Undefined,
        &[id, Value::str(key), pseudo],
    )
}
fn readonly(ctx: &mut Ctx) -> Js {
    let ctor = ctx.member_get(&ctx.global_this(), "DOMException")?;
    Err(ctx.construct_value(
        ctor,
        &[
            Value::str("Cannot modify the computed (resolved) style."),
            Value::str("NoModificationAllowedError"),
        ],
    )?)
}
pub(crate) fn kebab(key: &str) -> String {
    if key == "cssFloat" {
        return "float".into();
    }
    if key.starts_with("--") {
        return key.to_owned();
    }
    if key.contains('-') {
        return key.to_ascii_lowercase();
    }
    let mut name = String::new();
    for c in key.chars() {
        if c.is_ascii_uppercase() {
            name.push('-')
        }
        name.push(c.to_ascii_lowercase());
    }
    name
}
fn trap(ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
    let [target, prop, ..] = args else {
        return Ok(Undefined);
    };
    let Value::Str(key) = prop else {
        return ctx.invoke(
            root(ctx, op),
            Undefined,
            &args[..args.len().min(if op == "reflect.set" { 3 } else { 2 })],
        );
    };
    if op == "reflect.set" {
        return readonly(ctx);
    }
    let has = ctx.invoke(root(ctx, "reflect.has"), Undefined, &args[..2])?;
    if has.boolean_value(ctx) {
        return if op == "reflect.has" {
            Ok(has)
        } else {
            ctx.member_get(target, key)
        };
    }
    let bag = record(ctx, target)?;
    if !key.is_empty() && key.bytes().all(|c| c.is_ascii_digit()) {
        let list = names(ctx, &bag)?;
        let v = ctx.member_get(&list, key)?;
        return Ok(if op == "reflect.has" {
            Bool(!matches!(v, Undefined))
        } else {
            v
        });
    }
    let v = get(ctx, &bag, &kebab(key))?;
    Ok(if op == "reflect.has" {
        Bool(v.boolean_value(ctx))
    } else {
        v
    })
}
fn method(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let bag = record(ctx, &obj)?;
    let arg = args.first().unwrap_or(&Undefined);
    match op {
        "item" => {
            let list = names(ctx, &bag)?;
            let i = ctx.coerce_number(arg)?.trunc().rem_euclid(4294967296.) as u32;
            let v = ctx.member_get(&list, &i.to_string())?;
            Ok(if matches!(v, Undefined) {
                Value::str("")
            } else {
                v
            })
        }
        "length" => {
            let list = names(ctx, &bag)?;
            ctx.member_get(&list, "length")
        }
        "getPropertyValue" => {
            let key = ctx.coerce_string(arg)?;
            if key.starts_with("--") {
                return get(ctx, &bag, &key);
            }
            let key = key.to_ascii_lowercase();
            get(ctx, &bag, &key)
        }
        "getPropertyPriority" | "cssText" => Ok(Value::str("")),
        _ => readonly(ctx),
    }
}
fn declaration(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let el = args.first().unwrap_or(&Undefined);
    let id = if el.boolean_value(ctx) {
        ctx.member_get(el, "__node")?
    } else {
        Undefined
    };
    let pseudo = match args.get(1) {
        None | Some(Null | Undefined) => Value::str(""),
        Some(v) => Value::str(ctx.coerce_string(v)?),
    };
    let bag = ctx.new_object_with_proto(&Null);
    if matches!(id, Num(_))
        && matches!(ctx.member_get(el,"namespaceURI")?,Value::Str(ns) if &*ns=="http://www.w3.org/2000/svg")
    {
        ctx.member_set(&bag, "svg", el.clone())?;
    } else if let Some(node) = wrappers::node_id(ctx, &id) {
        let state = host_state(ctx);
        let doc = state.doc.borrow();
        if doc.get(node).parent.is_some_and(|p| matches!(&doc.get(p).data,dom::NodeData::Element(e)
            if e.namespace.as_deref()==Some("http://www.w3.org/2000/svg") && !e.tag.eq_ignore_ascii_case("foreignObject"))) {
            ctx.member_set(&bag,"foreign",el.clone())?;
        }
    }
    ctx.member_set(&bag, "id", id)?;
    ctx.member_set(&bag, "pseudo", pseudo)?;
    let target = ctx.new_object_with_proto(&root(ctx, "computed.prototype"));
    let proxy = ctx.construct_value(
        root(ctx, "computed.proxy"),
        &[target.clone(), root(ctx, "computed.handler")],
    )?;
    for key in [target, proxy.clone()] {
        ctx.invoke(
            root(ctx, "computed.store"),
            root(ctx, "computed.map"),
            &[key, bag.clone()],
        )?;
    }
    Ok(proxy)
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let weak = ctx.member_get(&g, "WeakMap")?;
    let map = ctx.construct_value(weak, &[])?;
    let reflect = ctx.member_get(&g, "Reflect")?;
    for (key, obj, prop) in [
        ("computed.lookup", &map, "get"),
        ("computed.store", &map, "set"),
        ("computed.proxy", &g, "Proxy"),
        ("computed.names", &g, "__computedStyleNames"),
        ("computed.prop", &g, "__computedStyleProp"),
    ] {
        let value = if prop.starts_with("__") {
            host_get(ctx, prop)
        } else {
            ctx.member_get(obj, prop)?
        };
        ctx.set_realm_value_for_host(&g, key, value);
    }
    ctx.set_realm_value_for_host(&g, "computed.map", map);
    let handler = ctx.new_object_with_proto(&Null);
    for (op, key, n) in [
        ("reflect.get", "get", 3),
        ("reflect.has", "has", 2),
        ("reflect.set", "set", 4),
    ] {
        let reflect_fn = ctx.member_get(&reflect, key)?;
        ctx.set_realm_value_for_host(&g, op, reflect_fn);
        let f = ctx.new_native_fn(key, n, Rc::new(move |ctx, _, args| trap(ctx, op, args)));
        ctx.member_set(&handler, key, f)?;
    }
    ctx.set_realm_value_for_host(&g, "computed.handler", handler);
    let p = Value::Obj(ctx.new_object());
    ctx.member_set(&p, "parentRule", Null)?;
    for (op, n) in [
        ("item", 1),
        ("getPropertyValue", 1),
        ("getPropertyPriority", 0),
        ("setProperty", 0),
        ("removeProperty", 0),
        ("length", 0),
        ("cssText", 0),
    ] {
        let f = ctx.new_native_fn(
            op,
            n,
            Rc::new(move |ctx, obj, args| method(ctx, obj, op, args)),
        );
        if matches!(op, "length" | "cssText") {
            ctx.define_accessor_value(&p, op, Some(f), None, true);
        } else {
            wrappers::hidden(ctx, &p, op, f)?;
        }
    }
    let symbol = ctx.member_get(&g, "Symbol")?;
    let iterator = ctx.member_get(&symbol, "iterator")?;
    let array = ctx.member_get(&g, "Array")?;
    let proto = ctx.member_get(&array, "prototype")?;
    let values = ctx.member_get(&proto, "values")?;
    let desc = ctx.new_object_with_proto(&Null);
    ctx.member_set(&desc, "value", values)?;
    ctx.invoke(
        root(ctx, "browser.defineProperty"),
        Undefined,
        &[p.clone(), iterator, desc],
    )?;
    ctx.set_realm_value_for_host(&g, "computed.prototype", p);
    let f = ctx.new_native_fn("getComputedStyle", 2, Rc::new(declaration));
    ctx.member_set(&g, "getComputedStyle", f)?;
    Ok(())
}
