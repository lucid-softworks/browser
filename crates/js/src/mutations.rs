//! DOM insertion, replacement and removal. Read the arena for validation,
//! release the borrow before invoking script-visible mutation hooks.
use super::*;
use dom::NodeId;
use Value::{Bool, Null, Num, Undefined};
mod adjacent;
pub(super) mod character;
type Js<T = Value> = Result<T, Value>;

fn arg(args: &[Value], i: usize) -> &Value {
    args.get(i).unwrap_or(&Undefined)
}
fn number(n: NodeId) -> Value {
    Num(n.0 as f64)
}
fn optional(n: Option<NodeId>) -> Value {
    n.map_or(Num(-1.), number)
}
fn host_or_global(ctx: &mut Ctx, g: &Value, name: &str) -> Js {
    if name.starts_with("__") {
        return Ok(host_get(ctx, name));
    }
    ctx.member_get(g, name)
}
fn call(ctx: &mut Ctx, name: &str, args: &[Value]) -> Js {
    let g = ctx.global_this();
    let f = host_or_global(ctx, &g, name)?;
    ctx.invoke(f, g, args)
}
fn notify(ctx: &mut Ctx, name: &str, args: &[Value]) -> Js<()> {
    let g = ctx.global_this();
    let f = host_or_global(ctx, &g, name)?;
    if f.is_callable() {
        ctx.invoke(f, g, args)?;
    }
    Ok(())
}
pub(super) fn error(ctx: &mut Ctx, name: &str) -> Value {
    exception_in(ctx, &ctx.global_this(), name)
}
fn exception_in(ctx: &mut Ctx, realm: &Value, name: &str) -> Value {
    let message = match name {
        "SyntaxError" => "Invalid adjacent insertion position.",
        "NoModificationAllowedError" => "Cannot insert adjacent to a node with no parent element.",
        "InUseAttributeError" => "The attribute is in use by another element.",
        "IndexSizeError" => "The index is not in the allowed range.",
        "NotFoundError" => "The object can not be found here.",
        _ => "The operation would yield an incorrect node tree.",
    };
    match ctx
        .member_get(realm, "DOMException")
        .and_then(|f| ctx.construct_value(f, &[Value::str(message), Value::str(name)]))
    {
        Ok(v) | Err(v) => v,
    }
}
fn ty(ctx: &mut Ctx, n: NodeId) -> i32 {
    primitives::node_type(&host_state(ctx).doc.borrow().get(n).data)
}
fn id(ctx: &mut Ctx, v: &Value) -> Js<Option<NodeId>> {
    if let Some(n) = native_node(ctx, v) {
        return Ok(Some(n));
    }
    if v.as_obj().is_none() || !ctx.has_own_value(v, &Value::str("__node"))? {
        return Ok(None);
    }
    let raw = ctx.member_get(v, "__node")?;
    Ok(wrappers::node_id(ctx, &raw))
}
fn require(ctx: &mut Ctx, v: &Value) -> Js<NodeId> {
    id(ctx, v)?.ok_or_else(|| ctx.make_error("TypeError", "Expected a Node"))
}
fn local(ctx: &mut Ctx, realm: HandleRealm, v: &Value) -> Js<Option<NodeId>> {
    if let Some(index) = realm.index(ctx, v, NODE_HANDLE) {
        return Ok(Some(NodeId(index as usize)));
    }
    if v.as_obj().is_none() {
        return Ok(None);
    }
    let node = creation::coerce_node(ctx, v)?;
    id(ctx, &node)
}
fn parent(ctx: &mut Ctx, n: NodeId) -> Option<NodeId> {
    host_state(ctx).doc.borrow().get(n).parent
}
fn kids(ctx: &mut Ctx, n: NodeId) -> Vec<NodeId> {
    host_state(ctx).doc.borrow().get(n).children.clone()
}
fn next(ctx: &mut Ctx, n: NodeId) -> Option<NodeId> {
    navigation::related(
        &host_state(ctx).doc.borrow(),
        n,
        navigation::Relation::Sibling(false),
        false,
    )
}
fn source(ctx: &mut Ctx, n: NodeId) -> Js<NodeId> {
    if ty(ctx, n) == 11 {
        let cached = host_state(ctx)
            .node_wrappers
            .borrow()
            .get(&n)
            .and_then(|w| w.upgrade());
        if let Some(obj) = cached {
            let v = ctx.member_get(&obj, "__templateSource")?;
            return Ok(wrappers::node_id(ctx, &v).unwrap_or(n));
        }
    }
    Ok(n)
}
fn would_cycle(doc: &dom::Document, parent: NodeId, child: NodeId) -> bool {
    let mut current = Some(parent);
    while let Some(id) = current {
        if id == child {
            return true;
        }
        current = doc.get(id).parent;
    }
    false
}
fn check_cycle(ctx: &mut Ctx, p: NodeId, n: NodeId) -> Js<()> {
    let src = source(ctx, n)?;
    if would_cycle(&host_state(ctx).doc.borrow(), p, src) {
        return Err(mutation_error(ctx, p, "HierarchyRequestError"));
    }
    Ok(())
}
pub(super) fn validate(
    ctx: &mut Ctx,
    p: NodeId,
    n: NodeId,
    before: Option<NodeId>,
    replaced: Option<NodeId>,
) -> Js<()> {
    let state = host_state(ctx);
    validate_in(ctx, &state, p, n, before, replaced)
}

