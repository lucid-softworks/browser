//! Partial HTML updates. Stream writers keep the original insertion point
//! across chunks, including after removing a replaceWith target.
use super::*;
use crate::environment::sanitizer::Config;
fn drop_all(ctx: &mut Ctx, div: &Value, selector: Value) -> Js<()> {
    let list = invoke(ctx, div, "querySelectorAll", &[selector])?;
    for el in items(ctx, &list)? {
        invoke(ctx, &el, "remove", &[])?;
    }
    Ok(())
}
fn fragment(ctx: &mut Ctx, html: &Value, safe: bool, opts: &Value) -> Js {
    let doc = global(ctx, "document")?;
    let div = invoke(ctx, &doc, "createElement", &[Value::str("div")])?;
    let text = if matches!(html, Null | Undefined) {
        Value::str("")
    } else {
        Value::str(ctx.coerce_string(html)?)
    };
    ctx.member_set(&div, "innerHTML", text)?;
    if safe {
        drop_all(ctx, &div, Value::str("script"))?;
    }
    if opts.as_obj().is_some() {
        let san = ctx.member_get(opts, "sanitizer")?;
        if san.as_obj().is_some() {
            let list = ctx.member_get(&san, "removeElements")?;
            if list.as_obj().is_some() {
                for selector in items(ctx, &list)? {
                    let _ = drop_all(ctx, &div, selector);
                }
            }
        }
    }
    let frag = invoke(ctx, &doc, "createDocumentFragment", &[])?;
    let list = ctx.member_get(&div, "childNodes")?;
    for node in items(ctx, &list)? {
        invoke(ctx, &frag, "appendChild", &[node])?;
    }
    Ok(frag)
}
fn insert(ctx: &mut Ctx, dest: &Value, reference: &Value, frag: Value) -> Js<()> {
    if dest.as_obj().is_some() {
        if reference.as_obj().is_some() {
            invoke(ctx, dest, "insertBefore", &[frag, reference.clone()])?;
        } else {
            invoke(ctx, dest, "appendChild", &[frag])?;
        }
    }
    Ok(())
}
fn apply(ctx: &mut Ctx, node: Value, args: &[Value], pos: &str, safe: bool, stream: bool) -> Js {
    let opts = arg(args, usize::from(!stream));
    // Decode and validate before clearing children or removing a replacement
    // target. Later changes to the supplied sanitizer cannot affect this writer.
    let config = if stream {
        Some(Config::stream_options(ctx, opts, safe)?)
    } else {
        None
    };
    let frag = if stream {
        Undefined
    } else {
        fragment(ctx, arg(args, 0), safe, opts)?
    };
    let (dest, reference) = match pos {
        "append" | "prepend" | "replace" => {
            let content = ctx.member_get(&node, "content")?;
            let dest = if content.as_obj().is_some() {
                content
            } else {
                node.clone()
            };
            if pos == "replace" {
                invoke(ctx, &dest, "replaceChildren", &[])?;
            }
            let reference = if pos == "prepend" {
                ctx.member_get(&dest, "firstChild")?
            } else {
                Null
            };
            (dest, reference)
        }
        _ => {
            let dest = ctx.member_get(&node, "parentNode")?;
            let reference = if pos == "before" || !stream && pos == "replaceWith" {
                node.clone()
            } else {
                ctx.member_get(&node, "nextSibling")?
            };
            (dest, reference)
        }
    };
    if !stream {
        insert(ctx, &dest, &reference, frag)?;
    }
    if pos == "replaceWith" && dest.as_obj().is_some() {
        invoke(ctx, &dest, "removeChild", &[node])?;
    }
    if !stream {
        return Ok(Undefined);
    }
    let config = Rc::new(config.unwrap());
    let pending = Rc::new(std::cell::RefCell::new(String::new()));
    let emitted = Rc::new(std::cell::RefCell::new(std::collections::HashMap::new()));
    let context = tag(ctx, &dest);
    let sink = Value::Obj(ctx.new_object());
    for close in [false, true] {
        let key = if close { "close" } else { "write" };
        let pending = pending.clone();
        let config = config.clone();
        let emitted = emitted.clone();
        let context = context.clone();
        let callback = ctx.new_native_fn(
            key,
            usize::from(!close),
            Rc::new(move |ctx, dest, args| {
                if !close {
                    let chunk = primitives::decode_lumen_string(&ctx.coerce_string(arg(args, 1))?);
                    pending.borrow_mut().push_str(&chunk);
                }
                let (markup, open) = {
                    let mut text = pending.borrow_mut();
                    let (len, open) = if close {
                        (text.len(), false)
                    } else {
                        html::complete_fragment_prefix(&text, &context)
                    };
                    if open {
                        (text.clone(), true)
                    } else if len == 0 {
                        return Ok(Undefined);
                    } else {
                        (text.drain(..len).collect::<String>(), false)
                    }
                };
                let doc = global(ctx, "document")?;
                let frag = invoke(ctx, &doc, "createDocumentFragment", &[])?;
                let raw = ctx.member_get(&frag, "__node")?;
                let id = wrappers::node_id(ctx, &raw).ok_or(Undefined)?;
                let state = host_state(ctx);
                config.append_stream(
                    &mut state.doc.borrow_mut(),
                    id,
                    &markup,
                    &context,
                    safe,
                    &mut emitted.borrow_mut(),
                );
                if !open {
                    emitted.borrow_mut().clear();
                }
                state.bump_dom_version();
                insert(ctx, &dest, arg(args, 0), frag)?;
                Ok(Undefined)
            }),
        );
        let bound = bind(ctx, callback, &[dest.clone(), reference.clone()])?;
        hidden(ctx, &sink, key, bound)?;
    }
    let ctor = global(ctx, "WritableStream")?;
    ctx.construct_value(ctor, &[sink])
}
pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let targets = [
        prototype(ctx, "Element")?,
        prototype(ctx, "DocumentFragment")?,
        prototype(ctx, "CharacterData")?,
    ];
    for (pos, name) in [
        ("append", "Append"),
        ("prepend", "Prepend"),
        ("before", "Before"),
        ("after", "After"),
        ("replaceWith", "ReplaceWith"),
        ("replace", ""),
    ] {
        for stream in [true, false] {
            if !stream && name.is_empty() {
                continue;
            }
            for safe in [true, false] {
                let prefix = if stream {
                    format!("stream{name}")
                } else {
                    pos.to_owned()
                };
                let key = format!("{prefix}HTML{}", if safe { "" } else { "Unsafe" });
                let f = ctx.new_native_fn(
                    &key,
                    if stream { 1 } else { 2 },
                    Rc::new(move |ctx, node, args| apply(ctx, node, args, pos, safe, stream)),
                );
                for proto in &targets {
                    hidden(ctx, proto, &key, f.clone())?;
                }
            }
        }
    }
    Ok(())
}
