//! Listener identity, dispatch phases and cancellation. Registrations point
//! weakly at callbacks. Only the target's traced registry keeps them alive.
use super::*;
use crate::environment::activation;

// The target's traced slot keeps a registered callback alive, so its
// object address is stable for the lifetime of this key.
#[derive(Clone, PartialEq, Eq, Hash)]
struct ListenerKey {
    kind: Rc<str>,
    address: usize,
    capture: bool,
}

struct Listener {
    key: ListenerKey,
    callback: WeakObject,
    slot: usize,
    once: bool,
    passive: bool,
    removed: Cell<bool>,
}
#[derive(Default)]
struct Registry {
    entries: indexmap::IndexMap<ListenerKey, Rc<Listener>>,
    free: Vec<usize>,
}
type List = Rc<RefCell<Registry>>;
#[derive(Default)]
struct Registries(HashMap<usize, (WeakObject, List)>);
#[derive(Default)]
struct ObservedLoad(Cell<bool>);

fn registry(ctx: &mut Ctx, object: &Value, create: bool) -> Option<List> {
    let key = ctx.object_addr(object)?;
    let map = &mut ctx.op_state().get_mut::<Registries>()?.0;
    if let Some((weak, list)) = map.get(&key) {
        if weak.upgrade().is_some() {
            return Some(list.clone());
        }
    }
    if !create {
        return None;
    }
    if map.len() >= map.capacity() {
        map.retain(|_, (weak, _)| weak.upgrade().is_some());
    }
    let list = List::default();
    map.insert(key, (WeakObject::new(object)?, list.clone()));
    Some(list)
}

fn remove(ctx: &mut Ctx, owner: &Value, list: &List, entry: &Rc<Listener>) -> Js<()> {
    if !entry.removed.replace(true) {
        {
            let mut data = list.borrow_mut();
            data.entries.shift_remove(&entry.key);
            data.free.push(entry.slot);
        }
        ctx.member_set(owner, &entry.slot.to_string(), Undefined)?;
    }
    Ok(())
}

