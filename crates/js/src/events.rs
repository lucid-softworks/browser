//! DOM event state and interface installation. Realms in the same engine share
//! the brand registry so an event may be dispatched on a same-origin frame.
use super::*;
use lumen::embed::WeakObject;
use Value::{Bool, Null, Num, Undefined};
mod abort;
pub(super) mod dispatch;
pub(super) mod handlers;
mod input;
mod interfaces;

type Js<T = Value> = Result<T, Value>;
#[derive(Default)]
struct Event {
    storage: Option<WeakObject>,
    initialized: Cell<bool>,
    trusted: Cell<bool>,
    bubbles: Cell<bool>,
    cancelable: Cell<bool>,
    composed: bool,
    canceled: Cell<bool>,
    stop: Cell<bool>,
    immediate: Cell<bool>,
    passive: Cell<bool>,
    dispatching: Cell<bool>,
    phase: Cell<u8>,
    timestamp: f64,
}

impl Event {
    fn storage(&self, ctx: &mut Ctx) -> Js {
        self.storage
            .as_ref()
            .and_then(WeakObject::upgrade)
            .ok_or_else(|| ctx.make_error("TypeError", "Missing event state"))
    }
}

// All JS references, including the dispatch path, are traced through the
// event's own storage. The registry never owns a JS object or callback.
#[derive(Default)]
struct Events(HashMap<usize, (WeakObject, Rc<Event>)>);
#[derive(Default)]
struct Clock(Cell<f64>);

pub(crate) fn storage(ctx: &mut Ctx, obj: &Value) -> Js {
    state(ctx, obj)?.storage(ctx)
}
fn state(ctx: &mut Ctx, obj: &Value) -> Js<Rc<Event>> {
    let addr = ctx.object_addr(obj);
    addr.and_then(|key| ctx.op_state().get::<Events>()?.0.get(&key))
        .filter(|(object, _)| object.upgrade().is_some())
        .map(|(_, event)| event.clone())
        .ok_or_else(|| ctx.make_error("TypeError", "Expected an Event"))
}
fn root(ctx: &Ctx, key: &str) -> Value {
    ctx.realm_value_for_host(&ctx.global_this(), key)
        .expect("event intrinsic")
}
fn field(ctx: &mut Ctx, obj: &Value, key: &str) -> Js {
    if matches!(obj, Null | Undefined) {
        Ok(Undefined)
    } else {
        ctx.member_get(obj, key)
    }
}
fn flag(ctx: &mut Ctx, obj: &Value, key: &str) -> Js<bool> {
    Ok(field(ctx, obj, key)?.boolean_value(ctx))
}
fn arg(args: &[Value], i: usize) -> &Value {
    args.get(i).unwrap_or(&Undefined)
}
fn exception(ctx: &mut Ctx, name: &str, msg: &str) -> Js {
    let ctor = ctx.member_get(&ctx.global_this(), "DOMException")?;
    Err(ctx.construct_value(ctor, &[Value::str(msg), Value::str(name)])?)
}
fn timestamp(ctx: &mut Ctx) -> Js<f64> {
    let g = ctx.global_this();
    let perf = ctx.member_get(&g, "performance")?;
    let now = field(ctx, &perf, "now")?;
    let time = if now.is_callable() {
        ctx.invoke(now, perf, &[])?.as_num_opt().unwrap_or_default()
    } else {
        0.
    };
    let clock = ctx
        .realm_resource_for_host::<Clock>(&g)
        .expect("event clock");
    let stamp = time.max(clock.0.get() + 0.005);
    clock.0.set(stamp);
    Ok(stamp)
}
fn construct(ctx: &mut Ctx, class: &'static str, ty: &str, init: &Value) -> Js {
    let proto = ctx.member_get(&root(ctx, "events.prototypes"), class)?;
    let obj = ctx.new_object_with_proto(&proto);
    initialize(ctx, &obj, class, Some(&Value::str(ty)), init)
}

