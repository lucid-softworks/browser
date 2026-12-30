//! Live DOM relationships. Inspect the arena without constructing intermediate
//! JS arrays or wrapping every sibling to find one related node.
use super::*;

#[derive(Clone, Copy)]
pub(super) enum Relation {
    Parent,
    Child(bool),
    Sibling(bool),
}
use Relation::*;

pub(super) fn related(
    doc: &dom::Document,
    id: dom::NodeId,
    relation: Relation,
    elements: bool,
) -> Option<dom::NodeId> {
    let node = doc.get(id);
    if node.is_shadow_root && !matches!(relation, Child(_)) {
        return None;
    }
    // Shadow roots have an element backing node but are DocumentFragments.
    // Their direct children expose the root via parentNode only.
    let accept = |n: &dom::NodeId| {
        !elements
            || (!doc.get(*n).is_shadow_root
                && matches!(doc.get(*n).data, dom::NodeData::Element(_)))
    };
    let (slice, reverse) = match relation {
        Parent => return node.parent.filter(accept),
        Child(last) => (node.children.as_slice(), last),
        Sibling(previous) => {
            let siblings = &doc.get(node.parent?).children;
            let index = siblings.iter().position(|n| *n == id)?;
            if previous {
                (&siblings[..index], true)
            } else {
                (&siblings[index + 1..], false)
            }
        }
    };
    let mut iter = slice
        .iter()
        .copied()
        .filter(|n| !doc.get(*n).is_shadow_root);
    if reverse {
        iter.rfind(accept)
    } else {
        iter.find(accept)
    }
}

pub(super) fn install(ctx: &Ctx, obj: &Value, id: dom::NodeId) {
    install_element_children(ctx, obj, id);
    for (name, relation, elements) in [
        ("parentNode", Parent, false),
        ("parentElement", Parent, true),
        ("firstChild", Child(false), false),
        ("lastChild", Child(true), false),
        ("nextSibling", Sibling(false), false),
        ("previousSibling", Sibling(true), false),
        ("nextElementSibling", Sibling(false), true),
        ("previousElementSibling", Sibling(true), true),
    ] {
        install_relation(ctx, obj, id, name, relation, elements);
    }
}

fn install_relation(
    ctx: &Ctx,
    obj: &Value,
    id: dom::NodeId,
    name: &str,
    relation: Relation,
    elements: bool,
) {
    let get = ctx.new_native_fn(
        &format!("get {name}"),
        0,
        Rc::new(move |ctx, _, _| {
            let state = host_state(ctx);
            let target = related(&state.doc.borrow(), id, relation, elements);
            let Some(target) = target else {
                return Ok(Value::Null);
            };
            if let Some(obj) = state
                .node_wrappers
                .borrow()
                .get(&target)
                .and_then(|w| w.upgrade())
            {
                return Ok(obj);
            }
            let wrap = host_get(ctx, "__wrapNode");
            ctx.invoke(wrap, Value::Undefined, &[Value::Num(target.0 as f64)])
        }),
    );
    ctx.define_accessor_value(obj, name, Some(get), None, false);
}

pub(super) fn install_element_children(ctx: &Ctx, obj: &Value, id: dom::NodeId) {
    install_relation(ctx, obj, id, "firstElementChild", Child(false), true);
    install_relation(ctx, obj, id, "lastElementChild", Child(true), true);
    let count = ctx.new_native_fn(
        "get childElementCount",
        0,
        Rc::new(move |ctx, _, _| {
            let state = host_state(ctx);
            let doc = state.doc.borrow();
            let count = doc
                .get(id)
                .children
                .iter()
                .filter(|n| !doc.get(**n).is_shadow_root)
                .filter(|n| matches!(doc.get(**n).data, dom::NodeData::Element(_)))
                .count();
            Ok(Value::Num(count as f64))
        }),
    );
    ctx.define_accessor_value(obj, "childElementCount", Some(count), None, false);
}