fn validate_in(
    ctx: &mut Ctx,
    state: &HostState,
    p: NodeId,
    n: NodeId,
    before: Option<NodeId>,
    replaced: Option<NodeId>,
) -> Js<()> {
    let (pt, nt) = {
        let doc = state.doc.borrow();
        (
            primitives::node_type(&doc.get(p).data),
            primitives::node_type(&doc.get(n).data),
        )
    };
    // DOM pre-insert and replace both validate the parent and cycles before
    // checking child membership. The incoming node type is checked last.
    if !matches!(pt, 1 | 9 | 11) {
        return Err(mutation_error(ctx, p, "HierarchyRequestError"));
    }
    let src = if nt == 11 { source(ctx, n)? } else { n };
    let doc = state.doc.borrow();
    if would_cycle(&doc, p, src) {
        drop(doc);
        return Err(mutation_error(ctx, p, "HierarchyRequestError"));
    }
    let wrong_parent = replaced
        .or(before)
        .is_some_and(|b| doc.get(b).parent != Some(p));
    drop(doc);
    if wrong_parent {
        return Err(mutation_error(ctx, p, "NotFoundError"));
    }
    if nt == 9 || nt == 10 && pt != 9 {
        return Err(mutation_error(ctx, p, "HierarchyRequestError"));
    }
    if pt != 9 {
        return Ok(());
    }
    let mut sequence = kids(ctx, p);
    sequence.retain(|child| Some(*child) != replaced);
    let i = sequence
        .iter()
        .position(|id| Some(*id) == before)
        .unwrap_or(sequence.len());
    let incoming = if nt == 11 {
        let src = source(ctx, n)?;
        kids(ctx, src)
    } else {
        vec![n]
    };
    sequence.splice(i..i, incoming);
    let (mut element, mut doctype) = (false, false);
    for child in sequence {
        match ty(ctx, child) {
            1 if !element => element = true,
            10 if !element && !doctype => doctype = true,
            7 | 8 => {}
            _ => return Err(mutation_error(ctx, p, "HierarchyRequestError")),
        }
    }
    Ok(())
}
// These nodes and their children have no connection or disconnection
// callbacks, frame owners, shadow roots, scripts or module preloads.
pub(super) fn passive_subtree(doc: &dom::Document, id: NodeId) -> bool {
    let node = doc.get(id);
    match &node.data {
        dom::NodeData::Text(_) | dom::NodeData::Comment(_) => true,
        dom::NodeData::Element(e) => {
            node.is_value.is_none()
                && !e.tag.contains('-')
                && !matches!(
                    e.tag.as_str(),
                    "frame" | "iframe" | "object" | "script" | "link"
                )
                && node.children.iter().all(|&c| {
                    matches!(
                        doc.get(c).data,
                        dom::NodeData::Text(_) | dom::NodeData::Comment(_)
                    )
                })
        }
        _ => false,
    }
}