fn initialize(
    ctx: &mut Ctx,
    obj: &Value,
    name: &'static str,
    ty: Option<&Value>,
    init: &Value,
) -> Js {
    let kind = match ty {
        Some(v) => Value::Str(ctx.coerce_string(v)?.into()),
        None => Value::str(""),
    };
    let bag = ctx.new_object_with_proto(&Null);
    let event = Event {
        storage: WeakObject::new(&bag),
        initialized: Cell::new(ty.is_some()),
        bubbles: Cell::new(flag(ctx, init, "bubbles")?),
        cancelable: Cell::new(flag(ctx, init, "cancelable")?),
        composed: flag(ctx, init, "composed")?,
        timestamp: timestamp(ctx)?,
        ..Event::default()
    };
    ctx.member_set(&bag, "type", kind)?;
    ctx.member_set(&bag, "target", Null)?;
    ctx.member_set(&bag, "currentTarget", Null)?;
    if name == "InputEvent" {
        let ranges = field(ctx, init, "targetRanges")?;
        if ranges.as_obj().is_some() {
            let snapshot = ctx.invoke(root(ctx, "events.slice"), ranges, &[])?;
            ctx.member_set(&bag, "targetRanges", snapshot)?;
        }
    }
    interfaces::members(ctx, obj, name, init, &bag)?;
    // Keep a traced edge on the instance even after its creating frame retires.
    let desc = ctx.new_object_with_proto(&Null);
    ctx.member_set(&desc, "value", bag)?;
    ctx.invoke(
        root(ctx, "browser.defineProperty"),
        Undefined,
        &[obj.clone(), root(ctx, "events.slot"), desc],
    )?;
    let key = ctx.object_addr(obj).expect("event instance");
    let map = &mut ctx.op_state().get_mut::<Events>().expect("events").0;
    if map.len() >= map.capacity() {
        map.retain(|_, (owner, _)| owner.upgrade().is_some());
    }
    map.insert(key, (WeakObject::new(obj).unwrap(), Rc::new(event)));
    Ok(obj.clone())
}

/// A toggle source is retargeted relative to the current listener. Outside
/// dispatch there is no current target, so expose the outermost shadow host.
fn toggle_source(ctx: &mut Ctx, bag: &Value) -> Js {
    let source = ctx.member_get(bag, "source")?;
    if matches!(source, Null) {
        return Ok(Null);
    }
    let id = aria::receiver(ctx, &source)?;
    let current = ctx.member_get(bag, "currentTarget")?;
    let raw = field(ctx, &current, "__node")?;
    let target = wrappers::node_id(ctx, &raw);
    let mut visible = id;
    {
        let state = host_state(ctx);
        let doc = state.doc.borrow();
        let ancestors = |node| std::iter::successors(node, |&n| doc.get(n).parent);
        for root in ancestors(Some(id)).filter(|&n| doc.get(n).is_shadow_root) {
            if ancestors(target).any(|n| n == root) {
                break;
            }
            if let Some(host) = doc.get(root).parent {
                visible = host;
            }
        }
    }
    if visible == id {
        Ok(source)
    } else {
        creation::document::wrap(ctx, visible)
    }
}

fn get(ctx: &mut Ctx, obj: Value, key: &str) -> Js {
    let e = state(ctx, &obj)?;
    Ok(match key {
        "bubbles" => Bool(e.bubbles.get()),
        "cancelable" => Bool(e.cancelable.get()),
        "composed" => Bool(e.composed),
        "defaultPrevented" => Bool(e.canceled.get()),
        "returnValue" => Bool(!e.canceled.get()),
        "cancelBubble" => Bool(e.stop.get()),
        "isTrusted" => Bool(e.trusted.get()),
        "timeStamp" => Num(e.timestamp),
        "pageX" | "pageY" | "offsetX" | "offsetY" | "x" | "y" => {
            let vertical = key.ends_with('Y') || key == "y";
            let client = ctx.member_get(&obj, if vertical { "clientY" } else { "clientX" })?;
            let value = ctx.coerce_number(&client)?;
            if matches!(key, "x" | "y") {
                return Ok(Num(value));
            }
            // During dispatch offset coordinates use the target's padding
            // edge. Outside dispatch they follow the page coordinates.
            if key.starts_with("offset") && e.dispatching.get() {
                let bag = e.storage(ctx)?;
                let target = ctx.member_get(&bag, "target")?;
                if field(ctx, &target, "__node")?.as_num_opt().is_some() {
                    let edge = environment::scroll::padding_edge(ctx, &target, vertical)?;
                    return Ok(Num(value - edge));
                }
            }
            // The viewport currently scrolls only on the vertical axis.
            let scroll = if vertical {
                f64::from(host_state(ctx).viewport_scroll_y.get())
            } else {
                0.
            };
            Num(value + scroll)
        }
        "eventPhase" => Num(e.phase.get().into()),
        "source" => {
            let bag = e.storage(ctx)?;
            toggle_source(ctx, &bag)?
        }
        _ => {
            let bag = e.storage(ctx)?;
            ctx.member_get(&bag, if key == "srcElement" { "target" } else { key })?
        }
    })
}

