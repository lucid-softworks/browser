//! Shared Node methods use canonical arena handles even when a page replaces
//! a wrapper's prototype or shadows the public parentNode accessor.
use super::*;
mod instruction;
use creation::document::wrap;
use dom::{NodeData, NodeId};
fn illegal(ctx: &mut Ctx) -> Value {
    ctx.make_error("TypeError", "Expected a Node")
}
pub(super) fn check(ctx: &mut Ctx, node: &Value) -> Js<Option<NodeId>> {
    if let Some(id) = native_node(ctx, node) {
        return Ok(Some(id));
    }
    if node.as_obj().is_none() {
        return Err(illegal(ctx));
    }
    let value = ctx.member_get(node, "__node")?;
    if let Some(id) = wrappers::node_id(ctx, &value) {
        let cached = host_state(ctx)
            .node_wrappers
            .borrow()
            .get(&id)
            .and_then(|w| w.upgrade())
            .unwrap_or(Undefined);
        if ctx.values_strict_equal(&cached, node) {
            return Ok(Some(id));
        }
    } else {
        let ctor = global(ctx, "Node")?;
        if ctx.instance_of_value(node, &ctor)? {
            return Ok(None);
        }
    }
    Err(illegal(ctx))
}
fn identity(ctx: &mut Ctx, obj: Value, key: &str) -> Js {
    let Some(id) = check(ctx, &obj)? else {
        // Attr and detached document facades store their identity as data.
        let desc = collections::reflect(ctx, "getOwnPropertyDescriptor", &[obj, Value::str(key)])?;
        if desc.as_obj().is_some() {
            return ctx.member_get(&desc, "value");
        }
        return Err(illegal(ctx));
    };
    // Read the arena directly so a page's own nodeName or nodeType
    // property cannot change the result of a borrowed prototype getter.
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    let data = &doc.get(id).data;
    if key == "nodeType" {
        return Ok(Num(node_type(data).into()));
    }
    let name = wrappers::arena_name(ctx, data);
    if matches!(data, NodeData::Element(_)) {
        drop(doc);
        let meta = creation::document::metadata(ctx, id)?;
        if meta.as_obj().is_some() {
            return wrappers::qualified_name(ctx, &meta);
        }
    }
    Ok(name)
}
fn content(ctx: &mut Ctx, obj: Value, set: bool, args: &[Value]) -> Js {
    let checked = check(ctx, &obj)?;
    if !set {
        if let Some(id) = checked {
            let state = host_state(ctx);
            let doc = state.doc.borrow();
            if matches!(doc.get(id).data, NodeData::Element(_) | NodeData::Text(_)) {
                // Avoid constructing a temporary concatenation for character
                // data and elements containing just one text node.
                let node = doc.get(id);
                let source = match node.children.as_slice() {
                    [only] if !doc.get(*only).is_shadow_root => doc.get(*only),
                    _ => node,
                };
                if let NodeData::Text(text) = &source.data {
                    return Ok(primitives::js_str(ctx, text));
                }
                return Ok(primitives::js_str(
                    ctx,
                    &crate::dom_helpers::text_content(&doc, id),
                ));
            }
        }
    }
    let kind = number(ctx, &obj, "nodeType")? as i32;
    if matches!(kind, 9 | 10) {
        return Ok(if set { Undefined } else { Null });
    }
    let source = ctx.member_get(&obj, "__templateSource")?;
    let id = if matches!(source, Undefined) {
        ctx.member_get(&obj, "__node")?
    } else {
        source
    };
    if !set {
        return if kind == 2 {
            ctx.member_get(&obj, "value")
        } else {
            call(ctx, "__textContent", &[id])
        };
    }
    let input = arg(args, 0);
    let text = if matches!(input, Undefined | Null) {
        Value::str("")
    } else {
        Value::str(ctx.coerce_string(input)?)
    };
    if kind == 2 {
        ctx.member_set(&obj, "value", text)?;
    } else if matches!(kind, 3 | 4 | 7 | 8) {
        let node = wrappers::node_id(ctx, &id).ok_or_else(|| illegal(ctx))?;
        mutations::character::replace(ctx, node, 0, usize::MAX, text)?;
    } else {
        call(ctx, "__setTextContent", &[id, text])?;
    }
    Ok(Undefined)
}
fn parent(ctx: &mut Ctx, id: NodeId, composed: bool) -> Js<Option<NodeId>> {
    if !composed {
        let shadow = global(ctx, "__shadowRootIds")?;
        if shadow.as_obj().is_some() && flag(ctx, &shadow, &id.0.to_string())? {
            return Ok(None);
        }
    }
    let state = host_state(ctx);
    let Some(p) = state.doc.borrow().get(id).parent else {
        return Ok(None);
    };
    if matches!(&state.doc.borrow().get(p).data,NodeData::Element(e) if e.tag=="template") {
        let tpl = wrap(ctx, p)?;
        let frag = ctx.member_get(&tpl, "content")?;
        if frag.as_obj().is_some() {
            let v = ctx.member_get(&frag, "__node")?;
            return Ok(wrappers::node_id(ctx, &v));
        }
    }
    Ok(Some(p))
}
fn method(ctx: &mut Ctx, obj: Value, op: &'static str, args: &[Value]) -> Js {
    if op == "hasChildNodes" {
        let list = ctx.member_get(&obj, "childNodes")?;
        return Ok(Bool(list.as_obj().is_some() && flag(ctx, &list, "length")?));
    }
    let id = check(ctx, &obj)?;
    let v = arg(args, 0);
    let count = host_state(ctx).doc.borrow().len();
    if op == "contains" {
        if args.is_empty() {
            return Err(illegal(ctx));
        }
        if matches!(v, Null | Undefined) {
            return Ok(Bool(false));
        }
        if ctx.values_strict_equal(&obj, v) {
            return Ok(Bool(true));
        }
        let mut cur = check(ctx, v)?;
        for _ in 0..count {
            let Some(n) = cur else { break };
            if id == cur {
                return Ok(Bool(true));
            }
            cur = parent(ctx, n, false)?;
        }
        return Ok(Bool(false));
    }
    let Some(mut id) = id else { return Ok(obj) };
    let composed = v.boolean_value(ctx) && flag(ctx, v, "composed")?;
    for _ in 0..count {
        let Some(p) = parent(ctx, id, composed)? else {
            break;
        };
        id = p;
    }
    wrap(ctx, id)
}
fn navigation(ctx: &mut Ctx, proto: &Value, interface: &str) {
    use crate::navigation::{related, Relation::*};
    let names = match interface {
        "DocumentFragment" => "firstElementChild lastElementChild childElementCount",
        "Element" => "tagName children firstElementChild lastElementChild childElementCount nextElementSibling previousElementSibling localName namespaceURI prefix",
        _ => "firstChild lastChild nextSibling previousSibling parentNode parentElement childNodes nextElementSibling previousElementSibling",
    };
    let element = interface == "Element";
    let realm = HandleRealm::current(ctx);
    for key in names.split_whitespace() {
        let get = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, obj, _| {
                let id = match realm.index(ctx, &obj, NODE_HANDLE) {
                    Some(index) => NodeId(index as usize),
                    None => {
                        let id = check(ctx, &obj)?.ok_or_else(|| illegal(ctx))?;
                        if matches!(
                            key,
                            "childNodes"
                                | "firstChild"
                                | "lastChild"
                                | "firstElementChild"
                                | "lastElementChild"
                                | "childElementCount"
                        ) && matches!(
                            host_state(ctx).doc.borrow().get(id).data,
                            NodeData::DocumentFragment
                        ) {
                            let source = ctx.member_get(&obj, "__templateSource")?;
                            wrappers::node_id(ctx, &source).unwrap_or(id)
                        } else {
                            id
                        }
                    }
                };
                let state = host_state(ctx);
                let doc = state.doc.borrow();
                let node = doc.get(id);
                if element && !matches!(node.data, NodeData::Element(_)) {
                    return Err(illegal(ctx));
                }
                let (relation, elements) = match key {
                    "parentNode" => (Parent, false),
                    "parentElement" => (Parent, true),
                    "firstChild" => (Child(false), false),
                    "lastChild" => (Child(true), false),
                    "nextSibling" => (Sibling(false), false),
                    "previousSibling" => (Sibling(true), false),
                    "firstElementChild" => (Child(false), true),
                    "lastElementChild" => (Child(true), true),
                    "nextElementSibling" => (Sibling(false), true),
                    "previousElementSibling" => (Sibling(true), true),
                    "childElementCount" => {
                        return Ok(Num(node
                            .children
                            .iter()
                            .filter(|&&id| {
                                !doc.get(id).is_shadow_root
                                    && matches!(doc.get(id).data, NodeData::Element(_))
                            })
                            .count() as f64))
                    }
                    "tagName" => {
                        drop(doc);
                        return identity(ctx, obj, "nodeName");
                    }
                    "localName" | "namespaceURI" | "prefix" => {
                        let NodeData::Element(e) = &node.data else {
                            return Ok(Null);
                        };
                        return Ok(match key {
                            "localName" => primitives::js_str(ctx, html::element_local_name(e)),
                            "namespaceURI" => Value::str(
                                e.namespace
                                    .as_deref()
                                    .unwrap_or("http://www.w3.org/1999/xhtml"),
                            ),
                            _ => Null,
                        });
                    }
                    _ => {
                        drop(doc);
                        return node_properties::children(ctx, obj, id, key == "children");
                    }
                };
                let target = related(&doc, id, relation, elements);
                drop(doc);
                let Some(target) = target else {
                    return Ok(Null);
                };
                creation::document::wrap_in(ctx, &state, target)
            }),
        );
        ctx.define_accessor_value(proto, key, Some(get), None, true);
    }
}
pub(super) fn by_id(ctx: &mut Ctx, obj: Value, args: &[Value]) -> Js {
    let source = ctx.member_get(&obj, "__templateSource")?;
    let raw = if matches!(source, Undefined) {
        ctx.member_get(&obj, "__node")?
    } else {
        source
    };
    let name = Value::str(ctx.coerce_string(arg(args, 0))?);
    let found = call(ctx, "__findElementByIdWithin", &[raw, name])?;
    match wrappers::node_id(ctx, &found) {
        Some(id) => wrap(ctx, id),
        None => Ok(Null),
    }
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let equal = ctx.new_native_fn("__nodesEqual", 2, Rc::new(equal));
    set_host_value(ctx, "__nodesEqual", equal)?;
    let api = wrappers::Interfaces::new(ctx)?;
    api.install(ctx, "EventTarget", None, false)?;
    api.install(ctx, "Node", Some("EventTarget"), false)?;
    api.constants(
        ctx,
        "Node",
        &[
            ("ELEMENT_NODE", 1),
            ("ATTRIBUTE_NODE", 2),
            ("TEXT_NODE", 3),
            ("CDATA_SECTION_NODE", 4),
            ("ENTITY_REFERENCE_NODE", 5),
            ("ENTITY_NODE", 6),
            ("PROCESSING_INSTRUCTION_NODE", 7),
            ("COMMENT_NODE", 8),
            ("DOCUMENT_NODE", 9),
            ("DOCUMENT_TYPE_NODE", 10),
            ("DOCUMENT_FRAGMENT_NODE", 11),
            ("NOTATION_NODE", 12),
            ("DOCUMENT_POSITION_DISCONNECTED", 1),
            ("DOCUMENT_POSITION_PRECEDING", 2),
            ("DOCUMENT_POSITION_FOLLOWING", 4),
            ("DOCUMENT_POSITION_CONTAINS", 8),
            ("DOCUMENT_POSITION_CONTAINED_BY", 16),
            ("DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC", 32),
        ],
    )?;
    let node = prototype(ctx, "Node")?;
    for key in ["nodeName", "nodeType"] {
        let get = ctx.new_native_fn(
            &format!("get {key}"),
            0,
            Rc::new(move |ctx, obj, _| identity(ctx, obj, key)),
        );
        ctx.define_accessor_value(&node, key, Some(get), None, true);
    }
    let get = ctx.new_native_fn(
        "get textContent",
        0,
        Rc::new(|ctx, o, args| content(ctx, o, false, args)),
    );
    let set = ctx.new_native_fn(
        "set textContent",
        1,
        Rc::new(|ctx, o, args| content(ctx, o, true, args)),
    );
    ctx.define_accessor_value(&node, "textContent", Some(get), Some(set), true);
    node_properties::install(ctx, &node, node_properties::Interface::Node);
    navigation(ctx, &node, "Node");
    for (k, n) in [("contains", 1), ("getRootNode", 0), ("hasChildNodes", 0)] {
        let f = ctx.new_native_fn(
            k,
            n,
            Rc::new(move |ctx, obj, args| method(ctx, obj, k, args)),
        );
        hidden(ctx, &node, k, f)?;
    }
    api.install(ctx, "CharacterData", Some("Node"), false)?;
    for (name, key) in [("Text", "__createText"), ("Comment", "__createComment")] {
        let ctor = ctx.new_native_fn(
            name,
            1,
            Rc::new(move |ctx, _, args| {
                let v = arg(args, 0);
                let text = if matches!(v, Undefined) {
                    Value::str("")
                } else {
                    Value::str(ctx.coerce_string(v)?)
                };
                let id = call(ctx, key, &[text])?;
                call(ctx, "__nodeFor", &[id])
            }),
        );
        let proto = Value::Obj(ctx.new_object());
        ctx.set_constructor_prototype(&ctor, &proto);
        hidden(ctx, &g, name, ctor)?;
        api.install(ctx, name, Some("CharacterData"), false)?;
    }
    let fragment = ctx.new_native_fn(
        "DocumentFragment",
        0,
        Rc::new(|ctx, _, _| {
            if !ctx.is_constructing() {
                return Err(ctx.make_error("TypeError", "Expected new DocumentFragment()"));
            }
            let id = call(ctx, "__createDocumentFragment", &[])?;
            call(ctx, "__nodeFor", &[id])
        }),
    );
    let proto = Value::Obj(ctx.new_object());
    ctx.set_constructor_prototype(&fragment, &proto);
    hidden(ctx, &g, "DocumentFragment", fragment)?;
    for (name, parent) in [
        ("CDATASection", "Text"),
        ("ProcessingInstruction", "CharacterData"),
        ("DocumentFragment", "Node"),
        ("ShadowRoot", "DocumentFragment"),
        ("DocumentType", "Node"),
        ("Attr", "Node"),
        ("Element", "Node"),
    ] {
        api.install(ctx, name, Some(parent), false)?;
    }
    let character = prototype(ctx, "CharacterData")?;
    node_properties::install(ctx, &character, node_properties::Interface::CharacterData);
    let doctype = prototype(ctx, "DocumentType")?;
    for name in ["name", "publicId", "systemId"] {
        let get = ctx.new_native_fn(
            &format!("get {name}"),
            0,
            Rc::new(move |ctx, obj, _| {
                let id = check(ctx, &obj)?.ok_or_else(|| illegal(ctx))?;
                let state = host_state(ctx);
                let doc = state.doc.borrow();
                let NodeData::DocumentType(dt) = &doc.get(id).data else {
                    return Err(illegal(ctx));
                };
                Ok(js_str(
                    ctx,
                    match name {
                        "name" => &dt.name,
                        "publicId" => &dt.public_id,
                        _ => &dt.system_id,
                    },
                ))
            }),
        );
        ctx.define_accessor_value(&doctype, name, Some(get), None, true);
    }
    instruction::install(ctx)?;
    let frag = prototype(ctx, "DocumentFragment")?;
    navigation(ctx, &frag, "DocumentFragment");
    let children = ctx.new_native_fn(
        "get children",
        0,
        Rc::new(|ctx, obj, _| {
            let id = check(ctx, &obj)?.ok_or_else(|| illegal(ctx))?;
            let source = ctx.member_get(&obj, "__templateSource")?;
            let source = wrappers::node_id(ctx, &source).unwrap_or(id);
            node_properties::children(ctx, obj, source, true)
        }),
    );
    ctx.define_accessor_value(&frag, "children", Some(children), None, true);
    let f = ctx.new_native_fn("getElementById", 1, Rc::new(by_id));
    hidden(ctx, &frag, "getElementById", f)?;
    let element = prototype(ctx, "Element")?;
    navigation(ctx, &element, "Element");
    Ok(())
}

