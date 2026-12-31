//! Shared event handler accessors and bound methods for non-node targets.
use super::*;
pub(crate) const HANDLERS: &[&str] = &[
    "onabort",
    "onanimationend",
    "onanimationiteration",
    "onanimationstart",
    "onauxclick",
    "onbeforeinput",
    "onbeforematch",
    "onbeforetoggle",
    "onblur",
    "oncancel",
    "oncanplay",
    "oncanplaythrough",
    "onchange",
    "onclick",
    "onclose",
    "oncommand",
    "oncontextlost",
    "oncontextmenu",
    "oncontextrestored",
    "oncopy",
    "oncuechange",
    "oncut",
    "ondblclick",
    "ondrag",
    "ondragend",
    "ondragenter",
    "ondragleave",
    "ondragover",
    "ondragstart",
    "ondrop",
    "ondurationchange",
    "onemptied",
    "onended",
    "onerror",
    "onfocus",
    "onfocusin",
    "onfocusout",
    "onformdata",
    "oninput",
    "oninvalid",
    "onkeydown",
    "onkeypress",
    "onkeyup",
    "onload",
    "onloadeddata",
    "onloadedmetadata",
    "onloadstart",
    "onmousedown",
    "onmouseenter",
    "onmouseleave",
    "onmousemove",
    "onmouseout",
    "onmouseover",
    "onmouseup",
    "onpaste",
    "onpause",
    "onplay",
    "onplaying",
    "onpointerdown",
    "onpointermove",
    "onpointerout",
    "onpointerover",
    "onpointerup",
    "onprogress",
    "onratechange",
    "onreset",
    "onresize",
    "onscroll",
    "onscrollend",
    "onsecuritypolicyviolation",
    "onseeked",
    "onseeking",
    "onselect",
    "onslotchange",
    "onstalled",
    "onsubmit",
    "onsuspend",
    "ontimeupdate",
    "ontoggle",
    "ontransitionend",
    "onvolumechange",
    "onwaiting",
    "onwebkitanimationend",
    "onwebkitanimationiteration",
    "onwebkitanimationstart",
    "onwebkittransitionend",
    "onwheel",
];
pub(crate) const WINDOW: &[&str] = &[
    "onafterprint",
    "onbeforeprint",
    "onbeforeunload",
    "onhashchange",
    "onlanguagechange",
    "onmessage",
    "onmessageerror",
    "onoffline",
    "ononline",
    "onpagehide",
    "onpagereveal",
    "onpageshow",
    "onpageswap",
    "onpopstate",
    "onrejectionhandled",
    "onstorage",
    "onunhandledrejection",
    "onunload",
    "onblur",
    "onerror",
    "onfocus",
    "onload",
    "onresize",
    "onscroll",
];

/// These attributes are aliases of the owning Window's handlers, even on
/// another body element in the same document. Resolve the view on each access
/// so adoption does not keep sending handlers to the previous document.
pub(crate) fn install_body(ctx: &mut Ctx) -> Js<()> {
    for kind in ["HTMLBodyElement", "HTMLFrameSetElement"] {
        let ctor = ctx.member_get(&ctx.global_this(), kind)?;
        let proto = ctx.member_get(&ctor, "prototype")?;
        for &key in WINDOW {
            let get = ctx.new_native_fn(
                &format!("get {key}"),
                0,
                Rc::new(move |ctx, el, _| {
                    let doc = ctx.member_get(&el, "ownerDocument")?;
                    let view = ctx.member_get(&doc, "defaultView")?;
                    if view.as_obj().is_none() {
                        return Ok(Null);
                    }
                    ctx.member_get(&view, key)
                }),
            );
            let set = ctx.new_native_fn(
                &format!("set {key}"),
                1,
                Rc::new(move |ctx, el, args| {
                    let doc = ctx.member_get(&el, "ownerDocument")?;
                    let view = ctx.member_get(&doc, "defaultView")?;
                    if view.as_obj().is_some() {
                        let f = arg(args, 0);
                        ctx.member_set(&view, key, if f.is_callable() { f.clone() } else { Null })?;
                    }
                    Ok(Undefined)
                }),
            );
            ctx.define_accessor_value(&proto, key, Some(get), Some(set), true);
        }
    }
    Ok(())
}

pub(super) fn reflected(ctx: &mut Ctx, target: &Value, name: &str) -> Js<bool> {
    if !WINDOW.contains(&name) {
        return Ok(false);
    }
    let raw = ctx.member_get(target, "__node")?;
    let Some(id) = wrappers::node_id(ctx, &raw) else {
        return Ok(false);
    };
    Ok(
        matches!(&host_state(ctx).doc.borrow().get(id).data,dom::NodeData::Element(e) if matches!(e.tag.as_str(),"body"|"frameset")),
    )
}

