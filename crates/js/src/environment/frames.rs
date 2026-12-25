//! WindowProxy and iframe accessors. Realm access and origin checks stay in iframe.rs.
use super::*;
use activation::attr;
mod navigation;
mod proxy;

fn by_tag(ctx: &mut Ctx, doc: &Value, tag: &str) -> Js<Vec<Value>> {
    let list = invoke(ctx, doc, "getElementsByTagName", &[Value::str(tag)])?;
    items(ctx, &list)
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
            let el = call(ctx, "__cachedNode", std::slice::from_ref(id))?;
            if el.as_obj().is_some() {
                for key in ["__frameLoadedKey", "__cdocWrap", "__cwinReal"] {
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
                    matches!(&node.data,dom::NodeData::Element(e) if e.tag=="iframe")
                };
                if is_frame {
                    let el = creation::document::wrap(ctx, n)?;
                    navigation::load(ctx, &el, "navigate", false)?;
                }
            }
        }
        "__loadStaticFrames" => {
            let doc = global(ctx, "document")?;
            for tag in ["iframe", "object"] {
                for el in by_tag(ctx, &doc, tag)? {
                    if tag == "iframe" || attr(ctx, &el, "data")?.boolean_value(ctx) {
                        navigation::load(ctx, &el, "navigate", tag == "iframe")?;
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
        "__frameDeliverToParent" => {
            let key = ctx.coerce_string(id)?;
            let map = global(ctx, "__framesByNode")?;
            let el = ctx.member_get(&map, &key)?;
            let src = if el.as_obj().is_some() {
                ctx.member_get(&el, "contentWindow")?
            } else {
                let opened = global(ctx, "__openedWindowsById")?;
                ctx.member_get(&opened, &key)?
            };
            let value = arg(args, 1);
            let data = call(ctx, "structuredClone", std::slice::from_ref(value))
                .unwrap_or_else(|_| value.clone());
            let dispatch = ctx.new_native_fn(
                "deliver",
                0,
                Rc::new(|ctx, _, args| {
                    let ports = ctx.make_array(vec![]);
                    let ev = event(
                        ctx,
                        "MessageEvent",
                        "message",
                        &[
                            ("data", args[0].clone()),
                            ("origin", Value::str("")),
                            ("lastEventId", Value::str("")),
                            ("source", args[1].clone()),
                            ("ports", ports),
                        ],
                    )?;
                    call(ctx, "dispatchEvent", &[ev])
                }),
            );
            schedule(ctx, dispatch, &[Undefined, data, src])?;
        }
        _ => unreachable!(),
    }
    Ok(Undefined)
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    for name in ["__framesByNode", "__openedWindowsById"] {
        let map = ctx.new_object_with_proto(&Null);
        hidden(ctx, &g, name, map)?;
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
            ("__frameDeliverToParent", 2),
        ],
        operation,
    )?;
    for key in ["frames", "length"] {
        let get = ctx.new_native_fn(
            key,
            0,
            Rc::new(move |ctx, _, _| {
                let doc = global(ctx, "document")?;
                let list = invoke(ctx, &doc, "getElementsByTagName", &[Value::str("iframe")])?;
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
    for name in ["HTMLIFrameElement", "HTMLObjectElement"] {
        let proto = prototype(ctx, name)?;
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
