//! One-shot document lifecycle, including observable resource loads. A
//! callback may reenter the drain, so mark the sequence started up front.
use super::*;

fn fire(ctx: &mut Ctx, target: &Value, kind: &str) {
    let dispatch = |ctx: &mut Ctx| -> Js {
        let f = ctx.member_get(target, "dispatchEvent")?;
        let f = if f.is_callable() {
            f
        } else {
            ctx.member_get(target, &format!("on{kind}"))?
        };
        if !f.is_callable() {
            return Ok(Undefined);
        }
        let ev = event(
            ctx,
            "Event",
            kind,
            &[("bubbles", Bool(kind == "DOMContentLoaded"))],
        )?;
        ctx.invoke(f, target.clone(), &[ev])
    };
    if let Err(e) = dispatch(ctx) {
        timers::report(ctx, &e)
    }
}
fn autofocus(ctx: &mut Ctx) -> Js<()> {
    let location = global(ctx, "location")?;
    if focused_node().is_some() || flag(ctx, &location, "hash")? {
        return Ok(());
    }
    for candidate in query(ctx, "[autofocus]")? {
        if focused_node().is_some() {
            break;
        }
        if invoke(
            ctx,
            &candidate,
            "closest",
            &[Value::str("dialog,[popover]")],
        )?
        .boolean_value(ctx)
            || invoke(ctx, &candidate, "matches", &[Value::str(":disabled")])?.boolean_value(ctx)
        {
            continue;
        }
        focus::focus(ctx, &candidate, &Undefined)?;
    }
    Ok(())
}
fn styles_observed(ctx: &mut Ctx) -> bool {
    if events::dispatch::observes_load(ctx) {
        return true;
    }
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    let mut ids = vec![];
    collect_by_tag(&doc, doc.root(), "style", &mut ids);
    let wrappers = state.node_wrappers.borrow();
    ids.into_iter().any(|id|wrappers.get(&id).and_then(|w|w.upgrade()).is_some()||matches!(&doc.get(id).data,dom::NodeData::Element(e) if e.attrs.contains_key("onload")))
}
fn resource_loads(ctx: &mut Ctx, selector: &str) -> Js<()> {
    if selector == "style" && !styles_observed(ctx) {
        return Ok(());
    }
    for node in query(ctx, selector)? {
        if flag(ctx, &node, "__loadFired")? {
            continue;
        }
        if selector != "style" {
            let href = invoke(ctx, &node, "getAttribute", &[Value::str("href")])?;
            if !href.boolean_value(ctx) {
                continue;
            }
            if selector == "link[rel~=stylesheet]"
                && (!matches!(href,Value::Str(s) if s.starts_with("data:"))
                    || flag(ctx, &node, "disabled")?)
            {
                continue;
            }
        }
        hidden(ctx, &node, "__loadFired", Bool(true))?;
        if let Ok(e) = event(ctx, "Event", "load", &[]) {
            let _ = invoke(ctx, &node, "dispatchEvent", &[e]);
        }
    }
    Ok(())
}
fn reflect_body(ctx: &mut Ctx) -> Js<()> {
    let attrs = {
        let state = host_state(ctx);
        let doc = state.doc.borrow();
        let Some(id) = find_by_tag(&doc, doc.root(), "body")
            .or_else(|| find_by_tag(&doc, doc.root(), "frameset"))
        else {
            return Ok(());
        };
        let dom::NodeData::Element(e) = &doc.get(id).data else {
            return Ok(());
        };
        e.attrs
            .iter()
            .filter(|(k, _)| events::handlers::WINDOW.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<Vec<_>>()
    };
    let g = ctx.global_this();
    for (k, source) in attrs {
        if global(ctx, &k)?.is_callable() {
            continue;
        }
        // Only page-provided inline event handlers are compiled here.
        let ctor = global(ctx, "Function")?;
        let body = js_str(ctx, &source);
        if let Ok(handler) = ctx.construct_value(ctor, &[Value::str("event"), body]) {
            let _ = ctx.member_set(&g, &k, handler);
        }
    }
    Ok(())
}
struct ReadyState {
    phase: Cell<&'static str>,
    waiting_for_scripts: Cell<bool>,
    load_dispatched: Cell<bool>,
    load_finished: Cell<bool>,
}

// readyState is already complete when load handlers run. History
// replacement depends on finishing that task, including its microtasks.
pub(super) fn load_in_progress(ctx: &mut Ctx) -> bool {
    ctx.realm_resource_for_host::<ReadyState>(&ctx.global_this())
        .is_some_and(|ready| !ready.load_finished.get())
}

// A nested frame can finish loading while its parent is still running
// script. Never drain the parent's jobs from the frame's load handler.
pub(crate) fn end_checkpoint(ctx: &mut Ctx) {
    if let Some(ready) = ctx.realm_resource_for_host::<ReadyState>(&ctx.global_this()) {
        if ready.load_dispatched.get() {
            ready.load_finished.set(true);
        }
    }
}

pub(crate) fn document_ready_state(ctx: &mut Ctx) -> Js {
    let state = ctx.realm_resource_for_host::<ReadyState>(&ctx.global_this());
    Ok(Value::str(
        state.map_or("complete", |ready| ready.phase.get()),
    ))
}

pub(crate) fn interactive(ctx: &mut Ctx) -> Js<()> {
    let Some(ready) = ctx.realm_resource_for_host::<ReadyState>(&ctx.global_this()) else {
        return Ok(());
    };
    if ready.phase.get() == "loading" {
        ready.phase.set("interactive");
        call(ctx, "__finalizeNavTiming", &[Value::str("interactive")])?;
        let doc = global(ctx, "document")?;
        fire(ctx, &doc, "readystatechange");
    }
    Ok(())
}

fn run(ctx: &mut Ctx, ready: &ReadyState) -> Js {
    let doc = global(ctx, "document")?;
    call(ctx, "__loadStaticFrames", &[])?;
    interactive(ctx)?;
    fire(ctx, &doc, "DOMContentLoaded");
    autofocus(ctx)?;
    complete(ctx, ready)
}

// Async scripts delay load, not DOMContentLoaded. Check again in the completion
// task because the last script's microtasks may have inserted another script.
fn complete(ctx: &mut Ctx, ready: &ReadyState) -> Js {
    if crate::scripts::pending_loads(ctx) {
        ready.waiting_for_scripts.set(true);
        return Ok(Undefined);
    }
    let g = ctx.global_this();
    let doc = global(ctx, "document")?;
    ready.phase.set("complete");
    fire(ctx, &doc, "readystatechange");
    for selector in ["link[rel~=stylesheet]", "link[rel~=preload]", "style"] {
        let _ = resource_loads(ctx, selector);
    }
    let _ = reflect_body(ctx);
    call(ctx, "__finalizeNavTiming", &[Value::str("complete")])?;
    fire(ctx, &g, "load");
    fire(ctx, &doc, "load");
    fire(ctx, &g, "pageshow");
    ready.load_dispatched.set(true);
    Ok(Undefined)
}
pub(crate) fn script_finished(ctx: &mut Ctx) -> Js<()> {
    let Some(ready) = ctx.realm_resource_for_host::<ReadyState>(&ctx.global_this()) else {
        return Ok(());
    };
    if !crate::scripts::pending_loads(ctx) && ready.waiting_for_scripts.replace(false) {
        let callback = ctx.new_native_fn(
            "completeDocument",
            0,
            Rc::new(move |ctx, _, _| complete(ctx, &ready)),
        );
        timers::queue_document_load(ctx, callback, &[])?;
    }
    Ok(())
}

fn post(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let message = arg(args, 0);
    let data = call(ctx, "structuredClone", std::slice::from_ref(message))
        .unwrap_or_else(|_| message.clone());
    let opts = arg(args, 1);
    let mut ports = arg(args, 2).clone();
    if !ctx.is_array_value(&ports)? && opts.as_obj().is_some() {
        ports = ctx.member_get(opts, "transfer")?;
    }
    let ports = if ctx.is_array_value(&ports)? {
        invoke(ctx, &ports, "slice", &[])?
    } else {
        ctx.make_array(vec![])
    };
    let origin = match global(ctx, "location").and_then(|v| ctx.member_get(&v, "origin")) {
        Ok(Value::Str(s)) if &*s != "null" => Value::Str(s),
        _ => Value::str(""),
    };
    let g = ctx.global_this();
    let init = object(
        ctx,
        &[
            ("data", data),
            ("origin", origin),
            ("source", g),
            ("ports", ports),
        ],
    )?;
    let f = ctx.new_native_fn(
        "",
        0,
        Rc::new(|ctx, init, _| events::dispatch::message(ctx, &ctx.global_this(), &init)),
    );
    let task = bind(ctx, f, &[init])?;
    timers::queue_message(ctx, task)?;
    Ok(Undefined)
}
fn set_cookie(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let Ok(s) = ctx.coerce_string(arg(args, 0)) else {
        return Ok(Undefined);
    };
    let before = cookies::snapshot(ctx);
    let _ = call(ctx, "__setCookie", &[Value::str(s)]);
    cookies::notify(ctx, &before);
    Ok(Undefined)
}
pub(super) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    let doc = global(ctx, "document")?;
    hidden(ctx, &doc, "defaultView", g.clone())?;
    ctx.member_set(&doc, "referrer", Value::str(""))?;
    let ready = Rc::new(ReadyState {
        phase: Cell::new("loading"),
        waiting_for_scripts: Cell::new(false),
        load_dispatched: Cell::new(false),
        load_finished: Cell::new(false),
    });
    ctx.set_realm_resource_for_host(g, ready.clone());
    let state = ready.clone();
    let get = ctx.new_native_fn(
        "get readyState",
        0,
        Rc::new(move |_, _, _| Ok(Value::str(state.phase.get()))),
    );
    ctx.define_accessor_value(&doc, "readyState", Some(get), None, true);
    let fired = Cell::new(false);
    let f = ctx.new_native_fn(
        "__fireLifecycleEvents",
        0,
        Rc::new(move |ctx, _, _| {
            if fired.replace(true) {
                return Ok(Undefined);
            }
            run(ctx, &ready)
        }),
    );
    set_host_value(ctx, "__fireLifecycleEvents", f)?;
    let f = ctx.new_native_fn("postMessage", 3, Rc::new(post));
    hidden(ctx, g, "postMessage", f)?;
    let get = ctx.new_native_fn(
        "get cookie",
        0,
        Rc::new(|ctx, _, _| Ok(call(ctx, "__cookie", &[]).unwrap_or_else(|_| Value::str("")))),
    );
    let set = ctx.new_native_fn("set cookie", 1, Rc::new(set_cookie));
    ctx.define_accessor_value(&doc, "cookie", Some(get), Some(set), true);
    Ok(())
}