// Resolve the default at registration time. Replacing the document body
// later must not change an already registered listener.
fn default_passive(ctx: &mut Ctx, target: &Value, kind: &str) -> Js<bool> {
    if !matches!(kind, "touchstart" | "touchmove" | "wheel" | "mousewheel") {
        return Ok(false);
    }
    let doc = root(ctx, "events.document");
    if ctx.values_strict_equal(target, &ctx.global_this()) || ctx.values_strict_equal(target, &doc)
    {
        return Ok(true);
    }
    for name in ["documentElement", "body"] {
        let element = field(ctx, &doc, name)?;
        if ctx.values_strict_equal(target, &element) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn register(ctx: &mut Ctx, target: &Value, owner: Value, args: &[Value], add: bool) -> Js {
    let callback = arg(args, 1);
    if matches!(callback, Null | Undefined) {
        return Ok(Undefined);
    }
    let Some(weak) = WeakObject::new(callback) else {
        return Err(ctx.make_error("TypeError", "Expected an event listener"));
    };
    let kind = ctx.coerce_string(arg(args, 0))?.to_string();
    let options = arg(args, 2);
    let dictionary = options.as_obj().is_some();
    let capture = if dictionary {
        flag(ctx, options, "capture")?
    } else {
        options.boolean_value(ctx)
    };
    let once = add && dictionary && flag(ctx, options, "once")?;
    let passive = if add && dictionary {
        ctx.member_get(options, "passive")?
    } else {
        Undefined
    };
    let signal = if add && dictionary {
        ctx.member_get(options, "signal")?
    } else {
        Undefined
    };
    if flag(ctx, &signal, "aborted")? {
        return Ok(Undefined);
    }
    let Some(list) = registry(ctx, &owner, add) else {
        return Ok(Undefined);
    };
    let key = ListenerKey {
        kind: kind.as_str().into(),
        address: ctx.object_addr(callback).expect("listener is an object"),
        capture,
    };
    let existing = list.borrow().entries.get(&key).cloned();
    if let Some(entry) = existing {
        if !add {
            remove(ctx, &owner, &list, &entry)?;
        }
        return Ok(Undefined);
    }
    if !add {
        return Ok(Undefined);
    }
    let passive = match passive {
        Undefined => default_passive(ctx, target, &kind)?,
        value => value.boolean_value(ctx),
    };
    if kind == "load" {
        ctx.realm_resource_for_host::<ObservedLoad>(&ctx.global_this())
            .unwrap()
            .0
            .set(true);
    }
    let slot = {
        let mut data = list.borrow_mut();
        data.free.pop().unwrap_or(data.entries.len())
    };
    ctx.member_set(&owner, &slot.to_string(), callback.clone())?;
    let entry = Rc::new(Listener {
        key: key.clone(),
        callback: weak,
        slot,
        once,
        passive,
        removed: Cell::new(false),
    });
    list.borrow_mut().entries.insert(key, entry.clone());
    let subscribe = field(ctx, &signal, "addEventListener")?;
    if subscribe.is_callable() {
        let owner = WeakObject::new(&owner).unwrap();
        let entry = Rc::downgrade(&entry);
        let list = Rc::downgrade(&list);
        let abort = ctx.new_native_fn(
            "abort",
            0,
            Rc::new(move |ctx, _, _| {
                if let (Some(obj), Some(entry), Some(list)) =
                    (owner.upgrade(), entry.upgrade(), list.upgrade())
                {
                    remove(ctx, &obj, &list, &entry)?;
                }
                Ok(Undefined)
            }),
        );
        ctx.invoke(subscribe, signal, &[Value::str("abort"), abort])?;
    }
    Ok(Undefined)
}

struct Dispatch<'a> {
    kind: String,
    event: &'a Value,
    state: &'a Event,
    bag: Value,
}
impl Dispatch<'_> {
    fn invoke(&self, ctx: &mut Ctx, target: &Value, phase: u8, capture: bool) -> Js<()> {
        let s = self.state;
        s.phase.set(phase);
        ctx.member_set(&self.bag, "currentTarget", target.clone())?;
        let owner = handlers::slot_get(ctx, target, "__listeners")?;
        if let Some(list) = registry(ctx, &owner, false) {
            // Snapshot registrations, not JS callbacks. Removal during dispatch
            // invalidates an entry even if the same function is registered again.
            let entries: Vec<_> = list
                .borrow()
                .entries
                .values()
                .filter(|entry| {
                    entry.key.capture == capture && entry.key.kind.as_ref() == self.kind
                })
                .cloned()
                .collect();
            for entry in entries {
                if entry.removed.get() {
                    continue;
                }
                let Some(cb) = entry.callback.upgrade() else {
                    continue;
                };
                if entry.once {
                    remove(ctx, &owner, &list, &entry)?;
                }
                s.passive.set(entry.passive);
                let args = std::slice::from_ref(self.event);
                let result = if cb.is_callable() {
                    ctx.invoke(cb, target.clone(), args)
                } else {
                    ctx.member_get(&cb, "handleEvent")
                        .and_then(|f| ctx.invoke(f, cb, args))
                };
                s.passive.set(false);
                if let Err(err) = result {
                    activation::report(ctx, err)?;
                }
                if s.immediate.get() {
                    return Ok(());
                }
            }
        }
        if !capture {
            let name = match self.kind.as_str() {
                "webkitAnimationStart"
                | "webkitAnimationEnd"
                | "webkitAnimationIteration"
                | "webkitTransitionEnd" => format!("on{}", self.kind.to_ascii_lowercase()),
                _ => format!("on{}", self.kind),
            };
            // Body aliases belong to Window. Do not invoke them again on
            // the element as the event bubbles through it.
            if handlers::reflected(ctx, target, &name)? {
                return Ok(());
            }
            let on = ctx.member_get(target, &name)?;
            if on.is_callable() {
                match ctx.invoke(on, target.clone(), std::slice::from_ref(self.event)) {
                    Ok(value)
                        if self.kind == "beforeunload"
                            && s.cancelable.get()
                            && !matches!(value, Undefined | Null) =>
                    {
                        s.canceled.set(true)
                    }
                    Ok(_) => {}
                    Err(err) => activation::report(ctx, err)?,
                }
            }
        }
        Ok(())
    }
    fn propagate(&self, ctx: &mut Ctx, path: &[Value]) -> Js<()> {
        for ancestor in path[1..].iter().rev() {
            if self.state.stop.get() {
                return Ok(());
            }
            self.invoke(ctx, ancestor, 1, true)?;
        }
        if !self.state.stop.get() {
            self.invoke(ctx, &path[0], 2, true)?;
            if !self.state.immediate.get() {
                self.invoke(ctx, &path[0], 2, false)?;
            }
        }
        if self.state.bubbles.get() {
            for ancestor in &path[1..] {
                if self.state.stop.get() {
                    break;
                }
                self.invoke(ctx, ancestor, 3, false)?;
            }
        }
        Ok(())
    }
}