fn action(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let e = state(ctx, &obj)?;
    match op {
        "returnValue" if arg(args, 0).boolean_value(ctx) => {}
        "returnValue" | "preventDefault" => {
            if e.cancelable.get() && !e.passive.get() {
                e.canceled.set(true);
            }
        }
        "cancelBubble" if !arg(args, 0).boolean_value(ctx) => {}
        "cancelBubble" | "stopPropagation" => e.stop.set(true),
        "stopImmediatePropagation" => {
            e.stop.set(true);
            e.immediate.set(true);
        }
        "composedPath" | "getTargetRanges" => {
            let bag = e.storage(ctx)?;
            let path = ctx.member_get(
                &bag,
                if op == "composedPath" {
                    "path"
                } else {
                    "targetRanges"
                },
            )?;
            if path.as_obj().is_none() {
                return Ok(ctx.make_array(vec![]));
            }
            return ctx.invoke(root(ctx, "events.slice"), path, &[]);
        }
        "getModifierState" => {
            let key = match &*ctx.coerce_string(arg(args, 0))? {
                "Control" => "ctrlKey",
                "Shift" => "shiftKey",
                "Alt" => "altKey",
                "Meta" => "metaKey",
                _ => return Ok(Bool(false)),
            };
            return Ok(Bool(flag(ctx, &obj, key)?));
        }
        "respondWith" | "waitUntil" => return extend(ctx, &e, op, arg(args, 0)),
        _ if e.dispatching.get() => {}
        _ => {
            let ty = Value::Str(ctx.coerce_string(arg(args, 0))?.into());
            let bag = e.storage(ctx)?;
            ctx.member_set(&bag, "type", ty)?;
            ctx.member_set(&bag, "target", Null)?;
            e.bubbles.set(arg(args, 1).boolean_value(ctx));
            e.cancelable.set(arg(args, 2).boolean_value(ctx));
            e.initialized.set(true);
            e.trusted.set(false);
            e.canceled.set(false);
            e.stop.set(false);
            e.immediate.set(false);
            interfaces::legacy(ctx, &obj, op, args)?;
        }
    }
    Ok(Undefined)
}

// Promise values stay on the traced event storage until the service worker
// has read both the response and its lifetime-extension promises.
fn extend(ctx: &mut Ctx, e: &Event, op: &str, value: &Value) -> Js {
    let bag = e.storage(ctx)?;
    let response = op == "respondWith";
    if response && flag(ctx, &bag, "__responded")? {
        return exception(ctx, "InvalidStateError", "The event already has a response");
    }
    if !e.dispatching.get() && !flag(ctx, &bag, "__active")? {
        return exception(ctx, "InvalidStateError", "The event handler has finished");
    }
    let promise = ctx.member_get(&ctx.global_this(), "Promise")?;
    let resolve = ctx.member_get(&promise, "resolve")?;
    let mut pending = ctx.invoke(resolve, promise, std::slice::from_ref(value))?;
    if response {
        ctx.member_set(&bag, "__responded", Bool(true))?;
        ctx.member_set(&bag, "__response", pending.clone())?;
        let catch = ctx.member_get(&pending, "catch")?;
        let ignore = ctx.new_native_fn("", 0, Rc::new(|_, _, _| Ok(Undefined)));
        pending = ctx.invoke(catch, pending, &[ignore])?;
    }
    let mut list = ctx.member_get(&bag, "__extend")?;
    if matches!(list, Undefined) {
        list = ctx.make_array(vec![]);
        ctx.member_set(&bag, "__extend", list.clone())?;
    }
    ctx.invoke(root(ctx, "events.push"), list, &[pending])?;
    Ok(Undefined)
}

pub(super) fn install(ctx: &mut Ctx, global: &Value) -> Js<()> {
    if !ctx.op_state().has::<Events>() {
        ctx.op_state().put(Events::default());
    }
    ctx.set_realm_resource_for_host(global, Rc::new(Clock::default()));
    if !ctx.op_state().has::<handlers::Targets>() {
        ctx.op_state().put(handlers::Targets::default());
    }
    let slot = ctx.new_symbol(None);
    ctx.set_realm_value_for_host(global, "events.slot", slot);
    for (key, class, name) in [
        ("events.slice", "Array", "slice"),
        ("events.push", "Array", "push"),
        ("events.keys", "Object", "keys"),
        ("events.freeze", "Object", "freeze"),
        ("events.bind", "Function", "bind"),
    ] {
        let mut base = ctx.member_get(global, class)?;
        if class != "Object" {
            base = ctx.member_get(&base, "prototype")?;
        }
        let f = ctx.member_get(&base, name)?;
        ctx.set_realm_value_for_host(global, key, f);
    }
    interfaces::install(ctx)?;
    dispatch::install(ctx)?;
    abort::install(ctx)?;
    input::install(ctx)?;
    handlers::target(ctx, global)?;
    let doc = ctx.member_get(global, "document")?;
    handlers::target(ctx, &doc)
}
