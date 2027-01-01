//! Live properties shared by arena-backed elements. Call into the current
//! realm for operations with script-visible hooks (ranges, scripts, frames).
use super::*;

fn call(ctx: &mut Ctx, key: &str, args: &[Value]) -> Result<Value, Value> {
    let global = ctx.global_this();
    let f = if key.starts_with("__") {
        host_get(ctx, key)
    } else {
        ctx.member_get(&global, key)?
    };
    ctx.invoke(f, Value::Undefined, args)
}

pub(crate) fn connected(ctx: &mut Ctx, id: dom::NodeId) -> Result<Value, Value> {
    let state = host_state(ctx);
    let mut current = Some(id);
    // A facade getter may reparent nodes while the chain is being walked.
    let count = state.doc.borrow().len();
    for _ in 0..count {
        let Some(n) = current else { break };
        if matches!(state.doc.borrow().get(n).data, dom::NodeData::Document) {
            return Ok(Value::Bool(true));
        }
        // Lightweight frame documents attach a facade to the detached root.
        let wrapper = state
            .node_wrappers
            .borrow()
            .get(&n)
            .and_then(|v| v.upgrade());
        if let Some(obj) = wrapper {
            let frame = ctx.member_get(&obj, "__frameDoc")?;
            if frame.as_obj().is_some()
                && ctx.member_get(&frame, "nodeType")?.as_num_opt() == Some(9.)
            {
                return Ok(Value::Bool(true));
            }
        }
        current = state.doc.borrow().get(n).parent;
    }
    Ok(Value::Bool(false))
}

pub(crate) fn children(
    ctx: &mut Ctx,
    obj: Value,
    id: dom::NodeId,
    elements: bool,
) -> Result<Value, Value> {
    let key = if elements {
        "__childrenList"
    } else {
        "__childNodesList"
    };
    let state = reflection::wrapper_state(ctx, &obj)?;
    let cached = ctx.member_get(&state, key)?;
    if cached.as_obj().is_some() {
        return Ok(cached);
    }
    let resolve = ctx.new_native_fn(
        "resolveChildren",
        0,
        Rc::new(move |ctx, _, _| {
            // Release the arena borrow before wrapping children. Enrichment can run script.
            let state = host_state(ctx);
            let ids = {
                let doc = state.doc.borrow();
                doc.get(id)
                    .children
                    .iter()
                    .copied()
                    .filter(|n| !doc.get(*n).is_shadow_root)
                    .filter(|n| !elements || matches!(doc.get(*n).data, dom::NodeData::Element(_)))
                    .collect::<Vec<_>>()
            };
            let mut items = Vec::with_capacity(ids.len());
            for n in ids {
                items.push(call(ctx, "__nodeFor", &[Value::Num(n.0 as f64)])?);
            }
            Ok(ctx.make_array(items))
        }),
    );
    let list = call(
        ctx,
        if elements {
            "__makeHTMLCollection"
        } else {
            "__makeNodeList"
        },
        &[resolve, Value::Bool(true)],
    )?;
    ctx.member_set(&state, key, list.clone())?;
    Ok(list)
}

#[derive(Clone, Copy)]
pub(crate) enum Interface {
    Node,
    Element,
    CharacterData,
}