fn path(ctx: &mut Ctx, target: &Value, kind: &str) -> Js<Vec<Value>> {
    let mut path = vec![target.clone()];
    let global = ctx.global_this();
    let document = root(ctx, "events.document");
    if ctx.values_strict_equal(target, &global) {
        return Ok(path);
    }
    if !ctx.values_strict_equal(target, &document)
        && ctx.member_get(target, "__node")?.as_num_opt().is_none()
    {
        return Ok(path);
    }
    let mut seen = std::collections::HashSet::new();
    let mut current = target.clone();
    while let Some(key) = ctx.object_addr(&current) {
        if !seen.insert(key) || seen.len() > 4096 {
            break;
        }
        if ctx.values_strict_equal(&current, &document) {
            // The DOM parent of a Document is null for load events, even during capture.
            if kind != "load" {
                path.push(global);
            }
            break;
        }
        let parent = ctx.member_get(&current, "parentNode")?;
        if parent.as_obj().is_none() || ctx.object_addr(&parent).is_some_and(|p| seen.contains(&p))
        {
            break;
        }
        path.push(parent.clone());
        current = parent;
    }
    Ok(path)
}

/// Only user-agent actions may create trusted events. A later dispatchEvent
/// from script always resets the flag, even for an existing native event.
pub(crate) fn scroll_event(ctx: &mut Ctx, target: Option<&Value>, kind: &str) -> Js {
    let document = root(ctx, "events.document");
    let init = crate::environment::object(ctx, &[("bubbles", Bool(target.is_none()))])?;
    let event = construct(ctx, "Event", kind, &init)?;
    dispatch_with_trust(ctx, target.unwrap_or(&document), &event, true)
}

/// Construct the event with the realm's intrinsic prototype. A page's
/// MessageEvent constructor must never supply an event for trusted delivery.
pub(crate) fn message(ctx: &mut Ctx, target: &Value, init: &Value) -> Js {
    let event = construct(ctx, "MessageEvent", "message", init)?;
    dispatch_with_trust(ctx, target, &event, true)
}

pub(crate) fn wheel(ctx: &mut Ctx, target: &Value, (x, y): (f64, f64), (dx, dy): (f64, f64)) -> Js {
    let init = crate::environment::object(
        ctx,
        &[
            ("bubbles", Bool(true)),
            ("cancelable", Bool(true)),
            ("composed", Bool(true)),
            ("clientX", Num(x)),
            ("clientY", Num(y)),
            ("deltaX", Num(dx)),
            ("deltaY", Num(dy)),
            ("deltaMode", Num(0.)),
        ],
    )?;
    let event = construct(ctx, "WheelEvent", "wheel", &init)?;
    dispatch_with_trust(ctx, target, &event, true)
}

pub(crate) fn animation(ctx: &mut Ctx, target: &Value, change: &style::AnimationEvent) -> Js {
    let init = crate::environment::object(
        ctx,
        &[
            ("bubbles", Bool(true)),
            ("animationName", Value::str(&change.name)),
            ("pseudoElement", Value::str(change.pseudo)),
            ("elapsedTime", Num(change.elapsed)),
        ],
    )?;
    let event = construct(ctx, "AnimationEvent", change.kind, &init)?;
    dispatch_with_trust(ctx, target, &event, true)
}

