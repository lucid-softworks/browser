//! First-stage document bindings. The realm token distinguishes otherwise
//! identical arena handles from different browsing contexts.
use super::*;
use dom::{NodeData, NodeId};
use Value::{Bool, Null, Num, Undefined};
type Js<T = Value> = Result<T, Value>;

fn metadata(ctx: &mut Ctx, id: NodeId) -> Js {
    let table = ctx
        .realm_value_for_host(&ctx.global_this(), "browser.names")
        .expect("document names");
    ctx.member_get(&table, &id.0.to_string())
}
pub(crate) fn wrap(ctx: &mut Ctx, id: NodeId) -> Js {
    let meta = metadata(ctx, id)?;
    wrappers::wrap(ctx, Undefined, &[Num(id.0 as f64), meta])
}
fn nullable(ctx: &mut Ctx, v: Option<&Value>) -> Js<Option<String>> {
    if matches!(v, None | Some(Undefined | Null)) {
        return Ok(None);
    }
    let s = text(ctx, v)?;
    Ok((!s.is_empty()).then_some(s))
}
pub(crate) fn lookup(ctx: &mut Ctx, op: &str, n: NodeId, arg: Option<&Value>) -> Js {
    let query = nullable(ctx, arg)?;
    let prefix = op == "lookupPrefix";
    let default = op == "isDefaultNamespace";
    if prefix && query.is_none() {
        return Ok(Null);
    }
    let desired = if default { None } else { query.as_deref() };
    let state = host_state(ctx);
    let mut current = {
        let doc = state.doc.borrow();
        let node = doc.get(n);
        match node.data {
            NodeData::Element(_) => Some(n),
            NodeData::Document => node
                .children
                .iter()
                .copied()
                .find(|id| matches!(doc.get(*id).data, NodeData::Element(_))),
            NodeData::DocumentType(_) | NodeData::ProcessingInstruction(_) if !prefix => None,
            _ => node.parent,
        }
    };
    let mut result = None;
    while let Some(id) = current {
        let meta = metadata(ctx, id)?;
        let mut ns = None;
        let mut local_prefix = None;
        if !matches!(meta, Undefined | Null) {
            let uri = ctx.member_get(&meta, "namespaceURI")?;
            ns = nullable(ctx, Some(&uri))?;
            let prefix = ctx.member_get(&meta, "prefix")?;
            local_prefix = nullable(ctx, Some(&prefix))?;
        }
        let doc = state.doc.borrow();
        let node = doc.get(id);
        let NodeData::Element(e) = &node.data else {
            break;
        };
        if matches!(meta, Undefined | Null) {
            ns = Some(e.namespace.as_deref().unwrap_or(HTML).to_owned());
        }
        if prefix {
            if ns == query && local_prefix.is_some() {
                result = local_prefix;
                break;
            }
            result = e.attrs.iter().find_map(|(name, v)| {
                if Some(v.as_str()) == desired {
                    name.strip_prefix("xmlns:").map(str::to_owned)
                } else {
                    None
                }
            });
            if result.is_some() {
                break;
            }
        } else {
            if matches!(desired, Some("xml" | "xmlns")) {
                result = Some(if desired == Some("xml") { XML } else { XMLNS }.to_owned());
                break;
            }
            if ns.is_some() && local_prefix.as_deref() == desired {
                result = ns;
                break;
            }
            let key = desired.map_or_else(|| "xmlns".into(), |s| format!("xmlns:{s}"));
            if let Some(v) = e.attrs.get(&key) {
                result = (!v.is_empty()).then(|| v.clone());
                break;
            }
        }
        current = node.parent;
    }
    Ok(if default {
        Bool(result == query)
    } else {
        result.map_or(Null, Value::str)
    })
}
fn children(ctx: &mut Ctx, field: &str) -> Js {
    let state = host_state(ctx);
    let ids = {
        let d = state.doc.borrow();
        let kids = &d.get(d.root()).children;
        match field {
            "childNodes" => kids.clone(),
            "firstChild" => kids.first().copied().into_iter().collect(),
            "lastChild" => kids.last().copied().into_iter().collect(),
            "doctype" => kids
                .iter()
                .copied()
                .find(|id| matches!(d.get(*id).data, NodeData::DocumentType(_)))
                .into_iter()
                .collect(),
            _ => return Ok(Null),
        }
    };
    if field != "childNodes" {
        return match ids.first() {
            Some(id) => wrap(ctx, *id),
            None => Ok(Null),
        };
    }
    let values = ids
        .into_iter()
        .map(|id| wrap(ctx, id))
        .collect::<Js<Vec<_>>>()?;
    Ok(ctx.make_array(values))
}
fn doctype(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let name = text(ctx, args.first())?;
    if !name.chars().all(valid_char) {
        return Err(exception(ctx, false));
    }
    let public_id = nullable(ctx, args.get(1))?.unwrap_or_default();
    let system_id = nullable(ctx, args.get(2))?.unwrap_or_default();
    let mut rv = NativeReturn::default();
    prim_create_document_type(
        ctx,
        NativeArgs::new(&[
            Value::str(name),
            Value::str(public_id),
            Value::str(system_id),
        ]),
        &mut rv,
    );
    wrappers::wrap(ctx, Undefined, &[rv.finish()?, Undefined])
}
fn instruction(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let target = text(ctx, args.first())?;
    if !valid_name(&target, true) {
        return Err(exception(ctx, false));
    }
    let data = text(ctx, args.get(1))?;
    if data.contains("?>") {
        return Err(exception(ctx, false));
    }
    let mut rv = NativeReturn::default();
    prim_create_processing_instruction(
        ctx,
        NativeArgs::new(&[Value::str(target), Value::str(data)]),
        &mut rv,
    );
    let pi = wrappers::wrap(ctx, Undefined, &[rv.finish()?, Undefined])?;
    let add = ctx.member_get(&ctx.global_this(), "__addPartialMethods")?;
    if add.is_callable() {
        ctx.invoke(add, Undefined, std::slice::from_ref(&pi))?;
    }
    Ok(pi)
}

