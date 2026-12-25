//! Shared event handler accessors and bound methods for non-node targets.
use super::*;
const HANDLERS: &[&str] = &[
    "oninput",
    "onchange",
    "onbeforeinput",
    "onkeydown",
    "onkeypress",
    "onkeyup",
    "onclick",
    "ondblclick",
    "onmousedown",
    "onmouseup",
    "onmousemove",
    "onmouseover",
    "onmouseout",
    "onmouseenter",
    "onmouseleave",
    "oncontextmenu",
    "onpointerdown",
    "onpointerup",
    "onpointermove",
    "onpointerover",
    "onpointerout",
    "onwheel",
    "onfocus",
    "onblur",
    "onfocusin",
    "onfocusout",
    "onsubmit",
    "onanimationstart",
    "onanimationend",
    "onanimationiteration",
    "ontransitionend",
    "onwebkitanimationstart",
    "onwebkitanimationend",
    "onwebkitanimationiteration",
    "onwebkittransitionend",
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
    "onpageshow",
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

pub(crate) fn install_node(ctx: &mut Ctx, node: &Value) -> Js<()> {
    properties(ctx, node)?;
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

pub(crate) fn target(ctx: &mut Ctx, obj: &Value) -> Js<()> {
    if obj.as_obj().is_none() || flag(ctx, obj, "__listeners")? {
        return Ok(());
    }
    let owner = ctx.new_object_with_proto(&Null);
    wrappers::hidden(ctx, obj, "__listeners", owner)?;
    if ctx.member_get(obj, "__node")?.as_num_opt().is_some()
        && ctx.member_get(obj, "dispatchEvent")?.is_callable()
    {
        return Ok(());
    }
    properties(ctx, obj)?;
    for &op in METHODS {
        let f = ctx.member_get(&root(ctx, "events.methods"), op)?;
        let bound = ctx.invoke(root(ctx, "events.bind"), f, std::slice::from_ref(obj))?;
        wrappers::hidden(ctx, obj, op, bound)?;
    }
    Ok(())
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
                let handlers = ctx.member_get(&obj, "__eventHandlers")?;
                let value = field(ctx, &handlers, key)?;
                Ok(if value.is_callable() { value } else { Null })
            }),
        );
        let set = ctx.new_native_fn(
            &format!("set {key}"),
            1,
            Rc::new(move |ctx, obj, args| {
                let handlers = if ctx.has_own_value(&obj, &Value::str("__eventHandlers"))? {
                    ctx.member_get(&obj, "__eventHandlers")?
                } else {
                    let handlers = ctx.new_object_with_proto(&Null);
                    wrappers::hidden(ctx, &obj, "__eventHandlers", handlers.clone())?;
                    handlers
                };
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
    wrappers::hidden(ctx, &g, "__windowReflectedBodyHandlers", reflected)?;
    let target_ctor = environment::constructor(ctx, "EventTarget", 0, |ctx, obj, _| {
        target(ctx, obj)?;
        Ok(Undefined)
    })?;
    wrappers::hidden(ctx, &g, "EventTarget", target_ctor)?;
    let setup = ctx.new_native_fn(
        "__installEventTarget",
        1,
        Rc::new(|ctx, _, args| {
            target(ctx, arg(args, 0))?;
            Ok(Undefined)
        }),
    );
    wrappers::hidden(ctx, &g, "__installEventTarget", setup)
}
