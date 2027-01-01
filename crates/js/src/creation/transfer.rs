//! Document-stream writes and cross-realm node transfer. A foreign wrapper's
//! numeric node ID is valid only in its original arena.
use super::*;
use Value::{Bool, Null, Num, Undefined};
type Js = Result<Value, Value>;
fn call(ctx: &mut Ctx, obj: &Value, key: &str, args: &[Value]) -> Js {
    let f = ctx.member_get(obj, key)?;
    ctx.invoke(f, obj.clone(), args)
}
fn global(ctx: &mut Ctx, key: &str, args: &[Value]) -> Js {
    if key.starts_with("__") {
        let f = host_get(ctx, key);
        return ctx.invoke(f, Value::Undefined, args);
    }
    call(ctx, &ctx.global_this(), key, args)
}
fn doc(ctx: &mut Ctx) -> Js {
    ctx.member_get(&ctx.global_this(), "document")
}
fn stream(ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
    let document = doc(ctx)?;
    if op == "close" {
        ctx.set_realm_value_for_host(&ctx.global_this(), "document.streamStart", Bool(false));
        return Ok(Undefined);
    }
    if op == "open" {
        let doctype = ctx.member_get(&document, "doctype")?;
        if doctype.boolean_value(ctx) {
            call(ctx, &document, "removeChild", &[doctype])?;
        }
        ctx.set_realm_value_for_host(&ctx.global_this(), "document.streamStart", Bool(true));
        let el = ctx.member_get(&document, "documentElement")?;
        if el.boolean_value(ctx) {
            loop {
                let node = ctx.member_get(&el, "firstChild")?;
                if !node.boolean_value(ctx) {
                    break;
                }
                call(ctx, &el, "removeChild", &[node])?;
            }
            for key in ["head", "body"] {
                let child = call(ctx, &document, "createElement", &[Value::str(key)])?;
                call(ctx, &el, "appendChild", &[child])?;
            }
        }
        return Ok(document);
    }
    if op == "writeln" {
        let mut a = args.to_vec();
        a.push(Value::str("\n"));
        return call(ctx, &document, "write", &a);
    }
    let mut html = String::new();
    for v in args {
        html.push_str(&ctx.coerce_string(v)?);
    }
    let g = ctx.global_this();
    // The first write after open starts a document, not a body fragment.
    if !html.is_empty()
        && matches!(
            ctx.realm_value_for_host(&g, "document.streamStart"),
            Some(Bool(true))
        )
    {
        ctx.set_realm_value_for_host(&g, "document.streamStart", Bool(false));
        let root = ctx.member_get(&document, "documentElement")?;
        let parsed = html::parse(&html);
        for &id in &parsed.get(parsed.root()).children {
            if let dom::NodeData::DocumentType(d) = &parsed.get(id).data {
                let ty = call(
                    ctx,
                    &document,
                    "createDocumentType",
                    &[
                        Value::str(&d.name),
                        Value::str(&d.public_id),
                        Value::str(&d.system_id),
                    ],
                )?;
                call(ctx, &document, "insertBefore", &[ty, root.clone()])?;
            }
        }
        ctx.member_set(&root, "innerHTML", Value::str(html))?;
        return Ok(Undefined);
    }
    let insertion = host_get(ctx, "__scriptInsertionPoint");
    let point = if insertion.is_callable() {
        ctx.invoke(insertion, g.clone(), &[])?
    } else {
        Null
    };
    let (target, before) = if point.boolean_value(ctx) {
        (
            ctx.member_get(&point, "parent")?,
            ctx.member_get(&point, "before")?,
        )
    } else {
        let mut el = ctx.member_get(&document, "body")?;
        if !el.boolean_value(ctx) {
            el = ctx.member_get(&document, "documentElement")?;
        }
        (el, Null)
    };
    if !target.boolean_value(ctx) {
        return Ok(Undefined);
    }
    let tmp = call(ctx, &document, "createElement", &[Value::str("div")])?;
    ctx.member_set(&tmp, "innerHTML", Value::str(html))?;
    let id = ctx.member_get(&tmp, "__node")?;
    let allow = host_get(ctx, "__scriptAllowWritten");
    if allow.is_callable() {
        ctx.invoke(allow, g, std::slice::from_ref(&id))?;
    }
    if let Some(id) = wrappers::node_id(ctx, &id) {
        let children = host_state(ctx).doc.borrow().get(id).children.clone();
        for n in children {
            let child = document::wrap(ctx, n)?;
            call(ctx, &target, "insertBefore", &[child, before.clone()])?;
        }
    }
    Ok(Undefined)
}
fn unsupported(ctx: &mut Ctx) -> Js {
    let ctor = ctx.member_get(&ctx.global_this(), "DOMException")?;
    Err(ctx.construct_value(
        ctor,
        &[
            Value::str("The node type is not supported."),
            Value::str("NotSupportedError"),
        ],
    )?)
}
fn foreign(ctx: &mut Ctx, node: &Value) -> Result<bool, Value> {
    if !node.boolean_value(ctx) {
        return Ok(false);
    }
    let token = ctx.member_get(node, "__nodeRealmToken")?;
    let local = ctx
        .realm_value_for_host(&ctx.global_this(), "browser.nodeToken")
        .unwrap();
    Ok(token.boolean_value(ctx) && !ctx.values_strict_equal(&token, &local))
}
fn fallback(ctx: &mut Ctx, obj: &Value, key: &str, default: &str) -> Js {
    let v = ctx.member_get(obj, key)?;
    Ok(if v.boolean_value(ctx) {
        v
    } else {
        Value::str(default)
    })
}
fn copy_one(ctx: &mut Ctx, doc: &Value, src: &Value, deep: bool) -> Result<(Value, bool), Value> {
    let Some(kind) = ctx.member_get(src, "nodeType")?.as_num_opt() else {
        return Err(ctx.make_error("TypeError", "Expected a Node"));
    };
    let dest = match kind as u32 {
        1 => {
            let mut local = ctx.member_get(src, "localName")?;
            if !local.boolean_value(ctx) {
                local = ctx.member_get(src, "nodeName")?;
            }
            if !local.boolean_value(ctx) {
                local = fallback(ctx, src, "tagName", "div")?;
            }
            let prefix = ctx.member_get(src, "prefix")?;
            if prefix.boolean_value(ctx) {
                local = Value::str(format!(
                    "{}:{}",
                    ctx.coerce_string(&prefix)?,
                    ctx.coerce_string(&local)?
                ));
            }
            let ns = ctx.member_get(src, "namespaceURI")?;
            let el = call(ctx, doc, "createElementNS", &[ns, local])?;
            let attrs = ctx.member_get(src, "attributes")?;
            if attrs.boolean_value(ctx) {
                let count = ctx
                    .member_get(&attrs, "length")?
                    .as_num_opt()
                    .unwrap_or_default() as usize;
                let item = ctx.member_get(&attrs, "item")?;
                for i in 0..count {
                    let attr = if item.is_callable() {
                        ctx.invoke(item.clone(), attrs.clone(), &[Num(i as f64)])?
                    } else {
                        ctx.member_get(&attrs, &i.to_string())?
                    };
                    if !attr.boolean_value(ctx) {
                        continue;
                    }
                    let ns = ctx.member_get(&attr, "namespaceURI")?;
                    let key = ctx.member_get(&attr, "name")?;
                    let v = ctx.member_get(&attr, "value")?;
                    if matches!(ns, Null | Undefined) {
                        call(ctx, &el, "setAttribute", &[key, v])?;
                    } else {
                        call(ctx, &el, "setAttributeNS", &[ns, key, v])?;
                    }
                }
            }
            if deep {
                let html = ctx.member_get(src, "innerHTML")?;
                if matches!(html, Value::Str(_)) {
                    ctx.member_set(&el, "innerHTML", html)?;
                    return Ok((el, false));
                }
            }
            el
        }
        3 | 8 => {
            let data = fallback(ctx, src, "data", "")?;
            call(
                ctx,
                doc,
                if kind == 3. {
                    "createTextNode"
                } else {
                    "createComment"
                },
                &[data],
            )?
        }
        11 => call(ctx, doc, "createDocumentFragment", &[])?,
        10 => {
            let imp = ctx.member_get(doc, "implementation")?;
            let name = fallback(ctx, src, "name", "html")?;
            let public = fallback(ctx, src, "publicId", "")?;
            let system = fallback(ctx, src, "systemId", "")?;
            call(ctx, &imp, "createDocumentType", &[name, public, system])?
        }
        7 => {
            let mut target = ctx.member_get(src, "target")?;
            if !target.boolean_value(ctx) {
                target = ctx.member_get(src, "nodeName")?;
            }
            let data = fallback(ctx, src, "data", "")?;
            call(ctx, doc, "createProcessingInstruction", &[target, data])?
        }
        _ => return unsupported(ctx).map(|v| (v, false)),
    };
    Ok((dest, deep && matches!(kind as u32, 1 | 11)))
}
fn import_foreign(ctx: &mut Ctx, node: &Value, deep: bool) -> Js {
    let doc = doc(ctx)?;
    let (copy, recurse) = copy_one(ctx, &doc, node, deep)?;
    if recurse {
        let mut stack = vec![(ctx.member_get(node, "firstChild")?, copy.clone())];
        while let Some((child, dest)) = stack.pop() {
            if !child.boolean_value(ctx) {
                continue;
            }
            let next = ctx.member_get(&child, "nextSibling")?;
            let (item, more) = copy_one(ctx, &doc, &child, true)?;
            call(ctx, &dest, "appendChild", std::slice::from_ref(&item))?;
            stack.push((next, dest));
            if more {
                stack.push((ctx.member_get(&child, "firstChild")?, item));
            }
        }
    }
    Ok(copy)
}
pub(crate) fn coerce_node(ctx: &mut Ctx, node: &Value) -> Js {
    if foreign(ctx, node)? {
        import_foreign(ctx, node, true)
    } else {
        Ok(node.clone())
    }
}
fn transfer(ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
    let node = args.first().unwrap_or(&Undefined);
    if op == "adoptNode" {
        if matches!(node, Null | Undefined) {
            return Ok(node.clone());
        }
        if ctx.member_get(node, "nodeType")?.as_num_opt() == Some(9.) {
            return unsupported(ctx);
        }
        let v = ctx.member_get(node, "__node")?;
        if let Some(n) = wrappers::node_id(ctx, &v) {
            // A template fragment shares its arena children with the template.
            // Adoption changes their document without upgrading the source.
            let state = host_state(ctx);
            if matches!(
                state.doc.borrow().get(n).data,
                dom::NodeData::DocumentFragment
            ) {
                if let Some(&template) = state.template_pairs.borrow().get(&n) {
                    state
                        .adopted_template_contents
                        .borrow_mut()
                        .insert(template);
                }
            }
            let parent = state.doc.borrow().get(n).parent;
            if let Some(p) = parent {
                global(ctx, "__removeChild", &[Num(p.0 as f64), v])?;
            }
        }
        return Ok(node.clone());
    }
    if op == "__coerceNodeForRealm" {
        return coerce_node(ctx, node);
    }
    let deep = args.get(1).is_some_and(|v| v.boolean_value(ctx));
    if op == "__importForeignNode" {
        return import_foreign(ctx, node, deep);
    }
    if node.as_obj().is_some() && ctx.member_get(node, "nodeType")?.as_num_opt() == Some(2.) {
        let mut fields = Vec::new();
        for key in ["namespaceURI", "prefix", "localName", "name", "value"] {
            fields.push(ctx.member_get(node, key)?);
        }
        return global(ctx, "__makeAttrNode", &fields);
    }
    let copy = if foreign(ctx, node)? {
        import_foreign(ctx, node, deep)?
    } else {
        if matches!(node, Null | Undefined) {
            return Ok(node.clone());
        }
        let clone = ctx.member_get(node, "cloneNode")?;
        if !clone.is_callable() {
            return Ok(node.clone());
        }
        ctx.invoke(clone, node.clone(), &[Bool(deep)])?
    };
    let hook = host_get(ctx, "__ceOnImport");
    if copy.boolean_value(ctx) && hook.is_callable() {
        let n = ctx.member_get(&copy, "__node")?;
        ctx.invoke(hook, ctx.global_this(), &[n])?;
    }
    Ok(copy)
}
pub(super) fn install(ctx: &mut Ctx, doc: &Value) -> Result<(), Value> {
    for op in ["open", "close", "write", "writeln"] {
        let f = ctx.new_native_fn(op, 0, Rc::new(move |ctx, _, args| stream(ctx, op, args)));
        wrappers::hidden(ctx, doc, op, f)?;
    }
    let g = ctx.global_this();
    for (op, n, target) in [
        ("adoptNode", 1, doc),
        ("importNode", 2, doc),
        ("__importForeignNode", 2, &g),
        ("__coerceNodeForRealm", 1, &g),
    ] {
        let f = ctx.new_native_fn(op, n, Rc::new(move |ctx, _, args| transfer(ctx, op, args)));
        if op.starts_with("__") {
            set_host_value(ctx, op, f)?;
        } else {
            wrappers::hidden(ctx, target, op, f)?;
        }
    }
    for op in ["__getAttr", "__setAttr", "__removeAttr"] {
        let f = ctx.new_native_fn(
            op,
            if op == "__setAttr" { 3 } else { 2 },
            Rc::new(move |ctx, _, args| {
                let mut a = vec![
                    args.first().cloned().unwrap_or(Undefined),
                    Value::str(text(ctx, args.get(1))?),
                ];
                if op == "__setAttr" {
                    a.push(match args.get(2) {
                        None | Some(Null | Undefined) => Value::str(""),
                        v => Value::str(text(ctx, v)?),
                    });
                }
                let result = global(ctx, op, &a)?;
                Ok(if op == "__getAttr" { result } else { Undefined })
            }),
        );
        wrappers::hidden(ctx, doc, op, f)?;
    }
    Ok(())
}