fn insert(
    ctx: &mut Ctx,
    state: &HostState,
    p: NodeId,
    n: NodeId,
    before: Option<NodeId>,
) -> Js<()> {
    if Some(n) == before {
        return Ok(());
    }
    let fragment;
    let moving = if matches!(
        state.doc.borrow().get(n).data,
        dom::NodeData::DocumentFragment
    ) {
        let src = source(ctx, n)?;
        fragment = kids(ctx, src);
        fragment.as_slice()
    } else {
        std::slice::from_ref(&n)
    };
    for &id in moving {
        primitives::insert_before(ctx, state, p, id, before);
    }
    collections::queries::invalidate_names_in(ctx, state)?;
    if let [id] = moving {
        if passive_subtree(&state.doc.borrow(), *id) {
            return Ok(());
        }
    }
    // Each phase runs across the entire fragment before starting the next.
    for hook in [
        "__ceOnInsert",
        "__frameOnInsert",
        "__adoptOnInsert",
        "__scriptOnInsert",
    ] {
        let g = ctx.global_this();
        let f = host_or_global(ctx, &g, hook)?;
        if !f.is_callable() {
            continue;
        }
        for &id in moving {
            let result = ctx.invoke(f.clone(), g.clone(), &[number(id)]);
            if hook == "__scriptOnInsert" {
                result?;
            }
        }
    }
    Ok(())
}
fn convert(ctx: &mut Ctx, ids: &[NodeId]) -> Js<NodeId> {
    if let [n] = ids {
        return Ok(*n);
    }
    let frag = call(ctx, "__createDocumentFragment", &[])?;
    let id = wrappers::node_id(ctx, &frag)
        .ok_or_else(|| ctx.make_error("TypeError", "Expected fragment"))?;
    for &n in ids {
        if ty(ctx, n) == 11 {
            let src = source(ctx, n)?;
            for child in kids(ctx, src) {
                call(ctx, "__appendChild", &[frag.clone(), number(child)])?;
            }
        } else {
            call(ctx, "__appendChild", &[frag.clone(), number(n)])?;
        }
    }
    Ok(id)
}
fn arguments(ctx: &mut Ctx, args: &[Value]) -> Js<Vec<NodeId>> {
    let realm = HandleRealm::current(ctx);
    let mut ids = vec![];
    for value in args {
        let n = if let Some(n) = local(ctx, realm, value)? {
            n
        } else {
            let text = Value::str(ctx.coerce_string(value)?);
            let raw = call(ctx, "__createText", &[text])?;
            wrappers::node_id(ctx, &raw)
                .ok_or_else(|| ctx.make_error("TypeError", "Expected text"))?
        };
        ids.push(n);
    }
    Ok(ids)
}
fn variadic(ctx: &mut Ctx, n: NodeId, op: &str, args: &[Value]) -> Js {
    let n = if matches!(op, "append" | "prepend" | "replaceChildren") {
        source(ctx, n)?
    } else {
        n
    };
    let child = matches!(op, "before" | "after" | "replaceWith" | "remove");
    let p = if child {
        let Some(p) = parent(ctx, n) else {
            return Ok(Undefined);
        };
        if op == "remove" {
            call(ctx, "__removeChild", &[number(p), number(n)])?;
            collections::queries::invalidate_names(ctx)?;
            return Ok(Undefined);
        }
        p
    } else {
        n
    };
    if !matches!(ty(ctx, p), 1 | 9 | 11) {
        return Err(error(ctx, "HierarchyRequestError"));
    }
    let ids = arguments(ctx, args)?;
    for &id in &ids {
        check_cycle(ctx, p, id)?;
    }
    let viable = if child {
        let siblings = kids(ctx, p);
        let Some(index) = siblings.iter().position(|v| *v == n) else {
            return Ok(Undefined);
        };
        if op == "before" {
            siblings[..index]
                .iter()
                .rev()
                .copied()
                .find(|v| !ids.contains(v))
        } else {
            siblings[index + 1..]
                .iter()
                .copied()
                .find(|v| !ids.contains(v))
        }
    } else {
        None
    };
    let node = convert(ctx, &ids)?;
    let before = match op {
        "before" if viable.is_some() => next(ctx, viable.unwrap()),
        "before" | "prepend" => kids(ctx, p).first().copied(),
        "after" | "replaceWith" => viable,
        _ => None,
    };
    if op == "replaceChildren" {
        for old in kids(ctx, p) {
            call(ctx, "__removeChild", &[number(p), number(old)])?;
        }
    } else if op == "replaceWith" && parent(ctx, n) == Some(p) {
        call(ctx, "__removeChild", &[number(p), number(n)])?;
    }
    let state = host_state(ctx);
    insert(ctx, &state, p, node, before)?;
    Ok(Undefined)
}
fn clone_node(ctx: &mut Ctx, source: &Value, n: NodeId, deep: bool) -> Js {
    let raw = call(ctx, "__cloneNode", &[number(n), Bool(deep)])?;
    let Some(new) = wrappers::node_id(ctx, &raw) else {
        return Ok(Null);
    };
    let table = ctx
        .realm_value_for_host(&ctx.global_this(), "browser.names")
        .unwrap();
    let mut stack = vec![(n, new)];
    let state = host_state(ctx);
    while let Some((src, dst)) = stack.pop() {
        let mut names = state.attribute_names.borrow_mut();
        if let Some(m) = names.get(&src).cloned() {
            names.insert(dst, m);
        }
        drop(names);
        let meta = ctx.member_get(&table, &src.0.to_string())?;
        if !matches!(meta, Undefined) {
            ctx.member_set(&table, &dst.0.to_string(), meta)?;
        }
        if deep {
            stack.extend(kids(ctx, src).into_iter().zip(kids(ctx, dst)));
        }
    }
    notify(ctx, "__scriptCloneState", &[number(n), raw])?;
    let clone = creation::document::wrap(ctx, new)?;
    let owner = call(ctx, "__ownerDocumentOf", std::slice::from_ref(source))?;
    let doc = ctx.member_get(&ctx.global_this(), "document")?;
    if ctx.values_strict_equal(&owner, &doc) {
        // Run upgrade reactions before callers can bind properties to the clone.
        notify(ctx, "__ceOnImport", &[number(new)])?;
    } else {
        wrappers::hidden(ctx, &clone, "__creationDocument", owner)?;
    }
    Ok(clone)
}
// A blank frame shares the parent arena, but nodes created there retain
// their creation realm even after adoption into another document.
fn mutation_error(ctx: &mut Ctx, parent: NodeId, name: &str) -> Value {
    let target = host_state(ctx)
        .node_wrappers
        .borrow()
        .get(&parent)
        .and_then(|w| w.upgrade());
    let view = target
        .and_then(|node| ctx.member_get(&node, "__creationDocument").ok())
        .filter(|doc| doc.as_obj().is_some())
        .and_then(|doc| ctx.member_get(&doc, "defaultView").ok())
        .filter(|view| view.as_obj().is_some())
        .unwrap_or_else(|| ctx.global_this());
    exception_in(ctx, &view, name)
}
pub(crate) fn remove_child(ctx: &mut Ctx, parent: NodeId, child: Value) -> Js<()> {
    modify(
        ctx,
        HandleRealm::current(ctx),
        parent,
        "removeChild",
        &[child],
    )
    .map(|_| ())
}