/// Attribute mutations replace the corresponding handler slot. Only compile
/// source supplied by the page, through the target's native IDL setter.
pub(crate) fn attribute(ctx: &mut Ctx, el: &Value, name: &str, code: Option<&str>) -> Js<()> {
    if !HANDLERS.contains(&name) && !reflected(ctx, el, name)? {
        return Ok(());
    }
    let handler = if let Some(source) = code {
        let ctor = ctx.member_get(&ctx.global_this(), "Function")?;
        ctx.construct_value(ctor, &[Value::str("event"), Value::str(source)])
            .unwrap_or(Null)
    } else {
        Null
    };
    ctx.member_set(el, name, handler)?;
    Ok(())
}

const METHODS: &[&str] = &["addEventListener", "removeEventListener", "dispatchEvent"];

fn properties(ctx: &mut Ctx, target: &Value) -> Js<()> {
    let descriptors = root(ctx, "events.handlers");
    for &key in HANDLERS {
        if ctx.has_own_value(target, &Value::str(key))? {
            continue;
        }
        let pair = ctx.member_get(&descriptors, key)?;
        let get = ctx.member_get_index(&pair, 0)?;
        let set = ctx.member_get_index(&pair, 1)?;
        ctx.define_accessor_value(target, key, Some(get), Some(set), true);
    }
    Ok(())
}

// GlobalEventHandlers is mixed into these interfaces, never Node or
// Element. Wait for the SVG and MathML prototypes to be available.
pub(crate) fn install_global_properties(ctx: &mut Ctx) -> Js<()> {
    let global = ctx.global_this();
    properties(ctx, &global)?;
    for name in ["Document", "HTMLElement", "SVGElement", "MathMLElement"] {
        let ctor = ctx.member_get(&global, name)?;
        let proto = ctx.member_get(&ctor, "prototype")?;
        properties(ctx, &proto)?;
    }
    Ok(())
}

pub(crate) fn install_event_target(ctx: &mut Ctx) -> Js<()> {
    let ctor = ctx.member_get(&ctx.global_this(), "EventTarget")?;
    let proto = ctx.member_get(&ctor, "prototype")?;
    // EventTarget becomes available after the initial Window setup.
    let signal = root(ctx, "events.AbortSignal");
    let signal_proto = ctx.member_get(&signal, "prototype")?;
    let set = root(ctx, "browser.setPrototype");
    ctx.invoke(set.clone(), Undefined, &[signal, ctor])?;
    ctx.invoke(set, Undefined, &[signal_proto, proto.clone()])?;
    for &op in METHODS {
        let f = ctx.member_get(&root(ctx, "events.methods"), op)?;
        wrappers::hidden(ctx, &proto, op, f)?;
    }
    Ok(())
}

/// Internal slot access: the page global (window) keeps its slots in host storage so page
/// scripts cannot read or overwrite them; other objects use hidden properties.
pub(crate) fn slot_get(ctx: &mut Ctx, obj: &Value, key: &str) -> Js<Value> {
    if key == "__listeners" && ctx.host_handle_id(obj, NODE_HANDLE).is_some() {
        return Ok(registered_owner(ctx, obj).unwrap_or(Undefined));
    }
    if key.starts_with("__") && ctx.values_strict_equal(obj, &ctx.global_this()) {
        return Ok(host_get(ctx, key));
    }
    ctx.member_get(obj, key)
}

pub(crate) fn slot_set(ctx: &mut Ctx, obj: &Value, key: &str, value: Value) -> Js<()> {
    if key.starts_with("__") && ctx.values_strict_equal(obj, &ctx.global_this()) {
        return set_host_value(ctx, key, value);
    }
    wrappers::hidden(ctx, obj, key, value)
}

/// Allocate private listener storage without shadowing inherited EventTarget methods.
pub(crate) fn init_listeners(ctx: &mut Ctx, obj: &Value) -> Js<()> {
    let owner = ctx.new_object_with_proto(&Null);
    slot_set(ctx, obj, "__listeners", owner.clone())?;
    register_target(ctx, obj, owner)
}

// Share receiver identity between same-origin realms, like the Event registry.
// The wrapper itself traces the owner. Neither is kept alive by this table.
#[derive(Default)]
pub(super) struct Targets(HashMap<usize, (WeakObject, WeakObject)>);

