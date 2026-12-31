use super::*;
use crate::iframe::{write_blank_frame, FrameWrite};
type Trap = fn(&mut Ctx, Value, &str, &[Value]) -> Js;
fn proxy(ctx: &mut Ctx, target: Value, owner: &Value, trap: Trap, set: bool) -> Js {
    let handler = Value::Obj(ctx.new_object());
    for op in ["get", "set"] {
        if op == "set" && !set {
            continue;
        }
        let f = ctx.new_native_fn(
            op,
            3,
            Rc::new(move |ctx, owner, args| {
                let _host = enter_host(ctx);
                if !matches!(arg(args, 1), Value::Str(_)) {
                    return collections::reflect(ctx, op, &args[..args.len() - 1]);
                }
                trap(ctx, owner, op, args)
            }),
        );
        let f = bind(ctx, f, std::slice::from_ref(owner))?;
        hidden(ctx, &handler, op, f)?;
    }
    let ctor = global(ctx, "Proxy")?;
    ctx.construct_value(ctor, &[target, handler])
}
pub(super) fn location(ctx: &mut Ctx, el: &Value) -> Js {
    let target = Value::Obj(ctx.new_object());
    proxy(
        ctx,
        target,
        el,
        |ctx, el, op, args| {
            let key = ctx.coerce_string(&args[1])?;
            if op == "set" {
                if key.as_ref() == "href" {
                    navigation::assign(ctx, &el, &args[2], false)?;
                } else {
                    let loc = frame_get(ctx, &el, "location")?;
                    if loc.as_obj().is_some() {
                        ctx.member_set(&loc, &key, args[2].clone())?;
                    }
                }
                return Ok(Bool(true));
            }
            match key.as_ref() {
                "assign" | "replace" | "reload" | "toString" => {
                    let method = key.clone();
                    let f = ctx.new_native_fn(
                        &key,
                        1,
                        Rc::new(move |ctx, el, args| match method.as_ref() {
                            "reload" => {
                                navigation::load(ctx, &el, "reload", false)?;
                                Ok(Undefined)
                            }
                            "toString" => {
                                let loc = frame_get(ctx, &el, "location")?;
                                if loc.as_obj().is_some() {
                                    ctx.member_get(&loc, "href")
                                } else {
                                    Ok(Value::str(""))
                                }
                            }
                            _ => navigation::assign(ctx, &el, arg(args, 0), false),
                        }),
                    );
                    bind(ctx, f, &[el])
                }
                _ => {
                    let loc = frame_get(ctx, &el, "location")?;
                    if loc.as_obj().is_some() {
                        ctx.member_get(&loc, &key)
                    } else {
                        Ok(Undefined)
                    }
                }
            }
        },
        true,
    )
}
fn window_trap(ctx: &mut Ctx, el: Value, op: &str, args: &[Value]) -> Js {
    let target = &args[0];
    let prop = &args[1];
    let key = ctx.coerce_string(prop)?;
    let opened = matches!(el, Null);
    if op == "get" && collections::reflect(ctx, "has", &args[..2])?.boolean_value(ctx) {
        return ctx.member_get(target, &key);
    }
    if opened {
        if op == "set" {
            return collections::reflect(ctx, "set", &args[..3]);
        }
        let id = ctx.member_get(target, "__openId")?;
        return call(ctx, "__frameGet", &[id, prop.clone()]);
    }
    let blank = flag(ctx, &el, "__initialBlank")?
        || !flag(ctx, &el, "__frameLoadedKey")?
        || field(ctx, &el, "__frameLoadedKey")?.as_ref() == "about:blank";
    if op == "set" {
        if key.as_ref() == "location" {
            navigation::assign(ctx, &el, &args[2], true)?;
            return Ok(Bool(true));
        }
        let id = ctx.member_get(&el, "__node")?;
        if !call(ctx, "__frameSet", &[id, prop.clone(), args[2].clone()])?.boolean_value(ctx) {
            ctx.member_set(target, &key, args[2].clone())?;
        }
        return Ok(Bool(true));
    }
    match key.as_ref() {
        "location" | "history" => {
            let loc = key.as_ref() == "location";
            let cache = if loc {
                "__frameLocProxy"
            } else {
                "__frameHistProxy"
            };
            let value = ctx.member_get(&el, cache)?;
            if value.as_obj().is_some() {
                return Ok(value);
            }
            let value = if loc {
                location(ctx, &el)?
            } else {
                navigation::history(ctx, &el)?
            };
            hidden(ctx, &el, cache, value.clone())?;
            Ok(value)
        }
        "document" if blank => ctx.member_get(&el, "contentDocument"),
        "cookieStore" => {
            let origin = frame_get(ctx, &el, "origin")?;
            let own = global(ctx, "origin")?;
            if !matches!(origin, Undefined) && (blank || ctx.values_strict_equal(&origin, &own)) {
                global(ctx, "cookieStore")
            } else {
                frame_get(ctx, &el, &key)
            }
        }
        _ => frame_get(ctx, &el, &key),
    }
}
pub(super) fn window(ctx: &mut Ctx, el: Value, id: Value) -> Js {
    let opened = matches!(el, Null);
    let base = object(ctx, &[("closed", Bool(false))])?;
    noop(ctx, &base, "focus blur close")?;
    let post = ctx.new_native_fn(
        "postMessage",
        3,
        Rc::new(|ctx, id, args| call(ctx, "__framePostToFrame", &[id, arg(args, 0).clone()])),
    );
    let post = bind(ctx, post, std::slice::from_ref(&id))?;
    hidden(ctx, &base, "postMessage", post)?;
    if opened {
        hidden(ctx, &base, "__openId", id)?;
        let close = ctx.new_native_fn(
            "close",
            0,
            Rc::new(|ctx, base, _| {
                let id = ctx.member_get(&base, "__openId")?;
                call(ctx, "__frameUnload", std::slice::from_ref(&id))?;
                ctx.member_set(&base, "closed", Bool(true))?;
                forget(ctx, "__openedWindowsById", &id)?;
                Ok(Undefined)
            }),
        );
        let close = bind(ctx, close, std::slice::from_ref(&base))?;
        hidden(ctx, &base, "close", close)?;
    } else {
        hidden(ctx, &base, "frameElement", el.clone())?;
    }
    let win = proxy(ctx, base.clone(), &el, window_trap, true)?;
    for name in ["self", "window", "top", "parent"] {
        let v = if opened || matches!(name, "self" | "window") {
            win.clone()
        } else {
            ctx.global_this()
        };
        hidden(ctx, &base, name, v)?;
    }
    Ok(win)
}
fn write(ctx: &mut Ctx, doc: Value, op: &'static str, args: &[Value]) -> Js {
    if matches!(op, "open" | "close") {
        let view = ctx.member_get(&doc, "defaultView")?;
        let el = ctx.member_get(&view, "frameElement")?;
        let current = ctx.member_get(&el, "__cdocWrap")?;
        if !ctx.values_strict_equal(&current, &doc) {
            return Ok(if op == "open" { doc } else { Undefined });
        }
        let id = ctx.member_get(&el, "__node")?;
        let node = wrappers::node_id(ctx, &id);
        if op == "open" {
            if let Some(node) = node {
                write_blank_frame(ctx, node, FrameWrite::Open);
            }
            let generation = navigation::begin_load(ctx, &el)?;
            hidden(ctx, &doc, "__writeGeneration", Num(generation))?;
            let body = ctx.member_get(&doc, "body")?;
            invoke(ctx, &body, "replaceChildren", &[])?;
            return Ok(doc);
        }

        // Only an active writer can complete a load. A navigation or a later
        // open supersedes it, even if its load task is already queued.
        if let Num(generation) = ctx.member_get(&doc, "__writeGeneration")? {
            hidden(ctx, &doc, "__writeGeneration", Undefined)?;
            if number(ctx, &el, "__frameLoadGeneration")? == generation {
                if let Some(node) = node {
                    write_blank_frame(ctx, node, FrameWrite::Close);
                }
            }
            navigation::finish_load(ctx, &el, generation, true, false)?;
        }
        return Ok(Undefined);
    }
    let body = ctx.member_get(&doc, "body")?;
    let mut html = String::new();
    for v in args {
        if !matches!(v, Null | Undefined) {
            html.push_str(&ctx.coerce_string(v)?)
        }
    }
    if op == "writeln" {
        html.push('\n')
    }
    if let Num(generation) = ctx.member_get(&doc, "__writeGeneration")? {
        let view = ctx.member_get(&doc, "defaultView")?;
        let el = ctx.member_get(&view, "frameElement")?;
        let current = ctx.member_get(&el, "__cdocWrap")?;
        if ctx.values_strict_equal(&current, &doc)
            && number(ctx, &el, "__frameLoadGeneration")? == generation
        {
            let id = ctx.member_get(&el, "__node")?;
            if let Some(node) = wrappers::node_id(ctx, &id) {
                write_blank_frame(ctx, node, FrameWrite::Append(&html));
            }
        }
    }
    let tmp = invoke(ctx, &doc, "createElement", &[Value::str("div")])?;
    ctx.member_set(&tmp, "innerHTML", Value::str(html))?;
    let children = ctx.member_get(&tmp, "childNodes")?;
    for child in items(ctx, &children)? {
        invoke(ctx, &body, "appendChild", &[child])?;
    }
    Ok(Undefined)
}
fn blank_document(ctx: &mut Ctx, el: &Value) -> Js {
    let cached = ctx.member_get(el, "__cdoc")?;
    if cached.as_obj().is_some() {
        return Ok(cached);
    }
    let main = global(ctx, "document")?;
    let api = ctx.member_get(&main, "implementation")?;
    let doc = invoke(ctx, &api, "createHTMLDocument", &[])?;
    let body = ctx.member_get(&doc, "body")?;
    hidden(ctx, &body, "__frameDoc", doc.clone())?;
    hidden(ctx, &doc, "__isFrameDoc", Bool(true))?;
    let id = ctx.member_get(el, "__node")?;
    invoke(
        ctx,
        &body,
        "setAttribute",
        &[Value::str("data-frame-host"), id],
    )?;
    for key in ["adoptedStyleSheets", "styleSheets"] {
        let list = ctx.make_array(vec![]);
        if key == "styleSheets" {
            methods(ctx, &list, &[("item", 1)], |_, _, _, _| Ok(Null))?;
        }
        hidden(ctx, &doc, key, list)?;
    }
    methods(
        ctx,
        &doc,
        &[("open", 0), ("write", 1), ("writeln", 1), ("close", 0)],
        write,
    )?;
    hidden(ctx, el, "__cdoc", doc.clone())?;
    Ok(doc)
}
pub(super) fn content(ctx: &mut Ctx, el: &Value, key: &str) -> Js {
    let id = ctx.member_get(el, "__node")?;
    let node = wrappers::node_id(ctx, &id);
    if let Some(node) = node {
        if host_state(ctx)
            .pending_blank_frames
            .borrow_mut()
            .remove(&node)
        {
            call(ctx, "__iframeLoad", &[id, Value::str("about:blank"), Null])?;
            hidden(ctx, el, "__initialBlank", Bool(true))?;
        }
    }
    let window_requested = key == "contentWindow";
    if !flag(ctx, el, "__frameLoadedKey")? {
        let src = attr(ctx, el, "src")?;
        if (!src.boolean_value(ctx) || matches!(&src, Value::Str(s) if s.as_ref() == "about:blank"))
            && !attr(ctx, el, "data")?.boolean_value(ctx)
            && !activation::has(ctx, el, "srcdoc")
            && (window_requested || flag(ctx, el, "isConnected")?)
        {
            navigation::load(ctx, el, "navigate", false)?;
        } else if window_requested || node.is_some_and(|node| observers::frame_deferred(ctx, node))
        {
            // Detached and deferred frames expose an empty document until navigation.
            if !flag(ctx, el, "__cwin")? {
                let id = ctx.member_get(el, "__node")?;
                call(
                    ctx,
                    "__iframeLoad",
                    &[id.clone(), Value::str("about:blank"), Null],
                )?;
                let win = window(ctx, el.clone(), id)?;
                let doc = blank_document(ctx, el)?;
                hidden(ctx, &doc, "defaultView", win.clone())?;
                hidden(ctx, el, "__cwin", win)?;
            }
            return if window_requested {
                ctx.member_get(el, "__cwin")
            } else {
                blank_document(ctx, el)
            };
        }
    }
    if window_requested {
        let cached = ctx.member_get(el, "__cwinReal")?;
        if cached.as_obj().is_some() {
            return Ok(cached);
        }
        let id = ctx.member_get(el, "__node")?;
        let win = window(ctx, el.clone(), id)?;
        hidden(ctx, el, "__cwinReal", win.clone())?;
        return Ok(win);
    }
    if !flag(ctx, el, "__frameLoadedKey")? {
        return blank_document(ctx, el);
    }
    let doc = frame_get(ctx, el, "document")?;
    if doc.as_obj().is_none() {
        return Ok(Null);
    }
    let cached = ctx.member_get(el, "__cdocWrap")?;
    if cached.as_obj().is_some() {
        return Ok(cached);
    }
    // Keep initial about:blank nodes in the parent's arena. Adoption can then
    // move the original wrapper, including its listeners and expando properties.
    if flag(ctx, el, "__initialBlank")?
        || field(ctx, el, "__frameLoadedKey")?.as_ref() == "about:blank"
    {
        let doc = blank_document(ctx, el)?;
        let win = content(ctx, el, "contentWindow")?;
        hidden(ctx, &doc, "defaultView", win)?;
        hidden(ctx, el, "__cdocWrap", doc.clone())?;
        return Ok(doc);
    }
    let view = proxy(
        ctx,
        doc,
        el,
        |ctx, el, _, args| {
            let prop = ctx.coerce_string(&args[1])?;
            if prop.as_ref() == "defaultView" {
                ctx.member_get(&el, "contentWindow")
            } else {
                ctx.member_get(&args[0], &prop)
            }
        },
        false,
    )?;
    hidden(ctx, el, "__cdocWrap", view.clone())?;
    Ok(view)
}