// Use a work list for deep trees and compare attribute sets independently of
// their insertion order. XML documents and the main arena use the same path.
fn equal(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let mut work = vec![(arg(args, 0).clone(), arg(args, 1).clone())];
    let mut visited = std::collections::HashSet::new();
    while let Some((a, b)) = work.pop() {
        if ctx.values_strict_equal(&a, &b) {
            continue;
        }
        if a.as_obj().is_none() || b.as_obj().is_none() {
            return Ok(Bool(false));
        }
        if !visited.insert((ctx.object_addr(&a), ctx.object_addr(&b))) {
            continue;
        }
        let ty = number(ctx, &a, "nodeType")?;
        if ty != number(ctx, &b, "nodeType")? {
            return Ok(Bool(false));
        }
        let fields = match ty as i32 {
            1 => "namespaceURI prefix localName",
            2 => "namespaceURI prefix localName value",
            3 | 4 | 8 => "data",
            7 => "target data",
            10 => "name publicId systemId",
            _ => "",
        };
        for key in fields.split_whitespace() {
            let left = ctx.member_get(&a, key)?;
            let right = ctx.member_get(&b, key)?;
            if !ctx.values_strict_equal(&left, &right)
                && (left.boolean_value(ctx) || right.boolean_value(ctx))
            {
                return Ok(Bool(false));
            }
        }
        if ty == 2. {
            continue;
        }
        if ty == 1. && attrs(ctx, &a)? != attrs(ctx, &b)? {
            return Ok(Bool(false));
        }
        let left = children_of(ctx, &a, "childNodes")?;
        let right = children_of(ctx, &b, "childNodes")?;
        if left.len() != right.len() {
            return Ok(Bool(false));
        }
        work.extend(left.into_iter().zip(right));
    }
    Ok(Bool(true))
}
fn children_of(ctx: &mut Ctx, obj: &Value, k: &str) -> Js<Vec<Value>> {
    let list = ctx.member_get(obj, k)?;
    if list.as_obj().is_some() {
        items(ctx, &list)
    } else {
        Ok(vec![])
    }
}
type Attribute = (Rc<str>, Rc<str>, Rc<str>);
fn attrs(ctx: &mut Ctx, obj: &Value) -> Js<Vec<Attribute>> {
    let mut out = vec![];
    for a in children_of(ctx, obj, "attributes")? {
        let ns = if flag(ctx, &a, "namespaceURI")? {
            field(ctx, &a, "namespaceURI")?
        } else {
            Rc::from("")
        };
        let key = if flag(ctx, &a, "localName")? {
            "localName"
        } else {
            "name"
        };
        out.push((ns, field(ctx, &a, key)?, field(ctx, &a, "value")?));
    }
    out.sort_unstable();
    Ok(out)
}