pub(crate) fn insert_before(
    ctx: &mut Ctx,
    parent: NodeId,
    child: Value,
    reference: Value,
) -> Js<()> {
    modify(
        ctx,
        HandleRealm::current(ctx),
        parent,
        "insertBefore",
        &[child, reference],
    )
    .map(|_| ())
}

fn modify(ctx: &mut Ctx, realm: HandleRealm, p: NodeId, op: &str, args: &[Value]) -> Js {
    let child = arg(args, 0);
    let Some(n) = local(ctx, realm, child)? else {
        if op == "removeChild"
            && child.as_obj().is_some()
            && ctx.member_get(child, "nodeType")?.as_num_opt().is_some()
        {
            return Err(mutation_error(ctx, p, "NotFoundError"));
        }
        return Err(ctx.make_error("TypeError", "Expected a Node"));
    };
    let other = arg(args, 1);
    let old = match op {
        "replaceChild" => Some(
            local(ctx, realm, other)?
                .ok_or_else(|| ctx.make_error("TypeError", "Expected a Node"))?,
        ),
        "removeChild" => Some(n),
        _ => None,
    };
    if op == "removeChild" {
        let state = host_state(ctx);
        if state.doc.borrow().get(n).parent != Some(p) {
            return Err(mutation_error(ctx, p, "NotFoundError"));
        }
        primitives::remove_child(ctx, &state, p, n);
        collections::queries::invalidate_names_in(ctx, &state)?;
        return Ok(child.clone());
    }
    let before = if let Some(old) = old {
        let mut reference = next(ctx, old);
        if reference == Some(n) {
            reference = next(ctx, n)
        }
        reference
    } else if op == "insertBefore" && !matches!(other, Null | Undefined) {
        Some(
            local(ctx, realm, other)?
                .ok_or_else(|| ctx.make_error("TypeError", "Expected a reference Node"))?,
        )
    } else {
        None
    };
    let state = host_state(ctx);
    validate_in(ctx, &state, p, n, before, old)?;
    if let Some(old) = old {
        call(ctx, "__removeChild", &[number(p), number(old)])?;
        collections::queries::invalidate_names(ctx)?;
    }
    insert(ctx, &state, p, n, before)?;
    Ok(if op == "replaceChild" { other } else { child }.clone())
}
fn method(ctx: &mut Ctx, obj: Value, op: &str, args: &[Value], realm: HandleRealm) -> Js {
    let other = arg(args, 0);
    match op {
        "isSameNode" | "isEqualNode" if ctx.values_strict_equal(&obj, other) => {
            return Ok(Bool(true))
        }
        "isEqualNode" => return call(ctx, "__nodesEqual", &[obj, other.clone()]),
        "isSameNode" => {
            return Ok(Bool(
                id(ctx, &obj)?.is_some_and(|n| id(ctx, other).ok().flatten() == Some(n)),
            ))
        }
        _ => {}
    }
    if matches!(
        op,
        "removeChild" | "replaceChild" | "insertBefore" | "appendChild"
    ) {
        if ctx.is_proxy_value(&obj) || ctx.has_own_value(&obj, &Value::str(op))? {
            let get = ctx
                .realm_value_for_host(&ctx.global_this(), "mutation.descriptor")
                .unwrap();
            let desc = ctx.invoke(get, Undefined, &[obj.clone(), Value::str(op)])?;
            if !matches!(desc, Undefined) {
                let f = ctx.member_get(&desc, "value")?;
                let p = ctx
                    .realm_value_for_host(&ctx.global_this(), "mutation.node")
                    .unwrap();
                let original = ctx.member_get(&p, op)?;
                if f.is_callable() && !ctx.values_strict_equal(&f, &original) {
                    return ctx.invoke(f, obj, args);
                }
            }
        }
        if op == "insertBefore" && args.len() < 2 {
            return Err(ctx.make_error("TypeError", "Missing reference node"));
        }
        let p = if let Some(index) = realm.index(ctx, &obj, NODE_HANDLE) {
            // Native wrappers never represent DocumentFragments.
            NodeId(index as usize)
        } else {
            let p = require(ctx, &obj)?;
            source(ctx, p)?
        };
        return modify(ctx, realm, p, op, args);
    }
    let n = require(ctx, &obj)?;
    if (op == "splitText" && !matches!(ty(ctx, n), 3 | 4))
        || (matches!(op, "append" | "prepend" | "replaceChildren")
            && !matches!(ty(ctx, n), 1 | 9 | 11))
    {
        return Err(ctx.make_error("TypeError", "Illegal invocation"));
    }
    match op {
        "compareDocumentPosition" => {
            let id = require(ctx, other)?;
            call(ctx, "__cmpDocPos", &[number(n), number(id)])
        }
        "normalize" => character::normalize(ctx, n),
        "lookupNamespaceURI" | "lookupPrefix" | "isDefaultNamespace" => {
            creation::document::lookup(ctx, op, n, args.first())
        }
        "cloneNode" => {
            let deep = other.boolean_value(ctx);
            clone_node(ctx, &obj, n, deep)
        }
        "append" | "prepend" | "replaceChildren" | "before" | "after" | "replaceWith"
        | "remove" => variadic(ctx, n, op, args),
        "hasAttributes"
        | "getHTML"
        | "setHTML"
        | "setHTMLUnsafe"
        | "closest"
        | "insertAdjacentHTML"
        | "insertAdjacentElement"
        | "insertAdjacentText" => adjacent::method(ctx, obj, n, op, args),
        _ => character::method(ctx, n, op, args),
    }
}
fn helper(ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
    let Some(p) = wrappers::node_id(ctx, arg(args, 0)) else {
        return Ok(Undefined);
    };
    if op == "__normalizeNode" {
        return character::normalize(ctx, p);
    }
    let Some(n) = wrappers::node_id(ctx, arg(args, 1)) else {
        return Ok(Undefined);
    };
    let reference = wrappers::node_id(ctx, arg(args, 2));
    if op == "__ensurePreInsertValid" {
        let old = wrappers::node_id(ctx, arg(args, 3));
        validate(ctx, p, n, reference, old)?;
        return Ok(Undefined);
    }
    check_cycle(ctx, p, n)?;
    let state = host_state(ctx);
    insert(ctx, &state, p, n, reference)?;
    Ok(number(n))
}

