//! Element markup access and position-based insertion.
use super::*;

fn markup(ctx: &mut Ctx, id: Value, v: &Value) -> Js {
    let html = if matches!(v, Null | Undefined) {
        Value::str("")
    } else {
        Value::str(ctx.coerce_string(v)?)
    };
    call(ctx, "__setInnerHTML", &[id.clone(), html])?;
    notify(ctx, "__scriptMarkInert", &[id])?;
    Ok(Undefined)
}
pub(super) fn method(ctx: &mut Ctx, obj: Value, n: NodeId, op: &str, args: &[Value]) -> Js {
    let a = arg(args, 0);
    let b = arg(args, 1);
    match op {
        "hasAttributes" => {
            return Ok(Bool(
                matches!(&host_state(ctx).doc.borrow().get(n).data,dom::NodeData::Element(e) if !e.attrs.is_empty()),
            ))
        }
        "getHTML" => return call(ctx, "__innerHTML", &[number(n)]),
        "setHTML" => return environment::sanitizer::set_html(ctx, n, args),
        "setHTMLUnsafe" => {
            markup(ctx, number(n), a)?;
            environment::shadow::declarations(ctx, n)?;
            return Ok(Undefined);
        }
        "closest" => {
            let mut current = Some(n);
            while let Some(id) = current {
                let w = creation::document::wrap(ctx, id)?;
                let f = ctx.member_get(&w, "matches")?;
                if f.is_callable()
                    && ctx
                        .invoke(f, w.clone(), std::slice::from_ref(a))?
                        .boolean_value(ctx)
                {
                    return Ok(w);
                }
                current = parent(ctx, id);
            }
            return Ok(Null);
        }
        "insertAdjacentText" => {
            let doc = ctx.member_get(&ctx.global_this(), "document")?;
            let f = ctx.member_get(&doc, "createTextNode")?;
            let s = if matches!(b, Null | Undefined) {
                Value::str("")
            } else {
                Value::str(ctx.coerce_string(b)?)
            };
            let t = ctx.invoke(f, doc, &[s])?;
            let insert = ctx.member_get(&obj, "insertAdjacentElement")?;
            return ctx.invoke(insert, obj, &[a.clone(), t]);
        }
        _ => {}
    }
    let position = ctx.coerce_string(a)?.to_ascii_lowercase();
    let html = op == "insertAdjacentHTML";
    let node = if html {
        None
    } else {
        let Some(node) = id(ctx, b)? else {
            return Ok(Null);
        };
        Some(node)
    };
    let (p, reference) = match position.as_str() {
        "beforebegin" => (parent(ctx, n), Some(n)),
        "afterend" => (parent(ctx, n), next(ctx, n)),
        "afterbegin" => (Some(n), kids(ctx, n).first().copied()),
        "beforeend" => (Some(n), None),
        _ => return Err(error(ctx, "SyntaxError")),
    };
    if html && p.is_none_or(|p| ty(ctx, p) == 9) {
        return Err(error(ctx, "NoModificationAllowedError"));
    }
    let Some(p) = p else { return Ok(b.clone()) };
    let parsed = if let Some(n) = node {
        check_cycle(ctx, p, n)?;
        vec![n]
    } else {
        let temp = call(ctx, "__createElement", &[Value::str("template")])?;
        let temp_id = wrappers::node_id(ctx, &temp)
            .ok_or_else(|| ctx.make_error("TypeError", "Invalid template"))?;
        markup(ctx, temp, b)?;
        kids(ctx, temp_id)
    };
    for child in parsed {
        call(
            ctx,
            "__insertBefore",
            &[number(p), number(child), optional(reference)],
        )?;
    }
    Ok(if html { Undefined } else { b.clone() })
}
