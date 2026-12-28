//! Broadcast within a page and its same-origin frames and workers. Keep the
//! directory in the page realm and queue each task in its receiver's realm.
use super::*;
use lumen::embed::WeakObject;

#[derive(Default)]
struct Channels(RefCell<Vec<Endpoint>>);

struct Endpoint {
    name: String,
    origin: String,
    owner: WeakObject,
    channel: WeakObject,
}

fn directory(ctx: &mut Ctx) -> Rc<Channels> {
    let page = crate::worker::page_context(ctx).map_or_else(|| ctx.global_this(), |r| r.global);
    if let Some(directory) = ctx.realm_resource_for_host::<Channels>(&page) {
        return directory;
    }
    let directory = Rc::new(Channels::default());
    ctx.set_realm_resource_for_host(&page, directory.clone());
    directory
}

fn init(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let Some(name) = args.first() else {
        return Err(ctx.make_error("TypeError", "Expected a channel name"));
    };
    let name = ctx.coerce_string(name)?.to_string();
    events::handlers::target(ctx, obj)?;
    readonly(ctx, obj, "name", Value::str(name.clone()))?;
    ctx.member_set(obj, "onmessage", Null)?;
    ctx.member_set(obj, "onmessageerror", Null)?;
    let owner = ctx.global_this();
    let origin = ctx
        .realm_value_for_host(&owner, "browser.frameOrigin")
        .map(|value| value.to_rust_string_lossy(ctx))
        .unwrap_or_else(|| location::origin(ctx));
    let channels = directory(ctx);
    let mut live = channels.0.borrow_mut();
    live.retain(|e| e.channel.upgrade().is_some() && e.owner.upgrade().is_some());
    live.push(Endpoint {
        name,
        origin,
        owner: WeakObject::new(&owner).unwrap(),
        channel: WeakObject::new(obj).unwrap(),
    });
    Ok(Undefined)
}

fn receive(ctx: &mut Ctx, obj: Value, args: &[Value]) -> Js {
    let live = directory(ctx);
    if !live.0.borrow().iter().any(|e| {
        e.channel
            .upgrade()
            .is_some_and(|v| ctx.values_strict_equal(&obj, &v))
    }) {
        return Ok(Undefined);
    }
    let ev = event(
        ctx,
        "MessageEvent",
        "message",
        &[
            ("origin", args[1].clone()),
            ("data", args[0].clone()),
            ("source", Null),
        ],
    )?;
    invoke(ctx, &obj, "dispatchEvent", &[ev])?;
    Ok(Undefined)
}

fn queue(ctx: &mut Ctx, obj: Value, args: &[Value]) -> Js {
    let data = clone::clone(ctx, Undefined, &args[..1])?;
    let task = ctx.new_native_fn("", 2, Rc::new(receive));
    let callback = bind(ctx, task, &[obj, data, args[1].clone()])?;
    timers::queue_task(ctx, callback)?;
    Ok(Undefined)
}

fn operation(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    let channels = directory(ctx);
    let is_sender = |e: &Endpoint| {
        e.channel
            .upgrade()
            .is_some_and(|v| ctx.values_strict_equal(&v, &obj))
    };
    if op == "close" {
        channels.0.borrow_mut().retain(|e| !is_sender(e));
        return Ok(Undefined);
    }
    if args.is_empty() {
        return Err(ctx.make_error("TypeError", "Expected a message"));
    }
    let live = channels.0.borrow();
    let Some(sender) = live.iter().find(|e| is_sender(e)) else {
        drop(live);
        return Err(exception(ctx, "InvalidStateError", "Channel is closed"));
    };
    let origin = sender.origin.clone();
    let targets = live
        .iter()
        .filter(|e| e.origin == origin && e.name == sender.name && !is_sender(e))
        .filter_map(|e| {
            let owner = e.owner.upgrade()?;
            if origin == "null" && !ctx.values_strict_equal(&owner, &ctx.global_this()) {
                return None;
            }
            Some((
                ctx.realm_value_for_host(&owner, "broadcast.queue")?,
                e.channel.upgrade()?,
            ))
        })
        .collect::<Vec<_>>();
    drop(live);
    // Take a single snapshot even when there are no listeners, so invalid
    // values throw synchronously and source getters run only once.
    let data = clone::clone(ctx, Undefined, &args[..1])?;
    let message = [data, Value::str(origin)];
    for (receiver, channel) in targets {
        ctx.invoke(receiver, channel, &message)?;
    }
    Ok(Undefined)
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let dispatch = ctx.new_native_fn("", 2, Rc::new(queue));
    ctx.set_realm_value_for_host(&g, "broadcast.queue", dispatch);
    let ctor = constructor(ctx, "BroadcastChannel", 1, init)?;
    hidden(ctx, &g, "BroadcastChannel", ctor)?;
    wrappers::Interfaces::new(ctx)?.install(ctx, "BroadcastChannel", Some("EventTarget"), false)?;
    let proto = prototype(ctx, "BroadcastChannel")?;
    methods(ctx, &proto, &[("postMessage", 1), ("close", 0)], operation)
}
