//! DOMTokenList uses an ordered set on each read so setAttribute and className
//! changes are visible even to previously obtained lists and iterators.
use super::*;
use indexmap::IndexSet;

fn lookup(ctx: &mut Ctx, key: &Value) -> Js {
    ctx.invoke(
        root(ctx, "tokens.get"),
        root(ctx, "tokens.map"),
        std::slice::from_ref(key),
    )
}
fn remember(ctx: &mut Ctx, key: Value, value: Value) -> Js {
    ctx.invoke(
        root(ctx, "tokens.set"),
        root(ctx, "tokens.map"),
        &[key, value],
    )
}

// The realm's private WeakMap holds element -> property cache and
// list -> [owner, attribute]. Keeping the owner traced also pins its DOM node.
fn list(ctx: &mut Ctx, owner: Value, attr: &'static str) -> Js {
    receiver(ctx, &owner)?;
    let mut cache = lookup(ctx, &owner)?;
    if matches!(cache, Undefined) {
        cache = ctx.new_object_with_proto(&Null);
        remember(ctx, owner.clone(), cache.clone())?;
    }
    let current = ctx.member_get(&cache, attr)?;
    if !matches!(current, Undefined) {
        return Ok(current);
    }
    let target = ctx.new_object_with_proto(&root(ctx, "tokens.prototype"));
    let proxy = ctx.construct_value(
        root(ctx, "tokens.proxy"),
        &[target.clone(), root(ctx, "tokens.handler")],
    )?;
    let record = ctx.make_array(vec![owner, Value::str(attr)]);
    remember(ctx, target, record.clone())?;
    remember(ctx, proxy.clone(), record)?;
    ctx.member_set(&cache, attr, proxy.clone())?;
    Ok(proxy)
}

struct List {
    id: dom::NodeId,
    attr: String,
}
impl List {
    fn from(ctx: &mut Ctx, obj: &Value) -> Js<Self> {
        let record = lookup(ctx, obj)?;
        if record.as_obj().is_none() {
            return Err(ctx.make_error("TypeError", "Illegal invocation"));
        }
        let owner = ctx.member_get(&record, "0")?;
        let id = receiver(ctx, &owner)?;
        let attr = ctx.member_get(&record, "1")?.to_rust_string_lossy(ctx);
        Ok(Self { id, attr })
    }
    fn raw(&self, ctx: &mut Ctx) -> Option<String> {
        match &host_state(ctx).doc.borrow().get(self.id).data {
            dom::NodeData::Element(e) => e.attrs.get(&self.attr).cloned(),
            _ => None,
        }
    }
    fn write(&self, ctx: &mut Ctx, value: String) {
        style_query::set_dom_attribute(&host_state(ctx), self.id, self.attr.clone(), value);
    }
}

fn tokens(s: &str) -> IndexSet<&str> {
    s.split_ascii_whitespace().collect()
}

fn trap(ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
    if let [target, Value::Str(key), ..] = args {
        if let Ok(i) = key.parse::<u32>() {
            if key.as_ref() == i.to_string() {
                let raw = List::from(ctx, target)?.raw(ctx).unwrap_or_default();
                let set = tokens(&raw);
                let item = set.get_index(i as usize);
                return Ok(if op == "has" {
                    Bool(item.is_some())
                } else {
                    item.map_or(Undefined, |v| js_str(ctx, v))
                });
            }
        }
    }
    ctx.invoke(
        root(
            ctx,
            if op == "has" {
                "tokens.reflectHas"
            } else {
                "tokens.reflectGet"
            },
        ),
        Undefined,
        args,
    )
}

fn invalid(ctx: &mut Ctx, name: &str) -> Js {
    let ctor = ctx.member_get(&ctx.global_this(), "DOMException")?;
    Err(ctx.construct_value(ctor, &[Value::str("Invalid token"), Value::str(name)])?)
}

