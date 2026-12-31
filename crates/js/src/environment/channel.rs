//! Dedicated worker handles and entangled message ports. Deliveries run as
//! timer tasks so scripts can finish installing listeners before dispatch.
use super::*;
use collections::root;
mod broadcast;

fn message(ctx: &mut Ctx, obj: &Value, data: Value, ports: Value) -> Js {
    let init = object(
        ctx,
        &[
            ("data", data),
            ("ports", ports),
            ("origin", Value::str("")),
            ("lastEventId", Value::str("")),
            ("source", Null),
        ],
    )?;
    events::dispatch::message(ctx, obj, &init)?;
    Ok(Undefined)
}
fn deliver(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let key = arg(args, 0).to_rust_string_lossy(ctx);
    let worker = ctx.member_get(&root(ctx, "worker.instances"), &key)?;
    if !worker.boolean_value(ctx) || flag(ctx, &worker, "__terminated")? {
        return Ok(Undefined);
    }
    let v = arg(args, 1);
    let data = call(ctx, "structuredClone", std::slice::from_ref(v)).unwrap_or_else(|_| v.clone());
    let task = ctx.new_native_fn(
        "",
        1,
        Rc::new(|ctx, obj, args| {
            if flag(ctx, &obj, "__terminated")? {
                return Ok(Undefined);
            }
            let ports = ctx.make_array(vec![]);
            message(ctx, &obj, arg(args, 0).clone(), ports)
        }),
    );
    schedule(ctx, task, &[worker, data])?;
    Ok(Undefined)
}
fn worker(ctx: &mut Ctx, obj: &Value, args: &[Value]) -> Js {
    let Some(url) = args.first() else {
        return Err(ctx.make_error("TypeError", "Worker requires a script URL."));
    };
    let location = global(ctx, "location")?;
    let base = ctx.member_get(&location, "href")?;
    let href = resolve(ctx, url, &base)
        .map_err(|_| exception(ctx, "SyntaxError", "Failed to resolve worker script URL."))?;
    let name = match arg(args, 1) {
        Null | Undefined => Value::str(""),
        options if options.as_obj().is_some() => match ctx.member_get(options, "name")? {
            Undefined => Value::str(""),
            value => Value::str(ctx.coerce_string(&value)?),
        },
        _ => return Err(ctx.make_error("TypeError", "Worker options must be a dictionary")),
    };
    let module = match arg(args, 1) {
        Null | Undefined => false,
        options => match ctx.member_get(options, "type")? {
            Undefined => false,
            kind => match ctx.coerce_string(&kind)?.as_ref() {
                "classic" => false,
                "module" => true,
                _ => return Err(ctx.make_error("TypeError", "Invalid Worker type")),
            },
        },
    };
    events::handlers::target(ctx, obj)?;
    for key in ["onmessage", "onmessageerror", "onerror"] {
        ctx.member_set(obj, key, Null)?;
    }
    let registry = root(ctx, "worker.instances");
    let id = number(ctx, &registry, "next")? + 1.;
    ctx.member_set(&registry, "next", Num(id))?;
    ctx.member_set(&registry, &id.to_string(), obj.clone())?;
    hidden(ctx, obj, "__id", Num(id))?;
    hidden(ctx, obj, "__terminated", Bool(false))?;
    let source = iframe::decode_data_url(&href).map_or(Null, |(s, _)| Value::str(s));
    let ok = call(
        ctx,
        "__workerCreate",
        &[
            Num(id),
            Value::str(href.clone()),
            source,
            name,
            Bool(module),
        ],
    )?;
    if !ok.boolean_value(ctx) {
        worker_error(ctx, id, href.to_string())?;
    }
    Ok(Undefined)
}

