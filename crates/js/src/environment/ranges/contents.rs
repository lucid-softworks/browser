use super::*;

fn fragment(ctx: &mut Ctx) -> Js {
    let doc = global(ctx, "document")?;
    invoke(ctx, &doc, "createDocumentFragment", &[])
}
fn contextual(ctx: &mut Ctx, args: &[Value]) -> Js {
    let Some(html) = args.first() else {
        return Err(ctx.make_error("TypeError", "createContextualFragment requires a source"));
    };
    let html = if matches!(html, Null | Undefined) {
        Value::str("")
    } else {
        Value::str(ctx.coerce_string(html)?)
    };
    let tmp = call(ctx, "__createElement", &[Value::str("template")])?;
    call(ctx, "__setInnerHTML", &[tmp.clone(), html])?;
    let frag = fragment(ctx)?;
    let dest = ctx.member_get(&frag, "__node")?;
    let kids = call(ctx, "__children", &[tmp])?;
    for child in items(ctx, &kids)? {
        call(ctx, "__appendChild", &[dest.clone(), child])?;
    }
    Ok(frag)
}
enum Part {
    Whole(NodeId),
    Text(NodeId, usize, usize),
    Open(NodeId),
    Close,
}
// Plan both partial branches before touching the tree. This also rejects a
// contained doctype before extraction can remove any of its siblings.
fn plan(
    ctx: &mut Ctx,
    ancestor: NodeId,
    a: &Point,
    b: &Point,
    for_fragment: bool,
) -> Js<Vec<Part>> {
    let mut parts = vec![];
    let mut todo = vec![(ancestor, false)];
    while let Some((n, close)) = todo.pop() {
        if close {
            parts.push(Part::Close);
            continue;
        }
        let start = a.id.is_some_and(|id| contains(ctx, n, id));
        let end = b.id.is_some_and(|id| contains(ctx, n, id));
        if !start && !end {
            let mut p = Point {
                node: Null,
                id: Some(n),
                offset: 0,
            };
            if p.cmp(ctx, a) <= 0 {
                continue;
            }
            p.offset = length(ctx, n)?;
            if p.cmp(ctx, b) >= 0 {
                continue;
            }
            if for_fragment && kind(ctx, n) == 10 {
                return Err(exception(
                    ctx,
                    "HierarchyRequestError",
                    "Cannot put a DocumentType in a fragment.",
                ));
            }
            if !for_fragment && kind(ctx, n) == 1 {
                // Stringification needs individual text nodes so each
                // descendant uses its own inherited transform.
                todo.extend(
                    host_state(ctx)
                        .doc
                        .borrow()
                        .get(n)
                        .children
                        .iter()
                        .rev()
                        .map(|&id| (id, false)),
                );
            } else {
                parts.push(Part::Whole(n));
            }
        } else if matches!(kind(ctx, n), 3 | 4 | 7 | 8) {
            let lo = if start { a.offset } else { 0 };
            let hi = if end { b.offset } else { length(ctx, n)? };
            parts.push(Part::Text(n, lo, hi));
        } else {
            if n != ancestor {
                parts.push(Part::Open(n));
                todo.push((n, true));
            }
            todo.extend(
                host_state(ctx)
                    .doc
                    .borrow()
                    .get(n)
                    .children
                    .iter()
                    .rev()
                    .map(|&id| (id, false)),
            );
        }
    }
    Ok(parts)
}
fn transfer(ctx: &mut Ctx, r: &Value, extract: bool) -> Js {
    let (a, b) = pair(ctx, r)?;
    let frag = fragment(ctx)?;
    if a.same(ctx, &b) {
        return Ok(frag);
    }
    let (Some(sc), Some(ec)) = (a.id, b.id) else {
        return Ok(frag);
    };
    let ancestor = common(ctx, sc, ec).ok_or_else(|| wrong(ctx))?;
    let collapse = if sc == ancestor {
        a.clone()
    } else {
        let mut n = sc;
        while let Some(p) = parent(ctx, n) {
            if p == ancestor {
                break;
            }
            n = p;
        }
        let (_, i) = index(ctx, n).ok_or_else(|| invalid(ctx))?;
        Point {
            node: wrap(ctx, ancestor)?,
            id: Some(ancestor),
            offset: i + 1,
        }
    };
    let mut stack = vec![ctx.member_get(&frag, "__node")?];
    for part in plan(ctx, ancestor, &a, &b, true)? {
        let dest = stack.last().unwrap().clone();
        let child = match part {
            Part::Close => {
                stack.pop();
                continue;
            }
            Part::Whole(n) if extract => num(n),
            Part::Whole(n) => call(ctx, "__cloneNode", &[num(n), Bool(true)])?,
            Part::Open(n) => {
                let copy = call(ctx, "__cloneNode", &[num(n), Bool(false)])?;
                stack.push(copy.clone());
                copy
            }
            Part::Text(n, lo, hi) => {
                let copy = call(ctx, "__cloneNode", &[num(n), Bool(false)])?;
                let text = call(ctx, "__textContent", &[num(n)])?;
                let value = character::slice(ctx, &text, lo, hi)?;
                call(ctx, "__setTextContent", &[copy.clone(), value])?;
                if extract {
                    character::replace(ctx, n, lo, hi.saturating_sub(lo), Value::str(""))?;
                }
                copy
            }
        };
        call(ctx, "__appendChild", &[dest, child])?;
    }
    if extract {
        assign(ctx, r, &collapse, &collapse)?;
    }
    Ok(frag)
}
fn hierarchy(ctx: &mut Ctx) -> Value {
    exception(
        ctx,
        "HierarchyRequestError",
        "Cannot insert at this boundary.",
    )
}
fn insert(ctx: &mut Ctx, r: &Value, node: &Value) -> Js<()> {
    let n = required(ctx, node, "insertNode")?.ok_or_else(|| hierarchy(ctx))?;
    let a = Point::read(ctx, r, true)?;
    let start = a.id.ok_or_else(|| hierarchy(ctx))?;
    let ty = kind(ctx, start);
    if matches!(ty, 7 | 8) || n == start {
        return Err(hierarchy(ctx));
    }
    let split = matches!(ty, 3 | 4);
    let (p, before) = if split {
        (
            parent(ctx, start).ok_or_else(|| hierarchy(ctx))?,
            Some(start),
        )
    } else {
        let before = host_state(ctx)
            .doc
            .borrow()
            .get(start)
            .children
            .get(a.offset)
            .copied();
        (start, before)
    };
    mutations::validate(ctx, p, n, before, None)?;
    let mut reference = if split {
        invoke(ctx, &a.node, "splitText", &[Num(a.offset as f64)])?
    } else if let Some(id) = before {
        wrap(ctx, id)?
    } else {
        Null
    };
    if id(ctx, &reference) == Some(n) {
        reference = ctx.member_get(&reference, "nextSibling")?;
    }
    if let Some(old) = parent(ctx, n) {
        let el = wrap(ctx, old)?;
        invoke(ctx, &el, "removeChild", std::slice::from_ref(node))?;
    }
    let i = match id(ctx, &reference).and_then(|id| index(ctx, id)) {
        Some((_, i)) => i,
        None => length(ctx, p)?,
    };
    let count = if kind(ctx, n) == 11 {
        length(ctx, n)?
    } else {
        1
    };
    let el = wrap(ctx, p)?;
    invoke(ctx, &el, "insertBefore", &[node.clone(), reference])?;
    let (a, b) = pair(ctx, r)?;
    if a.same(ctx, &b) {
        Point {
            node: el,
            id: Some(p),
            offset: i + count,
        }
        .set(ctx, r, false)?;
    }
    Ok(())
}
fn surround(ctx: &mut Ctx, r: &Value, node: &Value) -> Js {
    let id = required(ctx, node, "surroundContents")?.ok_or_else(|| invalid(ctx))?;
    let (a, b) = pair(ctx, r)?;
    let (Some(sc), Some(ec)) = (a.id, b.id) else {
        return Err(invalid(ctx));
    };
    let ca = common(ctx, sc, ec).ok_or_else(|| wrong(ctx))?;
    for mut n in [sc, ec] {
        while n != ca {
            if !matches!(kind(ctx, n), 3 | 4) {
                return Err(exception(
                    ctx,
                    "InvalidStateError",
                    "The range partially contains a non-Text node.",
                ));
            }
            n = parent(ctx, n).ok_or_else(|| invalid(ctx))?;
        }
    }
    if matches!(kind(ctx, id), 9..=11) {
        return Err(invalid(ctx));
    }
    let frag = transfer(ctx, r, true)?;
    while let Some(child) = {
        let first = host_state(ctx)
            .doc
            .borrow()
            .get(id)
            .children
            .first()
            .copied();
        first
    } {
        let v = wrap(ctx, child)?;
        invoke(ctx, node, "removeChild", &[v])?;
    }
    insert(ctx, r, node)?;
    invoke(ctx, node, "appendChild", &[frag])?;
    boundary(ctx, r.clone(), "selectNode", std::slice::from_ref(node))
}
fn bounds(ctx: &mut Ctx, a: &Point, b: &Point) -> Js {
    let Some(n) = a.id else {
        return points::rect(ctx, 0., 0., 0., 0.);
    };
    let Some((x, y, h)) = points::geometry(ctx, n, a.offset as f64) else {
        return points::rect(ctx, 0., 0., 0., 0.);
    };
    if a.id == b.id {
        let end = points::geometry(ctx, n, b.offset as f64).map_or(x, |v| v.0);
        return points::rect(ctx, x.min(end), y, (end - x).abs(), h);
    }
    let state = host_state(ctx);
    let rect = state.layout_rects.borrow().get(&n.0).copied();
    if let Some((left, top, w, h)) = rect {
        return points::rect(
            ctx,
            (left - state.viewport_scroll_x.get()).into(),
            (top - state.viewport_scroll_y.get()).into(),
            w.into(),
            h.into(),
        );
    }
    points::rect(ctx, x, y, 0., h)
}
fn selected_math_character(ctx: &mut Ctx, n: NodeId, raw: &Value) -> Option<char> {
    let Value::Str(s) = raw else {
        return None;
    };
    let mapped = style::math_auto(s)?;
    let parent = parent(ctx, n)?;
    crate::style_query::with_computed_style(&host_state(ctx), parent, |cs| {
        cs.filter(|s| s.text_transform == style::TextTransform::MathAuto)
            .map(|_| mapped)
    })
}
fn text_part(ctx: &mut Ctx, n: NodeId, bounds: Option<(usize, usize)>, selected: bool) -> Js {
    let raw = call(ctx, "__textContent", &[num(n)])?;
    // DOM offsets refer to the source. Replace a selected BMP character
    // only after testing those offsets, as its italic form may be non-BMP.
    if selected && bounds.is_none_or(|(lo, hi)| lo == 0 && hi > 0) {
        if let Some(mapped) = selected_math_character(ctx, n, &raw) {
            return Ok(Value::str(mapped.to_string()));
        }
    }
    match bounds {
        None => Ok(raw),
        Some((lo, hi)) => character::slice(ctx, &raw, lo, hi),
    }
}
pub(super) fn stringify(ctx: &mut Ctx, r: &Value, selected: bool) -> Js {
    let (a, b) = pair(ctx, r)?;
    let (Some(start), Some(end)) = (a.id, b.id) else {
        return Ok(Value::str(""));
    };
    if start == end && kind(ctx, start) == 3 {
        return text_part(
            ctx,
            start,
            Some((a.offset.min(b.offset), a.offset.max(b.offset))),
            selected,
        );
    }
    let Some(root) = common(ctx, start, end) else {
        return Ok(Value::str(""));
    };
    let mut out = String::new();
    for part in plan(ctx, root, &a, &b, false)? {
        let (n, bounds) = match part {
            Part::Whole(n) => (n, None),
            Part::Text(n, lo, hi) => (n, Some((lo, hi))),
            _ => continue,
        };
        if matches!(kind(ctx, n), 3 | 4) {
            let value = text_part(ctx, n, bounds, selected)?;
            out.push_str(&ctx.coerce_string(&value)?);
        }
    }
    Ok(Value::str(out))
}