fn method(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let binding = List::from(ctx, &obj)?;
    let arg = |i: usize| args.get(i).unwrap_or(&Undefined);
    let string = |ctx: &mut Ctx, v: &Value| {
        ctx.coerce_string(v)
            .map(|s| primitives::decode_lumen_string(&s))
    };
    match op {
        "set value" => {
            let value = if matches!(arg(0), Null | Undefined) {
                String::new()
            } else {
                string(ctx, arg(0))?
            };
            binding.write(ctx, value);
            return Ok(Undefined);
        }
        "get value" | "toString" => {
            let raw = binding.raw(ctx).unwrap_or_default();
            return Ok(js_str(ctx, &raw));
        }
        "supports" => {
            if binding.attr == "sandbox" {
                // A sandbox has a supported-token set even when the frame
                // currently has no flags. Only advertise the flags we honor.
                let token = string(ctx, arg(0))?;
                return Ok(Bool(
                    token.eq_ignore_ascii_case("allow-scripts")
                        || token.eq_ignore_ascii_case("allow-same-origin"),
                ));
            }
            if binding.attr != "rel" {
                return Err(ctx.make_error("TypeError", "No supported tokens"));
            }
            let token = string(ctx, arg(0))?;
            let state = host_state(ctx);
            let doc = state.doc.borrow();
            return Ok(Bool(
                matches!(&doc.get(binding.id).data,dom::NodeData::Element(el) if el.tag=="link" && (token.eq_ignore_ascii_case("stylesheet") || token.eq_ignore_ascii_case("modulepreload"))),
            ));
        }
        "item" => {
            let i = ctx.coerce_number(arg(0))?.trunc().rem_euclid(4294967296.) as u32;
            let raw = binding.raw(ctx).unwrap_or_default();
            return Ok(tokens(&raw)
                .get_index(i as usize)
                .map_or(Null, |v| js_str(ctx, v)));
        }
        "get length" => {
            return Ok(Num(
                tokens(&binding.raw(ctx).unwrap_or_default()).len() as f64
            ))
        }
        "contains" => {
            let token = string(ctx, arg(0))?;
            return Ok(Bool(
                tokens(&binding.raw(ctx).unwrap_or_default()).contains(token.as_str()),
            ));
        }
        _ => {}
    }
    // Finish coercing every argument before reading the live set. A toString
    // callback can change this same attribute.
    let n = match op {
        "toggle" => 1,
        "replace" => 2,
        _ => args.len(),
    };
    let values = (0..n)
        .map(|i| string(ctx, arg(i)))
        .collect::<Js<Vec<_>>>()?;
    if op == "replace" && values.iter().any(String::is_empty) {
        return invalid(ctx, "SyntaxError");
    }
    for value in &values {
        if value.is_empty() {
            return invalid(ctx, "SyntaxError");
        }
        if value.bytes().any(|b| b.is_ascii_whitespace()) {
            return invalid(ctx, "InvalidCharacterError");
        }
    }
    let raw = binding.raw(ctx);
    let mut set = tokens(raw.as_deref().unwrap_or_default());
    let result = match op {
        "add" => {
            set.extend(values.iter().map(String::as_str));
            Undefined
        }
        "remove" => {
            for value in &values {
                set.shift_remove(value.as_str());
            }
            Undefined
        }
        "toggle" => {
            let token = values[0].as_str();
            let present = set.contains(token);
            let add = match arg(1) {
                Undefined => !present,
                v => v.boolean_value(ctx),
            };
            if add == present {
                return Ok(Bool(add));
            }
            if add {
                set.insert(token);
            } else {
                set.shift_remove(token);
            }
            Bool(add)
        }
        "replace" => {
            let old = values[0].as_str();
            if !set.contains(old) {
                return Ok(Bool(false));
            }
            set = set
                .into_iter()
                .map(|v| if v == old { values[1].as_str() } else { v })
                .collect();
            Bool(true)
        }
        _ => unreachable!(),
    };
    if raw.is_some() || !set.is_empty() {
        binding.write(ctx, set.into_iter().collect::<Vec<_>>().join(" "));
    }
    Ok(result)
}

pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let proto = |ctx: &mut Ctx, name: &str| {
        let ctor = ctx.member_get(&g, name)?;
        ctx.member_get(&ctor, "prototype")
    };
    let p = proto(ctx, "DOMTokenList")?;
    ctx.set_realm_value_for_host(&g, "tokens.prototype", p.clone());
    let weak = ctx.member_get(&g, "WeakMap")?;
    let map = ctx.construct_value(weak, &[])?;
    let reflect = ctx.member_get(&g, "Reflect")?;
    let proxy = ctx.member_get(&g, "Proxy")?;
    ctx.set_realm_value_for_host(&g, "tokens.proxy", proxy);
    for (key, base, name) in [
        ("tokens.get", &map, "get"),
        ("tokens.set", &map, "set"),
        ("tokens.reflectGet", &reflect, "get"),
        ("tokens.reflectHas", &reflect, "has"),
    ] {
        let f = ctx.member_get(base, name)?;
        ctx.set_realm_value_for_host(&g, key, f);
    }
    ctx.set_realm_value_for_host(&g, "tokens.map", map);
    let handler = ctx.new_object_with_proto(&Null);
    for (op, n) in [("get", 3), ("has", 2)] {
        let f = ctx.new_native_fn(op, n, Rc::new(move |ctx, _, args| trap(ctx, op, args)));
        ctx.member_set(&handler, op, f)?;
    }
    ctx.set_realm_value_for_host(&g, "tokens.handler", handler);
    let native = |ctx: &Ctx, name: &'static str, n| {
        ctx.new_native_fn(
            name,
            n,
            Rc::new(move |ctx, this, args| method(ctx, this, name, args)),
        )
    };
    for (name, n) in [
        ("item", 1),
        ("contains", 1),
        ("toggle", 1),
        ("supports", 1),
        ("replace", 2),
        ("add", 0),
        ("remove", 0),
        ("toString", 0),
    ] {
        let f = native(ctx, name, n);
        wrappers::hidden(ctx, &p, name, f)?;
    }
    ctx.define_accessor_value(&p, "length", Some(native(ctx, "get length", 0)), None, true);
    ctx.define_accessor_value(
        &p,
        "value",
        Some(native(ctx, "get value", 0)),
        Some(native(ctx, "set value", 1)),
        true,
    );
    // The generic array iterator reads length and indexed properties on each step.
    let array = proto(ctx, "Array")?;
    for name in ["keys", "values", "entries", "forEach"] {
        let f = ctx.member_get(&array, name)?;
        wrappers::hidden(ctx, &p, name, f)?;
    }
    let sym = ctx.member_get(&g, "Symbol")?;
    let iterator = ctx.member_get(&sym, "iterator")?;
    let values = ctx.member_get(&p, "values")?;
    let desc = ctx.new_object_with_proto(&Null);
    ctx.member_set(&desc, "value", values)?;
    ctx.member_set(&desc, "writable", Bool(true))?;
    ctx.member_set(&desc, "configurable", Bool(true))?;
    ctx.invoke(
        root(ctx, "browser.defineProperty"),
        Undefined,
        &[p, iterator, desc],
    )?;
    for (class, name, attr) in [
        ("Element", "classList", "class"),
        ("HTMLAnchorElement", "relList", "rel"),
        ("HTMLAreaElement", "relList", "rel"),
        ("HTMLLinkElement", "relList", "rel"),
        ("SVGAElement", "relList", "rel"),
        ("HTMLOutputElement", "htmlFor", "for"),
        ("HTMLIFrameElement", "sandbox", "sandbox"),
        ("HTMLLinkElement", "sizes", "sizes"),
    ] {
        let target = proto(ctx, class)?;
        let getter = ctx.new_native_fn(
            &format!("get {name}"),
            0,
            Rc::new(move |ctx, obj, _| list(ctx, obj, attr)),
        );
        let setter = ctx.new_native_fn(
            &format!("set {name}"),
            1,
            Rc::new(move |ctx, obj, args| {
                let tokens = list(ctx, obj, attr)?;
                method(ctx, tokens, "set value", args)
            }),
        );
        ctx.define_accessor_value(&target, name, Some(getter), Some(setter), true);
    }
    Ok(())
}
