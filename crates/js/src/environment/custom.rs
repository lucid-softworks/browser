//! Custom element definitions and reactions. The construction stack and
//! pending callbacks live in traced realm values so upgrades can reenter.
use super::*;
use collections::{reflect, root};
use dom::NodeId;
use std::collections::HashSet;
#[derive(Default)]
struct Definitions {
    by_name: RefCell<HashMap<String, Definition>>,
    // custom.ctors roots every registered constructor for the realm's
    // lifetime. Definitions cannot be removed or replaced.
    by_constructor: RefCell<HashMap<usize, String>>,
}
struct Definition {
    local: String,
    observed: HashSet<String>,
}
fn identity(node: &dom::Node) -> Option<(&str, &str)> {
    let dom::NodeData::Element(e) = &node.data else {
        return None;
    };
    if e.namespace.is_some() {
        return None;
    }
    let name = if e.tag.contains('-') {
        &e.tag
    } else {
        node.is_value.as_deref()?
    };
    Some((name, &e.tag))
}
fn element_name(ctx: &mut Ctx, el: &Value) -> Js<Option<String>> {
    let raw = ctx.member_get(el, "__node")?;
    let Some(id) = wrappers::node_id(ctx, &raw) else {
        return Ok(None);
    };
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    let Some((name, tag)) = identity(doc.get(id)) else {
        return Ok(None);
    };
    Ok(defs(ctx)
        .by_name
        .borrow()
        .get(name)
        .filter(|d| d.local == tag)
        .map(|_| name.to_owned()))
}
fn set_is(ctx: &mut Ctx, el: &Value, name: String) -> Js<()> {
    let raw = ctx.member_get(el, "__node")?;
    if let Some(id) = wrappers::node_id(ctx, &raw) {
        host_state(ctx).doc.borrow_mut().get_mut(id).is_value = Some(name.into());
    }
    Ok(())
}
fn defs(ctx: &Ctx) -> Rc<Definitions> {
    ctx.realm_resource_for_host::<Definitions>(&ctx.global_this())
        .unwrap()
}
fn name_for(ctx: &Ctx, ctor: &Value) -> Value {
    ctx.object_addr(ctor)
        .and_then(|key| {
            defs(ctx)
                .by_constructor
                .borrow()
                .get(&key)
                .map(|s| Value::str(s.as_str()))
        })
        .unwrap_or(Null)
}
fn construct(ctx: &mut Ctx, interface: &str, args: &[Value]) -> Js {
    let ctor = arg(args, 2);
    let Value::Str(name) = name_for(ctx, ctor) else {
        return Err(ctx.make_error("TypeError", "Illegal constructor"));
    };
    let local = defs(ctx).by_name.borrow()[name.as_ref()].local.clone();
    if wrappers::html_interface(&local) != interface {
        return Err(ctx.make_error("TypeError", "Wrong HTML element constructor"));
    }
    let stack = root(ctx, "custom.stack");
    let n = number(ctx, &stack, "length")? as usize;
    if n > 0 {
        let entry = ctx.member_get_index(&stack, n - 1)?;
        let expected = ctx.member_get(&entry, "ctor")?;
        if ctx.values_strict_equal(&expected, ctor) {
            if flag(ctx, &entry, "used")? {
                return Err(ctx.make_error("TypeError", "Custom element already constructed"));
            }
            ctx.member_set(&entry, "used", Bool(true))?;
            return ctx.member_get(&entry, "element");
        }
    }
    let el = creation::create(ctx, &[Value::str(&local)], false)?;
    if name.as_ref() != local {
        set_is(ctx, &el, name.to_string())?;
    }
    let proto = ctx.member_get(ctor, "prototype")?;
    reflect(ctx, "setPrototypeOf", &[el.clone(), proto])?;
    hidden(ctx, &el, "__ceUpgraded", Bool(true))?;
    Ok(el)
}
pub(crate) fn html_constructor(ctx: &mut Ctx, interface: &'static str) -> Js<()> {
    let g = ctx.global_this();
    let f = ctx.new_native_fn(
        interface,
        0,
        Rc::new(|ctx, _, _| Err(ctx.make_error("TypeError", "Illegal constructor"))),
    );
    let proto = Value::Obj(ctx.new_object());
    ctx.set_constructor_prototype(&f, &proto);
    let trap = ctx.new_native_fn(
        "construct",
        3,
        Rc::new(move |ctx, _, args| construct(ctx, interface, args)),
    );
    let handler = ctx.new_object_with_proto(&Null);
    ctx.member_set(&handler, "construct", trap)?;
    let ctor = ctx.construct_value(root(ctx, "collections.proxy"), &[f, handler])?;
    ctx.member_set(&proto, "constructor", ctor.clone())?;
    hidden(ctx, &g, interface, ctor)
}
pub(crate) fn constructor(ctx: &mut Ctx) -> Js<()> {
    html_constructor(ctx, "HTMLElement")?;
    let g = ctx.global_this();
    ctx.set_realm_resource_for_host(&g, Rc::new(Definitions::default()));
    let stack = ctx.make_array(vec![]);
    ctx.set_realm_value_for_host(&g, "custom.stack", stack);
    for name in ["custom.ctors", "custom.pending"] {
        let table = ctx.new_object_with_proto(&Null);
        ctx.set_realm_value_for_host(&g, name, table);
    }
    Ok(())
}
fn react(ctx: &mut Ctx, el: &Value, method: &str, args: &[Value]) {
    if let Ok(f) = ctx.member_get(el, method) {
        if f.is_callable() {
            if let Err(e) = ctx.invoke(f, el.clone(), args) {
                let _ = activation::report(ctx, e);
            }
        }
    }
}
fn attribute(ctx: &mut Ctx, el: &Value, key: &Value, old: Value, new: Value) -> Js<()> {
    let Some(name) = element_name(ctx, el)? else {
        return Ok(());
    };
    let key = ctx.coerce_string(key)?;
    if defs(ctx)
        .by_name
        .borrow()
        .get(&name)
        .is_some_and(|d| d.observed.contains(key.as_ref()))
    {
        react(
            ctx,
            el,
            "attributeChangedCallback",
            &[Value::str(key), old, new, Null],
        );
    }
    Ok(())
}
fn upgrade(ctx: &mut Ctx, el: &Value) -> Js<()> {
    if flag(ctx, el, "__ceUpgraded")? {
        return Ok(());
    }
    let Some(name) = element_name(ctx, el)? else {
        return Ok(());
    };
    let ctor = ctx.member_get(&root(ctx, "custom.ctors"), &name)?;
    if !ctor.is_callable() {
        return Ok(());
    }
    let original = reflect(ctx, "getPrototypeOf", std::slice::from_ref(el))?;
    let proto = ctx.member_get(&ctor, "prototype")?;
    hidden(ctx, el, "__ceUpgraded", Bool(true))?;
    reflect(ctx, "setPrototypeOf", &[el.clone(), proto])?;
    let entry = object(
        ctx,
        &[
            ("element", el.clone()),
            ("ctor", ctor.clone()),
            ("used", Bool(false)),
        ],
    )?;
    let stack = root(ctx, "custom.stack");
    invoke(ctx, &stack, "push", std::slice::from_ref(&entry))?;
    let result = ctx.construct_value(ctor, &[]);
    invoke(ctx, &stack, "pop", &[])?;
    if !result
        .as_ref()
        .is_ok_and(|v| ctx.values_strict_equal(v, el))
    {
        if !flag(ctx, &entry, "used")? {
            reflect(ctx, "setPrototypeOf", &[el.clone(), original])?;
        }
        hidden(ctx, el, "__ceFailed", Bool(true))?;
        let err = result.err().unwrap_or_else(|| {
            ctx.make_error(
                "TypeError",
                "Custom element constructor returned a different object",
            )
        });
        let console = global(ctx, "console")?;
        let _ = invoke(ctx, &console, "error", &[err]);
        return Ok(());
    }
    if defs(ctx)
        .by_name
        .borrow()
        .get(&name)
        .is_some_and(|d| !d.observed.is_empty())
    {
        let names = invoke(ctx, el, "getAttributeNames", &[])?;
        for key in items(ctx, &names)? {
            let value = invoke(ctx, el, "getAttribute", std::slice::from_ref(&key))?;
            attribute(ctx, el, &key, Null, value)?;
        }
    }
    Ok(())
}
fn connect(ctx: &mut Ctx, el: &Value) -> Js<()> {
    upgrade(ctx, el)?;
    if !flag(ctx, el, "__ceUpgraded")?
        || flag(ctx, el, "__ceFailed")?
        || flag(ctx, el, "__ceConnectedFired")?
    {
        return Ok(());
    }
    let options = object(ctx, &[("composed", Bool(true))])?;
    let top = invoke(ctx, el, "getRootNode", &[options])?;
    let doc = global(ctx, "document")?;
    if ctx.values_strict_equal(&top, &doc) {
        hidden(ctx, el, "__ceConnectedFired", Bool(true))?;
        react(ctx, el, "connectedCallback", &[]);
    }
    Ok(())
}
fn candidates(ctx: &mut Ctx, id: NodeId, insert: bool, only: Option<&str>) -> Vec<NodeId> {
    let Some(defs) = ctx.realm_resource_for_host::<Definitions>(&ctx.global_this()) else {
        return vec![];
    };
    let defs = defs.by_name.borrow();
    if defs.is_empty() {
        return vec![];
    }
    let host = host_state(ctx);
    let doc = host.doc.borrow();
    if insert {
        let mut p = id;
        while p != doc.root() {
            let node = doc.get(p);
            if matches!(&node.data,dom::NodeData::Element(e) if e.tag=="template") {
                return vec![];
            }
            let Some(parent) = node.parent else {
                return vec![];
            };
            p = parent;
        }
    }
    let mut pending = vec![id];
    let mut out = vec![];
    while let Some(id) = pending.pop() {
        let node = doc.get(id);
        if let dom::NodeData::Element(e) = &node.data {
            if e.namespace.is_none() {
                if identity(node).is_some_and(|(name, tag)| {
                    only.is_none_or(|target| target == name)
                        && defs.get(name).is_some_and(|d| d.local == tag)
                }) {
                    out.push(id)
                }
                if e.tag == "template" {
                    continue;
                }
            }
        }
        pending.extend(node.children.iter().rev().copied());
    }
    out
}
/// Upgrade customized descendants even if the fragment is still detached.
pub(crate) fn upgrade_builtins(ctx: &mut Ctx, id: NodeId) -> Js<()> {
    let state = host_state(ctx);
    for n in candidates(ctx, id, false, None) {
        if state.doc.borrow().get(n).is_value.is_some() {
            let el = creation::document::wrap(ctx, n)?;
            connect(ctx, &el)?;
        }
    }
    Ok(())
}
pub(crate) fn disconnect(ctx: &mut Ctx, id: NodeId) {
    for n in candidates(ctx, id, false, None) {
        if let Ok(el) = call(ctx, "__cachedNode", &[Num(n.0 as f64)]) {
            if el.as_obj().is_some() && flag(ctx, &el, "__ceConnectedFired").unwrap_or(false) {
                let _ = hidden(ctx, &el, "__ceConnectedFired", Bool(false));
                react(ctx, &el, "disconnectedCallback", &[]);
            }
        }
    }
}
fn walk(ctx: &mut Ctx, value: &Value, insert: bool) -> Js {
    if let Some(id) = wrappers::node_id(ctx, value) {
        for n in candidates(ctx, id, insert, None) {
            let el = creation::document::wrap(ctx, n)?;
            connect(ctx, &el)?;
        }
    }
    Ok(Undefined)
}
fn registry(ctx: &mut Ctx, _: Value, op: &'static str, args: &[Value]) -> Js {
    let input = arg(args, 0);
    if op == "getName" {
        return Ok(name_for(ctx, input));
    }
    if op == "upgrade" {
        let id = ctx.member_get(input, "__node")?;
        return walk(ctx, &id, false);
    }
    let name = ctx.coerce_string(input)?;
    let table = root(ctx, "custom.ctors");
    let pending = root(ctx, "custom.pending");
    let current = ctx.member_get(&table, &name)?;
    if op == "get" {
        return Ok(current);
    }
    let entry = ctx.member_get(&pending, &name)?;
    if op == "whenDefined" {
        if current.is_callable() {
            return promise(ctx, Ok(current));
        }
        if entry.as_obj().is_some() {
            return ctx.member_get(&entry, "promise");
        }
        let p = deferred(ctx)?;
        let wait = object(
            ctx,
            &[("promise", p.promise.clone()), ("resolve", p.resolve)],
        )?;
        ctx.member_set(&pending, &name, wait)?;
        return Ok(p.promise);
    }
    if !matches!(input, Value::Str(_))
        || !name.starts_with(|c: char| c.is_ascii_lowercase())
        || !name.contains('-')
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
    {
        return Err(exception(ctx, "SyntaxError", "Invalid custom element name"));
    }
    let ctor = arg(args, 1);
    if !ctor.is_callable() {
        return Err(ctx.make_error("TypeError", "Expected a custom element constructor"));
    }
    let key = ctx.object_addr(ctor).expect("callable object");
    let registry = defs(ctx);
    if current.is_callable() || registry.by_constructor.borrow().contains_key(&key) {
        return Err(exception(
            ctx,
            "NotSupportedError",
            "Custom element already defined",
        ));
    }
    let options = arg(args, 2);
    let local = if options.as_obj().is_some() {
        match ctx.member_get(options, "extends")? {
            Undefined => name.to_string(),
            v => {
                let tag = ctx.coerce_string(&v)?.to_string();
                if tag.contains('-') || tag.is_empty() {
                    return Err(exception(
                        ctx,
                        "NotSupportedError",
                        "Invalid built-in element",
                    ));
                }
                tag
            }
        }
    } else {
        name.to_string()
    };
    let mut observed = HashSet::new();
    if let Ok(list) = ctx.member_get(ctor, "observedAttributes") {
        if list.boolean_value(ctx) {
            for v in items(ctx, &list)? {
                observed.insert(ctx.coerce_string(&v)?.to_string());
            }
        }
    }
    // Reading extends and observedAttributes can reenter define().
    if registry.by_name.borrow().contains_key(name.as_ref())
        || registry.by_constructor.borrow().contains_key(&key)
    {
        return Err(exception(
            ctx,
            "NotSupportedError",
            "Custom element already defined",
        ));
    }
    ctx.member_set(&table, &name, ctor.clone())?;
    registry
        .by_constructor
        .borrow_mut()
        .insert(key, name.to_string());
    registry
        .by_name
        .borrow_mut()
        .insert(name.to_string(), Definition { local, observed });
    // Upgrade shadow-including descendants too. Public document queries
    // intentionally hide elements inside both open and closed roots.
    let state = host_state(ctx);
    let root = state.doc.borrow().root();
    for id in candidates(ctx, root, true, Some(&name)) {
        let el = creation::document::wrap(ctx, id)?;
        connect(ctx, &el)?;
    }
    if entry.as_obj().is_some() {
        invoke(ctx, &entry, "resolve", std::slice::from_ref(ctor))?;
        reflect(ctx, "deleteProperty", &[pending, input.clone()])?;
    }
    Ok(Undefined)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let api = Value::Obj(ctx.new_object());
    methods(
        ctx,
        &api,
        &[
            ("define", 2),
            ("get", 1),
            ("getName", 1),
            ("whenDefined", 1),
            ("upgrade", 1),
        ],
        registry,
    )?;
    hidden(ctx, &g, "customElements", api)?;
    let doc = global(ctx, "document")?;
    let proto = prototype(ctx, "Document")?;
    for (key, ns) in [("createElement", false), ("createElementNS", true)] {
        let f = ctx.new_native_fn(
            key,
            if ns { 2 } else { 1 },
            Rc::new(move |ctx, obj, args| {
                if let Some(native) = creation::receiver_method(ctx, &obj, key)? {
                    return ctx.invoke(native, obj, args);
                }
                let el = creation::create(ctx, args, ns)?;
                let options = arg(args, if ns { 2 } else { 1 });
                if options.as_obj().is_some() {
                    let is = ctx.member_get(options, "is")?;
                    if !matches!(is, Undefined) {
                        let name = ctx.coerce_string(&is)?;
                        set_is(ctx, &el, name.to_string())?;
                    }
                }
                if !defs(ctx).by_name.borrow().is_empty()
                    && field(ctx, &el, "namespaceURI")?.as_ref() == "http://www.w3.org/1999/xhtml"
                {
                    upgrade(ctx, &el)?;
                }
                Ok(el)
            }),
        );
        ctx.set_realm_value_for_host(&g, key, f.clone());
        reflect(ctx, "deleteProperty", &[doc.clone(), Value::str(key)])?;
        hidden(ctx, &proto, key, f)?;
    }
    for key in ["__ceOnImport", "__ceOnInsert"] {
        let f = ctx.new_native_fn(
            key,
            1,
            Rc::new(move |ctx, _, args| walk(ctx, arg(args, 0), key == "__ceOnInsert")),
        );
        set_host_value(ctx, key, f)?;
    }
    let f = ctx.new_native_fn(
        "__ceNoteAttrChange",
        4,
        Rc::new(|ctx, _, args| {
            if let [el, key, old, new, ..] = args {
                if flag(ctx, el, "__ceUpgraded")? {
                    attribute(ctx, el, key, old.clone(), new.clone())?;
                }
            }
            Ok(Undefined)
        }),
    );
    set_host_value(ctx, "__ceNoteAttrChange", f)
}