fn run(ctx: &mut Ctx, r: Value, op: &str, args: &[Value]) -> Js {
    match op {
        "createContextualFragment" => contextual(ctx, args),
        "cloneContents" | "extractContents" => transfer(ctx, &r, op == "extractContents"),
        "deleteContents" => transfer(ctx, &r, true).map(|_| Undefined),
        "insertNode" => insert(ctx, &r, arg(args, 0)).map(|_| Undefined),
        "surroundContents" => surround(ctx, &r, arg(args, 0)),
        "cloneRange" => {
            let (a, b) = pair(ctx, &r)?;
            let copy = create(ctx)?;
            assign(ctx, &copy, &a, &b)?;
            Ok(copy)
        }
        "toString" => stringify(ctx, &r, false),
        _ => {
            let (a, b) = pair(ctx, &r)?;
            let rect = bounds(ctx, &a, &b)?;
            Ok(if op == "getClientRects" {
                ctx.make_array(vec![rect])
            } else {
                rect
            })
        }
    }
}
pub(super) fn install(ctx: &mut Ctx, p: &Value) -> Js<()> {
    noop(ctx, p, "detach")?;
    methods(
        ctx,
        p,
        &[
            ("extractContents", 0),
            ("deleteContents", 0),
            ("cloneContents", 0),
            ("insertNode", 1),
            ("surroundContents", 1),
            ("cloneRange", 0),
            ("createContextualFragment", 1),
            ("toString", 0),
            ("getClientRects", 0),
            ("getBoundingClientRect", 0),
        ],
        run,
    )
}
