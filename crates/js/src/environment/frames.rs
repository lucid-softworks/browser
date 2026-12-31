//! WindowProxy and iframe accessors. Realm access and origin checks stay in iframe.rs.
use super::*;
use activation::attr;
mod navigation;
mod proxy;

pub(super) fn resume(ctx: &mut Ctx, el: &Value) -> Js<()> {
    let _host = enter_host(ctx);
    navigation::load_inner(ctx, el, "navigate", false, false)
}

fn by_tag(ctx: &mut Ctx, doc: &Value, tag: &str) -> Js<Vec<Value>> {
    let list = invoke(ctx, doc, "getElementsByTagName", &[Value::str(tag)])?;
    items(ctx, &list)
}
// Window exposes its child browsing contexts at numeric indices. Resolve
// through the live document order, so moving a frame never retargets the
// WindowProxy previously obtained from its old index.
fn index_frames(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let doc = global(ctx, "document")?;
    let list = invoke(
        ctx,
        &doc,
        "querySelectorAll",
        &[Value::str("iframe, frame")],
    )?;
    let count = number(ctx, &list, "length")? as usize;
    let previous = ctx
        .realm_value_for_host(&g, "window.frameCount")
        .and_then(|v| v.as_num_opt())
        .unwrap_or_default() as usize;
    for i in previous..count {
        let key = i.to_string();
        let get = ctx.new_native_fn(
            &key,
            0,
            Rc::new(move |ctx, _, _| {
                let doc = global(ctx, "document")?;
                let list = invoke(
                    ctx,
                    &doc,
                    "querySelectorAll",
                    &[Value::str("iframe, frame")],
                )?;
                let el = ctx.member_get(&list, &i.to_string())?;
                if el.as_obj().is_some() {
                    ctx.member_get(&el, "contentWindow")
                } else {
                    Ok(Undefined)
                }
            }),
        );
        ctx.define_accessor_value(&g, &key, Some(get), None, true);
    }
    for i in count..previous {
        forget(ctx, "window", &Value::str(i.to_string()))?;
    }
    ctx.set_realm_value_for_host(&g, "window.frameCount", Num(count as f64));
    Ok(())
}

fn frame_get(ctx: &mut Ctx, el: &Value, key: &str) -> Js {
    let id = ctx.member_get(el, "__node")?;
    call(ctx, "__frameGet", &[id, Value::str(key)])
}
fn forget(ctx: &mut Ctx, table: &str, id: &Value) -> Js {
    let map = global(ctx, table)?;
    collections::reflect(ctx, "deleteProperty", &[map, id.clone()])
}
fn operation(ctx: &mut Ctx, _: Value, op: &'static str, args: &[Value]) -> Js {
    let _host = enter_host(ctx);
    let id = arg(args, 0);
    match op {
        "__frameDisconnected" => {
            if let Some(node) = wrappers::node_id(ctx, id) {
                observers::cancel_frame(ctx, node)?;
            }
            let el = call(ctx, "__cachedNode", std::slice::from_ref(id))?;
            if el.as_obj().is_some() {
                for key in [
                    "__frameLoadedKey",
                    "__cdocWrap",
                    "__cwinReal",
                    "__initialBlank",
                    "__cdoc",
                ] {
                    hidden(ctx, &el, key, Undefined)?;
                }
            }
            forget(ctx, "__framesByNode", id)?;
        }
        "__frameOnInsert" => {
            let Some(root) = wrappers::node_id(ctx, id) else {
                return Ok(Undefined);
            };
            let state = host_state(ctx);
            let mut stack = vec![root];
            while let Some(n) = stack.pop() {
                let is_frame = {
                    let doc = state.doc.borrow();
                    let node = doc.get(n);
                    stack.extend(node.children.iter().rev().copied());
                    matches!(&node.data,dom::NodeData::Element(e) if matches!(e.tag.as_str(), "iframe" | "frame")
                    || e.tag=="object" && e.attrs.get("data").is_some_and(|s|!s.is_empty()))
                };
                if is_frame {
                    index_frames(ctx)?;
                    let el = creation::document::wrap(ctx, n)?;
                    navigation::load(ctx, &el, "navigate", false)?;
                }
            }
        }
        "__loadStaticFrames" => {
            index_frames(ctx)?;
            let doc = global(ctx, "document")?;
            for tag in ["iframe", "frame", "object"] {
                for el in by_tag(ctx, &doc, tag)? {
                    if tag != "object" || attr(ctx, &el, "data")?.boolean_value(ctx) {
                        navigation::load(ctx, &el, "navigate", tag != "object")?;
                    }
                }
            }
        }
        "__loadFrameEl" => {
            let nav = match arg(args, 1) {
                Value::Str(s) => s.as_ref(),
                _ => "navigate",
            };
            let sync = arg(args, 2).boolean_value(ctx);
            navigation::load(ctx, id, nav, sync)?;
        }
        "__frameLocationProxy" => return proxy::location(ctx, id),
        "__makeOpenedWindow" => {
            let n = call(ctx, "__windowOpen", std::slice::from_ref(id))?;
            if !n.boolean_value(ctx) {
                return Ok(Null);
            }
            let win = proxy::window(ctx, Null, n.clone())?;
            let map = global(ctx, "__openedWindowsById")?;
            let key = ctx.coerce_string(&n)?;
            ctx.member_set(&map, &key, win.clone())?;
            return Ok(win);
        }
        _ => unreachable!(),
    }
    Ok(Undefined)
}
/// Queue the sender's origin together with the cloned data, before navigation
/// can replace the sending realm. Only the host supplies this metadata.
pub(crate) fn deliver_to_parent(ctx: &mut Ctx, id: Value, value: Value, origin: Value) -> Js<()> {
    let _host = enter_host(ctx);
    let key = ctx.coerce_string(&id)?;
    let map = global(ctx, "__framesByNode")?;
    let el = ctx.member_get(&map, &key)?;
    let src = if el.as_obj().is_some() {
        ctx.member_get(&el, "contentWindow")?
    } else {
        let opened = global(ctx, "__openedWindowsById")?;
        ctx.member_get(&opened, &key)?
    };
    let data = call(ctx, "structuredClone", std::slice::from_ref(&value)).unwrap_or(value);
    let dispatch = ctx.new_native_fn(
        "deliver",
        0,
        Rc::new(|ctx, _, args| {
            let ports = ctx.make_array(vec![]);
            let init = object(
                ctx,
                &[
                    ("data", args[0].clone()),
                    ("origin", args[2].clone()),
                    ("lastEventId", Value::str("")),
                    ("source", args[1].clone()),
                    ("ports", ports),
                ],
            )?;
            events::dispatch::message(ctx, &ctx.global_this(), &init)
        }),
    );
    let task = bind(ctx, dispatch, &[Undefined, data, src, origin])?;
    timers::queue_message(ctx, task)
}

pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    for name in ["__framesByNode", "__openedWindowsById"] {
        let map = ctx.new_object_with_proto(&Null);
        set_host_value(ctx, name, map)?;
    }
    methods(
        ctx,
        &g,
        &[
            ("__frameDisconnected", 1),
            ("__frameOnInsert", 1),
            ("__loadStaticFrames", 0),
            ("__loadFrameEl", 3),
            ("__frameLocationProxy", 1),
            ("__makeOpenedWindow", 1),
        ],
        operation,
    )?;
    for key in ["frames", "length"] {
        let get = ctx.new_native_fn(
            key,
            0,
            Rc::new(move |ctx, _, _| {
                let doc = global(ctx, "document")?;
                let list = invoke(
                    ctx,
                    &doc,
                    "querySelectorAll",
                    &[Value::str("iframe, frame")],
                )?;
                let len = ctx.member_get(&list, "length")?;
                if key == "length" {
                    return Ok(len);
                }
                let frames = object(ctx, &[("length", len)])?;
                for (i, el) in items(ctx, &list)?.into_iter().enumerate() {
                    let win = ctx.member_get(&el, "contentWindow")?;
                    ctx.member_set(&frames, &i.to_string(), win)?;
                }
                Ok(frames)
            }),
        );
        ctx.define_accessor_value(&g, key, Some(get), None, true);
    }
    for name in ["HTMLIFrameElement", "HTMLFrameElement", "HTMLObjectElement"] {
        let proto = prototype(ctx, name)?;
        if name != "HTMLFrameElement" {
            let get = ctx.new_native_fn("getSVGDocument",0,Rc::new(move |ctx,el,_| {
                reflection::checked_receiver(ctx,&el,name)?;
                let _host = enter_host(ctx);
                let doc = proxy::content(ctx,&el,"contentDocument")?;
                if !doc.boolean_value(ctx) {return Ok(Null);}
                let root = ctx.member_get(&doc,"documentElement")?;
                if root.boolean_value(ctx)
                    && matches!(ctx.member_get(&root,"localName")?,Value::Str(s) if &*s == "svg")
                    && matches!(ctx.member_get(&root,"namespaceURI")?,Value::Str(s) if &*s == "http://www.w3.org/2000/svg") {
                    return Ok(doc);
                }
                Ok(Null)
            }));
            hidden(ctx, &proto, "getSVGDocument", get)?;
        }
        for key in ["contentWindow", "contentDocument"] {
            let get = ctx.new_native_fn(
                key,
                0,
                Rc::new(move |ctx, el, _| {
                    let _host = enter_host(ctx);
                    proxy::content(ctx, &el, key)
                }),
            );
            ctx.define_accessor_value(&proto, key, Some(get), None, true);
        }
    }
    Ok(())
}
