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
    let accept =
        |n: &dom::NodeId| !elements || matches!(doc.get(*n).data, dom::NodeData::Element(_));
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
    let mut iter = slice.iter().copied();
    if reverse {
        iter.rfind(accept)
    } else {
        iter.find(accept)
    }
}

pub(super) fn install(ctx: &Ctx, obj: &Value, id: dom::NodeId) {
    for (name, relation, elements) in [
        ("parentNode", Parent, false),
        ("parentElement", Parent, true),
        ("firstChild", Child(false), false),
        ("lastChild", Child(true), false),
        ("firstElementChild", Child(false), true),
        ("lastElementChild", Child(true), true),
        ("nextSibling", Sibling(false), false),
        ("previousSibling", Sibling(true), false),
        ("nextElementSibling", Sibling(false), true),
        ("previousElementSibling", Sibling(true), true),
    ] {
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
                let global = ctx.global_this();
                let wrap = ctx.member_get(&global, "__wrapNode")?;
                ctx.invoke(wrap, Value::Undefined, &[Value::Num(target.0 as f64)])
            }),
        );
        ctx.define_accessor_value(obj, name, Some(get), None, true);
    }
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
                .filter(|n| matches!(doc.get(**n).data, dom::NodeData::Element(_)))
                .count();
            Ok(Value::Num(count as f64))
        }),
    );
    ctx.define_accessor_value(obj, "childElementCount", Some(count), None, true);
}