pub(super) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let object = ctx.member_get(&g, "Object")?;
    let realm = HandleRealm::current(ctx);
    let descriptor = ctx.member_get(&object, "getOwnPropertyDescriptor")?;
    ctx.set_realm_value_for_host(&g, "mutation.descriptor", descriptor);
    for (name, n) in [
        ("__insertNode", 3),
        ("__insertDomNode", 3),
        ("__normalizeNode", 1),
        ("__ensurePreInsertValid", 4),
    ] {
        let f = ctx.new_native_fn(
            name,
            n,
            Rc::new(move |ctx, _, args| helper(ctx, name, args)),
        );
        set_host_value(ctx, name, f)?;
    }
    let string = ctx.member_get(&g, "String")?;
    let proto = ctx.member_get(&string, "prototype")?;
    let slice = ctx.member_get(&proto, "slice")?;
    ctx.set_realm_value_for_host(&g, "mutation.slice", slice);
    for (classes, ops) in [
        (
            "Element",
            &[
                ("getHTML", 0),
                ("hasAttributes", 0),
                ("setHTML", 1),
                ("setHTMLUnsafe", 1),
                ("closest", 1),
                ("insertAdjacentHTML", 2),
                ("insertAdjacentElement", 2),
                ("insertAdjacentText", 2),
            ][..],
        ),
        (
            "Node",
            &[
                ("insertBefore", 2),
                ("appendChild", 1),
                ("compareDocumentPosition", 1),
                ("replaceChild", 2),
                ("removeChild", 1),
                ("normalize", 0),
                ("lookupNamespaceURI", 1),
                ("lookupPrefix", 1),
                ("isDefaultNamespace", 1),
                ("isSameNode", 1),
                ("isEqualNode", 1),
                ("cloneNode", 1),
            ][..],
        ),
        (
            "Element DocumentFragment Document",
            &[("append", 0), ("prepend", 0), ("replaceChildren", 0)][..],
        ),
        (
            "Element CharacterData DocumentType",
            &[
                ("remove", 0),
                ("before", 0),
                ("after", 0),
                ("replaceWith", 0),
            ][..],
        ),
        (
            "CharacterData",
            &[
                ("substringData", 2),
                ("appendData", 1),
                ("insertData", 2),
                ("deleteData", 2),
                ("replaceData", 3),
            ][..],
        ),
        ("Text", &[("splitText", 1)][..]),
    ] {
        for class in classes.split_whitespace() {
            let ctor = ctx.member_get(&g, class)?;
            let p = ctx.member_get(&ctor, "prototype")?;
            if class == "Node" {
                ctx.set_realm_value_for_host(&g, "mutation.node", p.clone());
            }
            for &(name, n) in ops {
                let f = ctx.new_native_fn(
                    name,
                    n,
                    Rc::new(move |ctx, obj, args| method(ctx, obj, name, args, realm)),
                );
                wrappers::hidden(ctx, &p, name, f)?;
            }
        }
    }
    Ok(())
}