pub(super) fn install(ctx: &Ctx, proto: &Value, interface: Interface) {
    let properties: &[&str] = match interface {
        Interface::Node => &["ownerDocument", "baseURI", "isConnected", "nodeValue"],
        Interface::CharacterData => &["data", "length"],
        Interface::Element => &[
            "id",
            "className",
            "innerHTML",
            "outerHTML",
            "innerText",
            "outerText",
            "children",
        ],
    };
    let realm = HandleRealm::current(ctx);
    for &name in properties {
        let get = ctx.new_native_fn(
            &format!("get {name}"),
            0,
            Rc::new(move |ctx, obj, _| {
                if name == "data" {
                    if let Some(index) = realm.index(ctx, &obj, NODE_HANDLE) {
                        let id = dom::NodeId(index as usize);
                        let state = host_state(ctx);
                        let doc = state.doc.borrow();
                        if let dom::NodeData::Text(data) | dom::NodeData::Comment(data) =
                            &doc.get(id).data
                        {
                            return Ok(primitives::js_str(ctx, data));
                        }
                    }
                }
                let number = ctx.member_get(&obj, "__node")?;
                let id = wrappers::node_id(ctx, &number)
                    .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))?;
                if matches!(interface, Interface::CharacterData)
                    && !matches!(
                        node_type(&host_state(ctx).doc.borrow().get(id).data),
                        3 | 4 | 7 | 8
                    )
                {
                    return Err(ctx.make_error("TypeError", "Expected CharacterData"));
                }
                if matches!(interface, Interface::Element)
                    && !matches!(
                        host_state(ctx).doc.borrow().get(id).data,
                        dom::NodeData::Element(_)
                    )
                {
                    return Err(ctx.make_error("TypeError", "Illegal invocation"));
                }
                match name {
                    "ownerDocument" => {
                        let global = ctx.global_this();
                        let resolve = host_get(ctx, "__ownerDocumentOf");
                        if resolve.is_callable() {
                            ctx.invoke(resolve, Value::Undefined, &[obj])
                        } else {
                            ctx.member_get(&global, "document")
                        }
                    }
                    "baseURI" => {
                        let mut owner = ctx.member_get(&obj, "ownerDocument")?;
                        if owner.as_obj().is_none() {
                            owner = ctx.member_get(&ctx.global_this(), "document")?;
                        }
                        let uri = ctx.member_get(&owner, "baseURI")?;
                        Ok(if matches!(uri, Value::Null | Value::Undefined) {
                            Value::str("about:blank")
                        } else {
                            Value::from_string(ctx.coerce_string(&uri)?.to_string())
                        })
                    }
                    "isConnected" => connected(ctx, id),
                    "children" => children(ctx, obj, id, true),
                    "data" => call(ctx, "__textContent", &[number]),
                    "length" => {
                        let text = call(ctx, "__textContent", &[number])?;
                        ctx.member_get(&text, "length")
                    }
                    "nodeValue"
                        if matches!(
                            node_type(&host_state(ctx).doc.borrow().get(id).data),
                            3 | 4 | 7 | 8
                        ) =>
                    {
                        call(ctx, "__textContent", &[number])
                    }
                    "nodeValue" => Ok(Value::Null),
                    "id" | "className" => {
                        let field = if name == "id" { "id" } else { "class" };
                        let val = call(ctx, "__getAttr", &[number, Value::str(field)])?;
                        Ok(if matches!(val, Value::Null | Value::Undefined) {
                            Value::str("")
                        } else {
                            val
                        })
                    }
                    "innerHTML" => call(ctx, "__innerHTML", &[number]),
                    "outerHTML" => {
                        let owner = ctx.member_get(&obj, "ownerDocument")?;
                        if owner.as_obj().is_some()
                            && matches!(ctx.member_get(&owner, "__xmlDoc")?, Value::Bool(true))
                        {
                            environment::xml::serialize(ctx, &obj)
                        } else {
                            call(ctx, "__outerHTML", &[number])
                        }
                    }
                    _ => call(ctx, "__innerText", &[number]),
                }
            }),
        );
        let set = matches!(
            name,
            "id" | "className" | "innerHTML" | "innerText" | "outerText" | "nodeValue" | "data"
        )
        .then(|| {
            ctx.new_native_fn(
                &format!("set {name}"),
                1,
                Rc::new(move |ctx, obj, args| {
                    let n = ctx.member_get(&obj, "__node")?;
                    let id = wrappers::node_id(ctx, &n)
                        .ok_or_else(|| ctx.make_error("TypeError", "Illegal invocation"))?;
                    let kind = node_type(&host_state(ctx).doc.borrow().get(id).data);
                    if (name == "data" && !matches!(kind, 3 | 4 | 7 | 8))
                        || (name == "innerHTML" && !matches!(kind, 1 | 11))
                    {
                        return Err(ctx.make_error("TypeError", "Illegal invocation"));
                    }
                    let arg = args.first().unwrap_or(&Value::Undefined);
                    if matches!(name, "id" | "className") {
                        let field = if name == "id" { "id" } else { "class" };
                        let text = ctx.coerce_string(arg)?;
                        style_query::set_dom_attribute(
                            &host_state(ctx),
                            id,
                            field.into(),
                            primitives::decode_lumen_string(&text),
                        );
                        return Ok(Value::Undefined);
                    }
                    let empty = match name {
                        "innerHTML" | "nodeValue" => matches!(arg, Value::Null | Value::Undefined),
                        "data" | "innerText" | "outerText" => matches!(arg, Value::Null),
                        _ => false,
                    };
                    let value = if empty {
                        Value::str("")
                    } else {
                        Value::from_string(ctx.coerce_string(arg)?.to_string())
                    };
                    match name {
                        "innerHTML" => {
                            call(ctx, "__setInnerHTML", &[n.clone(), value])?;
                            let hook = host_get(ctx, "__scriptMarkInert");
                            if hook.is_callable() {
                                ctx.invoke(hook, Value::Undefined, std::slice::from_ref(&n))?;
                            }
                            if let Some(id) = crate::wrappers::node_id(ctx, &n) {
                                crate::environment::custom::upgrade_builtins(ctx, id)?;
                                if connected(ctx, id)?.boolean_value(ctx) {
                                    call(ctx, "__frameOnInsert", &[n])?;
                                }
                            }
                        }
                        "outerText" => {
                            if !call(ctx, "__setOuterText", &[n, value])?.boolean_value(ctx) {
                                let ctor = ctx.member_get(&ctx.global_this(), "DOMException")?;
                                return Err(ctx.construct_value(
                                    ctor,
                                    &[
                                        Value::str("The object can not be modified."),
                                        Value::str("NoModificationAllowedError"),
                                    ],
                                )?);
                            }
                        }
                        "innerText" => {
                            call(ctx, "__setInnerText", &[n, value])?;
                        }
                        _ => {
                            if name == "data"
                                || matches!(
                                    node_type(&host_state(ctx).doc.borrow().get(id).data),
                                    3 | 4 | 7 | 8
                                )
                            {
                                mutations::character::replace(ctx, id, 0, usize::MAX, value)?;
                            } else {
                                call(ctx, "__setTextContent", &[n, value])?;
                            }
                        }
                    }
                    Ok(Value::Undefined)
                }),
            )
        });
        ctx.define_accessor_value(proto, name, Some(get), set, true);
    }
}
