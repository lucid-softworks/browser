//! Frame and dedicated-worker message endpoints. Payloads and source windows
//! stay on traced JS edges while a delivery task is pending.
use super::*;

pub(super) enum Endpoint {
    Frame {
        auxiliary: bool,
        same_origin_parent: Option<Value>,
        parent_origin: String,
    },
    Worker,
}

pub(super) fn install(ctx: &mut Ctx, id: u32, endpoint: Endpoint) -> Result<(), Value> {
    let worker = matches!(endpoint, Endpoint::Worker);
    let global = ctx.global_this();
    let closed = Rc::new(Cell::new(false));
    let stopped = closed.clone();
    let post = ctx.new_native_fn(
        "postMessage",
        if worker { 2 } else { 3 },
        Rc::new(move |ctx, _, args| {
            if !stopped.get() {
                let global = ctx.global_this();
                let send = host_get(
                    ctx,
                    if worker {
                        "__workerPostToParent"
                    } else {
                        "__framePostToParent"
                    },
                );
                ctx.invoke(
                    send,
                    global,
                    &[
                        Value::Num(id as f64),
                        args.first().cloned().unwrap_or(Value::Undefined),
                    ],
                )?;
            }
            Ok(Value::Undefined)
        }),
    );
    let (source, sender_origin) = match endpoint {
        Endpoint::Frame {
            auxiliary,
            same_origin_parent,
            parent_origin,
        } => {
            let cross_origin = !auxiliary
                && same_origin_parent.as_ref().is_none_or(|parent| {
                    matches!(
                        ctx.realm_value_for_host(parent, "browser.crossOriginFrame"),
                        Some(Value::Bool(true))
                    )
                });
            ctx.set_realm_value_for_host(
                &global,
                "browser.crossOriginFrame",
                Value::Bool(cross_origin),
            );
            // Keep the child-specific postMessage endpoint while permitting same-origin
            // lookup of the embedding window's methods and document.
            let page = match same_origin_parent {
                Some(parent) => ctx.new_object_with_proto(&parent),
                None => Value::Obj(ctx.new_object()),
            };
            ctx.member_set(&page, "postMessage", post)?;
            ctx.member_set(&page, "closed", Value::Bool(false))?;
            let interfaces = wrappers::Interfaces::new(ctx)?;
            let parent = if auxiliary { &global } else { &page };
            for key in ["parent", "top"] {
                interfaces.builtin(ctx, &global, key, parent.clone())?;
            }
            interfaces.builtin(ctx, &global, "frameElement", Value::Null)?;
            if auxiliary {
                interfaces.builtin(ctx, &global, "opener", page.clone())?;
            }
            (page, parent_origin)
        }
        Endpoint::Worker => {
            ctx.member_set(&global, "postMessage", post)?;
            let stopped = closed.clone();
            let close = ctx.new_native_fn(
                "close",
                0,
                Rc::new(move |_, _, _| {
                    stopped.set(true);
                    Ok(Value::Undefined)
                }),
            );
            ctx.member_set(&global, "close", close)?;
            (Value::Null, String::new())
        }
    };
    ctx.set_realm_value_for_host(&global, "browser.messageSource", source);
    let stopped = closed.clone();
    let deliver = ctx.new_native_fn(
        "deliverMessage",
        1,
        Rc::new(move |ctx, _, args| {
            if stopped.get() {
                return Ok(Value::Undefined);
            }
            let global = ctx.global_this();
            let options = Value::Obj(ctx.new_object());
            let source = ctx
                .realm_value_for_host(&global, "browser.messageSource")
                .unwrap_or(Value::Null);
            let data = args.first().cloned().unwrap_or(Value::Undefined);
            let ports = ctx.make_array(Vec::new());
            for (key, value) in [
                ("data", data),
                ("origin", Value::str(sender_origin.clone())),
                ("lastEventId", Value::str("")),
                ("source", source),
                ("ports", ports),
            ] {
                ctx.member_set(&options, key, value)?;
            }
            let ctor = ctx.member_get(&global, "MessageEvent")?;
            let event = match ctx.construct_value(ctor, &[Value::str("message"), options.clone()]) {
                Ok(event) => event,
                Err(_) if worker => {
                    ctx.member_set(&options, "type", Value::str("message"))?;
                    options
                }
                Err(err) => return Err(err),
            };
            let dispatch = ctx.member_get(&global, "dispatchEvent")?;
            let result = ctx.invoke(dispatch, global, &[event]);
            if !worker {
                result?;
            }
            Ok(Value::Undefined)
        }),
    );
    ctx.set_realm_value_for_host(&global, "browser.deliverMessage", deliver);
    let key = if worker {
        "__workerAccept"
    } else {
        "__frameAccept"
    };
    let accept = ctx.new_native_fn(
        key,
        1,
        Rc::new(move |ctx, _, args| {
            if closed.get() {
                return Ok(Value::Undefined);
            }
            let global = ctx.global_this();
            let clone = ctx.member_get(&global, "structuredClone")?;
            let data = match ctx.invoke(clone, global.clone(), args) {
                Ok(value) => value,
                Err(_) if worker => args.first().cloned().unwrap_or(Value::Undefined),
                Err(error) => return Err(error),
            };
            if let Some(callback) = ctx.realm_value_for_host(&global, "browser.deliverMessage") {
                let timeout = ctx.member_get(&global, "setTimeout")?;
                ctx.invoke(timeout, global, &[callback, Value::Num(0.), data])?;
            }
            Ok(Value::Undefined)
        }),
    );
    set_host_value(ctx, key, accept)
}
