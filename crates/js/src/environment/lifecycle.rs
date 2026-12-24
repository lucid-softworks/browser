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
fn run(ctx: &mut Ctx, ready: &Cell<&'static str>) -> Js {
    let g = ctx.global_this();
    let doc = global(ctx, "document")?;
    call(ctx, "__loadStaticFrames", &[])?;
    ready.set("interactive");
    call(ctx, "__finalizeNavTiming", &[Value::str("interactive")])?;
    fire(ctx, &doc, "readystatechange");
    fire(ctx, &doc, "DOMContentLoaded");
    autofocus(ctx)?;
    ready.set("complete");
    fire(ctx, &doc, "readystatechange");
    for selector in ["link[rel~=stylesheet]", "link[rel~=preload]", "style"] {
        let _ = resource_loads(ctx, selector);
    }
    let _ = reflect_body(ctx);
    call(ctx, "__finalizeNavTiming", &[Value::str("complete")])?;
    fire(ctx, &g, "load");
    fire(ctx, &doc, "load");
    fire(ctx, &g, "pageshow");
    Ok(Undefined)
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
        Rc::new(|ctx, init, _| {
            let ctor = global(ctx, "MessageEvent")?;
            let ev = ctx.construct_value(ctor, &[Value::str("message"), init])?;
            call(ctx, "__dispatchEventObject", &[ctx.global_this(), ev])
        }),
    );
    let task = bind(ctx, f, &[init])?;
    call(ctx, "setTimeout", &[task, Num(0.)])?;
    Ok(Undefined)
}
fn set_cookie(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let Ok(s) = ctx.coerce_string(arg(args, 0)) else {
        return Ok(Undefined);
    };
    let v = Value::str(s);
    let before = call(ctx, "__cookieNameOf", std::slice::from_ref(&v)).and_then(|name| {
        let old = call(ctx, "__cookieValueOf", std::slice::from_ref(&name))?;
        Ok([name, old])
    });
    let _ = call(ctx, "__setCookie", &[v]);
    if let Ok(pair) = before {
        let _ = call(ctx, "__cookieStoreFireDiff", &pair);
    }
    Ok(Undefined)
}
pub(super) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    let doc = global(ctx, "document")?;
    hidden(ctx, &doc, "defaultView", g.clone())?;
    ctx.member_set(&doc, "referrer", Value::str(""))?;
    let ready = Rc::new(Cell::new("loading"));
    let state = ready.clone();
    let get = ctx.new_native_fn(
        "get readyState",
        0,
        Rc::new(move |_, _, _| Ok(Value::str(state.get()))),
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
    hidden(ctx, g, "__fireLifecycleEvents", f)?;
    let f = ctx.new_native_fn("postMessage", 3, Rc::new(post));
    hidden(ctx, g, "postMessage", f)?;
    let f = ctx.new_native_fn(
        "fireOn",
        2,
        Rc::new(|ctx, _, args| {
            let kind = ctx.coerce_string(arg(args, 1))?;
            fire(ctx, arg(args, 0), &kind);
            Ok(Undefined)
        }),
    );
    hidden(ctx, g, "__fireOn", f)?;
    let get = ctx.new_native_fn(
        "get cookie",
        0,
        Rc::new(|ctx, _, _| Ok(call(ctx, "__cookie", &[]).unwrap_or_else(|_| Value::str("")))),
    );
    let set = ctx.new_native_fn("set cookie", 1, Rc::new(set_cookie));
    ctx.define_accessor_value(&doc, "cookie", Some(get), Some(set), true);
    Ok(())
}
