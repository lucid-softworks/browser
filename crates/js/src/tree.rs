//! Tree order and scoped DOM queries over the arena. Range comparisons stay
//! entirely in Rust, without building JS arrays of every ancestor's children.
use super::*;
use dom::{Document, NodeData, NodeId};
use Value::{Bool, Null, Num, Undefined};

type Js = Result<Value, Value>;
const HTML: &str = "http://www.w3.org/1999/xhtml";

fn path(doc: &Document, mut id: NodeId) -> (NodeId, Vec<usize>) {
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

fn position(ctx: &mut Ctx, op: &str, args: &[Value]) -> Js {
    let node = |ctx: &mut Ctx, i: usize| args.get(i).and_then(|v| wrappers::node_id(ctx, v));
    let a = node(ctx, 0);
    let b = node(ctx, if op == "__cmpBoundary" { 2 } else { 1 });
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    if op == "__rootId" || op == "__isInclusiveAncestor" {
        let mut cur = if op == "__rootId" { a } else { b };
        while let Some(id) = cur {
            if op == "__isInclusiveAncestor" && cur == a {
                return Ok(Bool(true));
            }
            cur = doc.get(id).parent;
            if cur.is_none() && op == "__rootId" {
                return Ok(Num(id.0 as f64));
            }
        }
        return Ok(if op == "__rootId" {
            Num(-1.)
        } else {
            Bool(false)
        });
    }
    if op == "__cmpBoundary" {
        let offset =
            |i: usize| args.get(i).and_then(Value::as_num_opt).unwrap_or_default() as usize;
        let (x, y) = (offset(1), offset(3));
        if a == b {
            return Ok(Num(x.cmp(&y) as i8 as f64));
        }
        let mut ax = a.map(|id| path(&doc, id).1).unwrap_or_default();
        let mut by = b.map(|id| path(&doc, id).1).unwrap_or_default();
        ax.push(x);
        by.push(y);
        return Ok(Num(ax.cmp(&by) as i8 as f64));
    }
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
    if first && name.is_empty() {
        return Ok(Num(-1.));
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
    let shadows = ctx.member_get(&global, "__shadowRootIds")?;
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
            let NodeData::Element(e) = &n.data else {
                continue;
            };
            if first {
                if e.id() == Some(&name) {
                    return Ok(Num(id.0 as f64));
                }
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
                matches(e.namespace.as_deref().unwrap_or(HTML), &e.tag)
            }
        } else {
            ctx.invoke(query.clone(), Undefined, &[Num(id.0 as f64)])?
                .boolean_value(ctx)
        };
        if matched {
            result.push(id);
        }
    }
    Ok(if first {
        Num(-1.)
    } else {
        primitives::js_id_array(ctx, &result)
    })
}

pub(super) fn install(ctx: &mut Ctx, global: &Value) -> Result<(), Value> {
    for (name, n) in [
        ("__rootId", 1),
        ("__cmpBoundary", 4),
        ("__cmpDocPos", 2),
        ("__isInclusiveAncestor", 2),
    ] {
        let f = ctx.new_native_fn(
            name,
            n,
            Rc::new(move |ctx, _, args| position(ctx, name, args)),
        );
        wrappers::hidden(ctx, global, name, f)?;
    }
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
        wrappers::hidden(ctx, global, name, f)?;
    }
    Ok(())
}
