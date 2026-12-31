//! Tree order and scoped DOM queries over the arena. Range comparisons stay
//! entirely in Rust, without building JS arrays of every ancestor's children.
use super::*;
use dom::{Document, NodeData, NodeId};
use Value::{Null, Num, Undefined};

type Js = Result<Value, Value>;
const HTML: &str = "http://www.w3.org/1999/xhtml";

pub(super) fn path(doc: &Document, mut id: NodeId) -> (NodeId, Vec<usize>) {
    let mut indices = Vec::new();
    while let Some(parent) = doc.get(id).parent {
        let Some(index) = doc.get(parent).children.iter().position(|c| *c == id) else {
            break;
        };
        indices.push(index);
        id = parent;
    }
    indices.reverse();
    (id, indices)
}

fn position(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let node = |ctx: &mut Ctx, i: usize| args.get(i).and_then(|v| wrappers::node_id(ctx, v));
    let a = node(ctx, 0);
    let b = node(ctx, 1);
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    const PRECEDING: u8 = 2;
    const FOLLOWING: u8 = 4;
    const DISCONNECTED: u8 = 1 | 32;
    if a == b {
        return Ok(Num(0.));
    }
    let disconnected = DISCONNECTED
        | if b.map(|v| v.0) < a.map(|v| v.0) {
            PRECEDING
        } else {
            FOLLOWING
        };
    let (Some(a), Some(b)) = (a, b) else {
        return Ok(Num(disconnected.into()));
    };
    let (root_a, x) = path(&doc, a);
    let (root_b, y) = path(&doc, b);
    let flags = if root_a != root_b {
        disconnected
    } else if x.starts_with(&y) {
        8 | PRECEDING
    } else if y.starts_with(&x) {
        16 | FOLLOWING
    } else if y < x {
        PRECEDING
    } else {
        FOLLOWING
    };
    Ok(Num(flags.into()))
}

/// Walk in tree order, excluding shadow trees. Keep the traversal stack
/// on the caller so deep documents do not recurse on the native stack.
pub(super) fn element_by_id(doc: &Document, root: NodeId, name: &str) -> Option<NodeId> {
    if name.is_empty() {
        return None;
    }
    // Save only unvisited sibling slices. A wide parent can contain
    // thousands of children even when the first one is the match.
    let mut remaining = doc.get(root).children.as_slice();
    let mut stack = Vec::new();
    loop {
        let Some((&id, rest)) = remaining.split_first() else {
            remaining = stack.pop()?;
            continue;
        };
        remaining = rest;
        let node = doc.get(id);
        if node.is_shadow_root {
            continue;
        }
        if matches!(&node.data, NodeData::Element(e) if !e.attrs.is_empty() && e.id() == Some(name))
        {
            return Some(id);
        }
        if !node.children.is_empty() {
            if !remaining.is_empty() {
                stack.push(remaining);
            }
            remaining = &node.children;
        }
    }
}

pub(super) fn descendants(ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
    let first = op == "__findElementByIdWithin";
    let Some(root) = args.first().and_then(|v| wrappers::node_id(ctx, v)) else {
        return Ok(if first {
            Num(-1.)
        } else {
            ctx.make_array(vec![])
        });
    };
    let query = args.get(1).unwrap_or(&Undefined);
    let by_name = op == "__tagIds";
    let by_namespace = op == "__tagIdsNS";
    let arg = |ctx: &mut Ctx, v: &Value| {
        ctx.coerce_string(v)
            .map(|s| primitives::decode_lumen_string(&s))
    };
    let name = if by_name || first {
        arg(ctx, query)?
    } else if by_namespace {
        arg(ctx, args.get(2).unwrap_or(&Undefined))?
    } else {
        String::new()
    };
    if first {
        let state = host_state(ctx);
        let id = element_by_id(&state.doc.borrow(), root, &name);
        return Ok(Num(id.map_or(-1., |n| n.0 as f64)));
    }
    let namespace = if by_namespace && !matches!(query, Null | Undefined) {
        arg(ctx, query)?
    } else {
        String::new()
    };
    let lower = name.to_ascii_lowercase();
    let global = ctx.global_this();
    let names = ctx
        .realm_value_for_host(&global, "browser.names")
        .unwrap_or(Undefined);
    let shadows = host_get(ctx, "__shadowRootIds");
    let state = host_state(ctx);
    let mut stack = state
        .doc
        .borrow()
        .get(root)
        .children
        .iter()
        .rev()
        .copied()
        .collect::<Vec<_>>();
    let mut result = Vec::new();
    while let Some(id) = stack.pop() {
        if shadows.as_obj().is_some()
            && ctx
                .member_get(&shadows, &id.0.to_string())?
                .boolean_value(ctx)
        {
            continue;
        }
        {
            let doc = state.doc.borrow();
            let n = doc.get(id);
            stack.extend(n.children.iter().rev().copied());
            if !matches!(n.data, NodeData::Element(_)) {
                continue;
            }
        }
        let matched = if by_name && name == "*" {
            true
        } else if by_name || by_namespace {
            let meta = if matches!(names, Undefined) {
                Undefined
            } else {
                ctx.member_get(&names, &id.0.to_string())?
            };
            let matches = |ns: &str, tag: &str| {
                if by_namespace {
                    (namespace == "*" || namespace == ns) && (name == "*" || name == tag)
                } else if ns == HTML {
                    lower == tag
                } else {
                    name == tag
                }
            };
            if meta.as_obj().is_some() {
                let ns = ctx.member_get(&meta, "namespaceURI")?;
                let ns = if matches!(ns, Null | Undefined) {
                    String::new()
                } else {
                    arg(ctx, &ns)?
                };
                let tag = ctx.member_get(
                    &meta,
                    if by_name {
                        "qualifiedName"
                    } else {
                        "localName"
                    },
                )?;
                matches(&ns, &arg(ctx, &tag)?)
            } else {
                let doc = state.doc.borrow();
                let NodeData::Element(e) = &doc.get(id).data else {
                    continue;
                };
                matches(
                    e.namespace.as_deref().unwrap_or(HTML),
                    html::element_local_name(e),
                )
            }
        } else {
            ctx.invoke(query.clone(), Undefined, &[Num(id.0 as f64)])?
                .boolean_value(ctx)
        };
        if matched {
            result.push(id);
        }
    }
    Ok(primitives::js_id_array(ctx, &result))
}

pub(super) fn install(ctx: &mut Ctx, _global: &Value) -> Result<(), Value> {
    let f = ctx.new_native_fn("__cmpDocPos", 2, Rc::new(position));
    set_host_value(ctx, "__cmpDocPos", f)?;
    for name in [
        "__tagIds",
        "__tagIdsNS",
        "__descendantIds",
        "__findElementByIdWithin",
    ] {
        let f = ctx.new_native_fn(
            name,
            if name == "__tagIdsNS" { 3 } else { 2 },
            Rc::new(move |ctx, _, args| descendants(ctx, name, args)),
        );
        set_host_value(ctx, name, f)?;
    }
    Ok(())
}