pub(crate) fn command(ctx: &mut Ctx, target: &Value, init: &Value) -> Js {
    let event = construct(ctx, "CommandEvent", "command", init)?;
    dispatch_with_trust(ctx, target, &event, true)
}
pub(crate) fn toggle(ctx: &mut Ctx, target: &Value, kind: &str, init: &Value) -> Js {
    let event = construct(ctx, "ToggleEvent", kind, init)?;
    dispatch_with_trust(ctx, target, &event, true)
}
pub(super) fn dispatch(ctx: &mut Ctx, target: &Value, event: &Value) -> Js {
    dispatch_with_trust(ctx, target, event, false)
}
fn dispatch_with_trust(ctx: &mut Ctx, target: &Value, event: &Value, trusted: bool) -> Js {
    let s = state(ctx, event)?;
    let bag = s.storage(ctx)?;
    if !s.initialized.get() || s.dispatching.replace(true) {
        return exception(ctx, "InvalidStateError", "Uninitialized or active event");
    }

    s.trusted.set(trusted);
    let result = (|| {
        let kind = ctx.member_get(&bag, "type")?.to_rust_string_lossy(ctx);
        let path = path(ctx, target, &kind)?;
        let array = ctx.make_array(path.clone());
        let activation = if kind == "click" {
            activation::prepare(ctx, &path)?
        } else {
            None
        };
        ctx.member_set(&bag, "target", target.clone())?;
        ctx.member_set(&bag, "path", array)?;
        Dispatch {
            kind,
            event,
            state: &s,
            bag: bag.clone(),
        }
        .propagate(ctx, &path)?;
        Ok::<_, Value>(activation)
    })();
    s.phase.set(0);
    s.stop.set(false);
    s.immediate.set(false);
    s.dispatching.set(false);
    ctx.member_set(&bag, "currentTarget", Null)?;
    ctx.member_set(&bag, "path", Undefined)?;
    if let Some(activation) = result? {
        activation.finish(ctx, s.canceled.get(), event)?;
    }
    Ok(Bool(!s.canceled.get()))
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    if !ctx.op_state().has::<Registries>() {
        ctx.op_state().put(Registries::default());
    }
    ctx.set_realm_resource_for_host(&g, Rc::new(ObservedLoad::default()));
    let document = ctx.member_get(&g, "document")?;
    ctx.set_realm_value_for_host(&g, "events.document", document);
    ctx.set_realm_resource_for_host(&g, Rc::new(activation::Reporting::default()));
    let methods = ctx.new_object_with_proto(&Null);
    for (op, n) in [
        ("addEventListener", 2),
        ("removeEventListener", 2),
        ("dispatchEvent", 1),
    ] {
        let f = ctx.new_native_fn(
            op,
            n,
            Rc::new(move |ctx, obj, args| {
                let owner = handlers::listener_owner(ctx, &obj)?;
                if op == "dispatchEvent" {
                    dispatch(ctx, &obj, arg(args, 0))
                } else {
                    register(ctx, &obj, owner, args, op == "addEventListener")
                }
            }),
        );
        ctx.member_set(&methods, op, f)?;
    }
    handlers::install(ctx, methods)?;
    let direct = ctx.new_native_fn(
        "__dispatchEventObject",
        2,
        Rc::new(|ctx, _, args| dispatch(ctx, arg(args, 0), arg(args, 1))),
    );
    set_host_value(ctx, "__dispatchEventObject", direct)?;
    Ok(())
}
pub(crate) fn observes_load(ctx: &Ctx) -> bool {
    ctx.realm_resource_for_host::<ObservedLoad>(&ctx.global_this())
        .is_some_and(|v| v.0.get())
}

#[cfg(feature = "experimental-webgl")]
pub(crate) fn webgl_creation_error(ctx: &mut Ctx, target: &Value, message: &str) -> Js {
    let init = ctx.new_object_with_proto(&Null);
    ctx.member_set(&init, "cancelable", Bool(true))?;
    ctx.member_set(&init, "statusMessage", Value::str(message.to_owned()))?;
    let event = construct(ctx, "WebGLContextEvent", "webglcontextcreationerror", &init)?;
    dispatch_with_trust(ctx, target, &event, true)
}