pub(super) fn install(ctx: &mut Ctx, g: &Value) -> Js<()> {
    for key in ["window", "self", "parent", "top", "frames"] {
        ctx.member_set(g, key, g.clone())?;
    }
    ctx.member_set(g, "opener", Null)?;
    ctx.member_set(g, "length", Num(0.))?;
    let location = Value::Obj(ctx.new_object());
    ctx.member_set(&location, "href", Value::str(""))?;
    ctx.member_set(g, "location", location)?;
    let doc = Value::Obj(ctx.new_object());
    let token = Value::Obj(ctx.new_object());
    let names = ctx.new_object_with_proto(&Null);
    ctx.set_realm_value_for_host(g, "browser.names", names.clone());
    ctx.set_realm_value_for_host(g, "browser.nodeToken", token.clone());
    wrappers::hidden(ctx, g, "__nsMeta", names)?;
    wrappers::hidden(ctx, g, "__nodeRealmToken", token.clone())?;
    wrappers::hidden(ctx, &doc, "__nodeRealmToken", token)?;
    wrappers::hidden(ctx, &doc, "__node", Num(0.))?;
    wrappers::hidden(ctx, &doc, "nodeType", Num(9.))?;
    ctx.member_set(g, "document", doc.clone())?;
    let f = ctx.new_native_fn(
        "__wrapNode",
        1,
        Rc::new(|ctx, _, args| {
            if let Some(id) = args.first().and_then(|v| wrappers::node_id(ctx, v)) {
                wrap(ctx, id)
            } else {
                Ok(Null)
            }
        }),
    );
    wrappers::hidden(ctx, g, "__wrapNode", f)?;
    for (op, key) in [
        ("lookupNamespaceURI", "__nodeLookupNamespaceURI"),
        ("lookupPrefix", "__nodeLookupPrefix"),
        ("isDefaultNamespace", "__nodeIsDefaultNamespace"),
    ] {
        let f = ctx.new_native_fn(
            key,
            2,
            Rc::new(move |ctx, _, args| {
                let Some(n) = args.first().and_then(|v| wrappers::node_id(ctx, v)) else {
                    return Ok(Null);
                };
                lookup(ctx, op, n, args.get(1))
            }),
        );
        wrappers::hidden(ctx, g, key, f)?;
        let f = ctx.new_native_fn(
            op,
            1,
            Rc::new(move |ctx, _, args| lookup(ctx, op, NodeId(0), args.first())),
        );
        wrappers::hidden(ctx, &doc, op, f)?;
    }
    for key in [
        "doctype",
        "childNodes",
        "firstChild",
        "lastChild",
        "parentNode",
        "parentElement",
        "previousSibling",
        "nextSibling",
        "ownerDocument",
        "nodeValue",
        "textContent",
    ] {
        let get = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, _, _| children(ctx, key)),
        );
        let set = matches!(key, "textContent" | "nodeValue")
            .then(|| ctx.new_native_fn(&format!("set {key}"), 1, Rc::new(|_, _, _| Ok(Undefined))));
        ctx.define_accessor_value(&doc, key, Some(get), set, true);
    }
    let f = ctx.new_native_fn("createDocumentType", 3, Rc::new(doctype));
    wrappers::hidden(ctx, &doc, "createDocumentType", f.clone())?;
    wrappers::hidden(ctx, g, "__createDocumentTypeNode", f)?;
    let f = ctx.new_native_fn("createProcessingInstruction", 2, Rc::new(instruction));
    wrappers::hidden(ctx, &doc, "createProcessingInstruction", f)?;
    let f = ctx.new_native_fn(
        "__invalidCharacterError",
        0,
        Rc::new(|ctx, _, _| Err(exception(ctx, false))),
    );
    wrappers::hidden(ctx, g, "__invalidCharacterError", f)?;
    for (key, lowercase) in [
        ("__createElementWithNs", true),
        ("__createElementCasePreserving", false),
    ] {
        let f = ctx.new_native_fn(
            key,
            2,
            Rc::new(move |ctx, _, args| {
                let ns = nullable(ctx, args.first())?;
                let mut local = text(ctx, args.get(1))?;
                if !valid_name(&local, true) {
                    return Err(exception(ctx, false));
                }
                if lowercase && ns.as_deref() == Some(HTML) {
                    local.make_ascii_lowercase();
                }
                allocate(
                    ctx,
                    Name {
                        ns,
                        qualified: local.clone(),
                        local,
                        prefix: None,
                    },
                )
            }),
        );
        wrappers::hidden(ctx, g, key, f)?;
    }
    transfer::install(ctx, &doc)?;
    document_nodes(ctx, &doc)?;
    for (key, ns) in [("createElement", false), ("createElementNS", true)] {
        let f = ctx.new_native_fn(
            key,
            if ns { 2 } else { 1 },
            Rc::new(move |ctx, _, args| create(ctx, args, ns)),
        );
        ctx.member_set(&doc, key, f)?;
    }
    Ok(())
}