pub(crate) fn register_target(ctx: &mut Ctx, obj: &Value, owner: Value) -> Js<()> {
    let (Some(key), Some(target), Some(registry)) = (
        ctx.object_addr(obj),
        WeakObject::new(obj),
        WeakObject::new(&owner),
    ) else {
        return Err(ctx.make_error("TypeError", "Invalid event target"));
    };
    let targets = &mut ctx
        .op_state()
        .get_mut::<Targets>()
        .expect("event targets")
        .0;
    if targets.len() >= targets.capacity() {
        targets.retain(|_, (target, _)| target.upgrade().is_some());
    }
    targets.insert(key, (target, registry));
    Ok(())
}

fn registered_owner(ctx: &mut Ctx, obj: &Value) -> Option<Value> {
    ctx.object_addr(obj)
        .and_then(|key| ctx.op_state().get::<Targets>()?.0.get(&key))
        .filter(|(target, _)| target.upgrade().is_some())
        .and_then(|(_, registry)| registry.upgrade())
}

pub(super) fn listener_owner(ctx: &mut Ctx, obj: &Value) -> Js {
    if ctx.host_handle_id(obj, NODE_HANDLE).is_some() {
        if let Some(owner) = registered_owner(ctx, obj) {
            return Ok(owner);
        }
        // The existing weak-keyed state traces callbacks even on frozen
        // nodes. The shared registry also handles borrowed realm methods.
        let owner = reflection::wrapper_state(ctx, obj)?;
        register_target(ctx, obj, owner.clone())?;
        return Ok(owner);
    }
    // Deferred collection entries materialize when their slot is read.
    let owner = slot_get(ctx, obj, "__listeners")?;
    registered_owner(ctx, obj)
        .filter(|registered| ctx.values_strict_equal(&owner, registered))
        .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))
}

pub(crate) fn target(ctx: &mut Ctx, obj: &Value) -> Js<()> {
    if obj.as_obj().is_none()
        || ctx.host_handle_id(obj, NODE_HANDLE).is_some()
        || !matches!(slot_get(ctx, obj, "__listeners")?, Undefined)
    {
        return Ok(());
    }
    init_listeners(ctx, obj)?;
    if ctx.member_get(obj, "__node")?.as_num_opt().is_some()
        && ctx.member_get(obj, "dispatchEvent")?.is_callable()
    {
        return Ok(());
    }
    for &op in METHODS {
        let f = ctx.member_get(&root(ctx, "events.methods"), op)?;
        let bound = ctx.invoke(root(ctx, "events.bind"), f, std::slice::from_ref(obj))?;
        wrappers::hidden(ctx, obj, op, bound)?;
    }
    Ok(())
}

fn handler_state(ctx: &mut Ctx, obj: &Value) -> Js {
    listener_owner(ctx, obj)?;
    reflection::wrapper_state(ctx, obj)
}

pub(super) fn install(ctx: &mut Ctx, methods: Value) -> Js<()> {
    let g = ctx.global_this();
    ctx.set_realm_value_for_host(&g, "events.methods", methods);
    let descriptors = ctx.new_object_with_proto(&Null);
    for &key in HANDLERS {
        let get = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, obj, _| {
                let handlers = handler_state(ctx, &obj)?;
                let value = field(ctx, &handlers, key)?;
                Ok(if value.is_callable() { value } else { Null })
            }),
        );
        let set = ctx.new_native_fn(
            &format!("set {key}"),
            1,
            Rc::new(move |ctx, obj, args| {
                let handlers = handler_state(ctx, &obj)?;
                let value = arg(args, 0);
                ctx.member_set(
                    &handlers,
                    key,
                    if value.is_callable() {
                        value.clone()
                    } else {
                        Null
                    },
                )?;
                Ok(Undefined)
            }),
        );
        let pair = ctx.make_array(vec![get, set]);
        ctx.member_set(&descriptors, key, pair)?;
    }
    ctx.set_realm_value_for_host(&g, "events.handlers", descriptors);
    let reflected = ctx.new_object_with_proto(&Null);
    for &key in WINDOW {
        ctx.member_set(&reflected, key, Bool(true))?;
        if !HANDLERS.contains(&key) && matches!(ctx.member_get(&g, key)?, Undefined) {
            wrappers::hidden(ctx, &g, key, Null)?;
        }
    }
    set_host_value(ctx, "__windowReflectedBodyHandlers", reflected)?;
    let target_ctor = environment::constructor(ctx, "EventTarget", 0, |ctx, obj, _| {
        target(ctx, obj)?;
        Ok(Undefined)
    })?;
    wrappers::hidden(ctx, &g, "EventTarget", target_ctor)?;
    Ok(())
}