pub(crate) fn worker_error(ctx: &mut Ctx, id: f64, href: String) -> Js {
    let obj = ctx.member_get(&root(ctx, "worker.instances"), &id.to_string())?;
    if !obj.boolean_value(ctx) {
        return Ok(Undefined);
    }
    let task = ctx.new_native_fn(
        "",
        0,
        Rc::new(move |ctx, obj, _| {
            if flag(ctx, &obj, "__terminated")? {
                return Ok(Undefined);
            }
            let ev = event(
                ctx,
                "ErrorEvent",
                "error",
                &[
                    ("cancelable", Bool(true)),
                    ("message", Value::str("Failed to load worker script")),
                    ("filename", Value::str(href.clone())),
                ],
            )?;
            invoke(ctx, &obj, "dispatchEvent", &[ev])
        }),
    );
    schedule(ctx, task, &[obj])?;
    Ok(Undefined)
}
fn control(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    if flag(ctx, &obj, "__terminated")? {
        return Ok(Undefined);
    }
    let id = ctx.member_get(&obj, "__id")?;
    if op == "terminate" {
        ctx.member_set(&obj, "__terminated", Bool(true))?;
        collections::reflect(
            ctx,
            "deleteProperty",
            &[root(ctx, "worker.instances"), id.clone()],
        )?;
        call(ctx, "__workerTerminate", &[id])?;
    } else {
        call(ctx, "__workerPostToWorker", &[id, arg(args, 0).clone()])?;
    }
    Ok(Undefined)
}
pub(super) fn ports(ctx: &mut Ctx, list: &Value) -> Js {
    let mut out = vec![];
    if list.boolean_value(ctx) {
        let ctor = global(ctx, "MessagePort")?;
        for v in items(ctx, list)? {
            if ctx.instance_of_value(&v, &ctor)? {
                out.push(v);
            }
        }
    }
    Ok(ctx.make_array(out))
}
fn receive(ctx: &mut Ctx, obj: Value, args: &[Value]) -> Js {
    if flag(ctx, &obj, "__closed")? {
        return Ok(Undefined);
    }
    let data = arg(args, 0).clone();
    let ports = arg(args, 1).clone();
    let queue = ctx.member_get(&obj, "__queue")?;
    if matches!(queue, Null) {
        return message(ctx, &obj, data, ports);
    }
    let pair = ctx.make_array(vec![data, ports]);
    invoke(ctx, &queue, "push", &[pair])?;
    Ok(Undefined)
}
fn start(ctx: &mut Ctx, obj: &Value) -> Js {
    let q = ctx.member_get(obj, "__queue")?;
    if !matches!(q, Null) {
        ctx.member_set(obj, "__queue", Null)?;
        for item in items(ctx, &q)? {
            let args = items(ctx, &item)?;
            receive(ctx, obj.clone(), &args)?;
        }
    }
    Ok(Undefined)
}
fn operation(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value]) -> Js {
    match op {
        "start" => start(ctx, &obj),
        "close" => {
            ctx.member_set(&obj, "__closed", Bool(true))?;
            ctx.member_set(&obj, "__queue", Null)?;
            ctx.member_set(&obj, "__entangled", Null)?;
            Ok(Undefined)
        }
        _ => {
            let other = ctx.member_get(&obj, "__entangled")?;
            if !other.boolean_value(ctx) || flag(ctx, &other, "__closed")? {
                return Ok(Undefined);
            }
            let data = clone::message(ctx, arg(args, 0).clone())?;
            let ports = ports(ctx, arg(args, 1))?;
            let task = ctx.new_native_fn("", 2, Rc::new(receive));
            // Posted messages are browser tasks, independent of a page's
            // setTimeout override or clearTimeout calls.
            let callback = bind(ctx, task, &[other, data, ports])?;
            timers::queue_message(ctx, callback)?;
            Ok(Undefined)
        }
    }
}
fn port(ctx: &mut Ctx) -> Js {
    let obj = instance(ctx, "MessagePort")?;
    events::handlers::target(ctx, &obj)?;
    let q = ctx.make_array(vec![]);
    hidden(ctx, &obj, "__queue", q)?;
    hidden(ctx, &obj, "__closed", Bool(false))?;
    hidden(ctx, &obj, "__message", Null)?;
    let get = ctx.new_native_fn(
        "get onmessage",
        0,
        Rc::new(|ctx, obj, _| ctx.member_get(&obj, "__message")),
    );
    let set = ctx.new_native_fn(
        "set onmessage",
        1,
        Rc::new(|ctx, obj, args| {
            let f = arg(args, 0);
            ctx.member_set(
                &obj,
                "__message",
                if f.is_callable() { f.clone() } else { Null },
            )?;
            start(ctx, &obj)
        }),
    );
    ctx.define_accessor_value(&obj, "onmessage", Some(get), Some(set), true);
    ctx.member_set(&obj, "onmessageerror", Null)?;
    Ok(obj)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    broadcast::install(ctx)?;
    let g = ctx.global_this();
    let api = wrappers::Interfaces::new(ctx)?;
    // Worker-only interfaces are installed in the worker realm. Exposing
    // them on Window makes loaders treat the document URL as a worker script.
    api.install(ctx, "MessagePort", Some("EventTarget"), false)?;
    let registry = ctx.new_object_with_proto(&Null);
    ctx.member_set(&registry, "next", Num(0.))?;
    ctx.set_realm_value_for_host(&g, "worker.instances", registry);
    let ctor = constructor(ctx, "Worker", 2, worker)?;
    hidden(ctx, &g, "Worker", ctor.clone())?;
    api.install(ctx, "Worker", Some("EventTarget"), false)?;
    let p = ctx.member_get(&ctor, "prototype")?;
    methods(ctx, &p, &[("postMessage", 2), ("terminate", 0)], control)?;
    let f = ctx.new_native_fn("__workerDeliver", 2, Rc::new(deliver));
    set_host_value(ctx, "__workerDeliver", f)?;
    let ctor = global(ctx, "MessagePort")?;
    let p = ctx.member_get(&ctor, "prototype")?;
    methods(
        ctx,
        &p,
        &[("postMessage", 2), ("start", 0), ("close", 0)],
        operation,
    )?;
    let ctor = constructor(ctx, "MessageChannel", 0, |ctx, obj, _| {
        let a = port(ctx)?;
        let b = port(ctx)?;
        hidden(ctx, &a, "__entangled", b.clone())?;
        hidden(ctx, &b, "__entangled", a.clone())?;
        ctx.member_set(obj, "port1", a)?;
        ctx.member_set(obj, "port2", b)?;
        Ok(Undefined)
    })?;
    hidden(ctx, &g, "MessageChannel", ctor)
}
