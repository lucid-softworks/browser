//! Viewport hit testing and caret geometry shared with Range.
use super::*;
use creation::document::wrap;
use dom::{NodeData, NodeId};

pub(super) fn rect(ctx: &mut Ctx, x: f64, y: f64, w: f64, h: f64) -> Js {
    let ctor = global(ctx, "DOMRect")?;
    let p = ctx.member_get(&ctor, "prototype")?;
    let obj = ctx.new_object_with_proto(&p);
    for (k, n) in [
        ("x", x),
        ("y", y),
        ("width", w),
        ("height", h),
        ("top", y.min(y + h)),
        ("right", x.max(x + w)),
        ("bottom", y.max(y + h)),
        ("left", x.min(x + w)),
    ] {
        ctx.member_set(&obj, k, Num(n))?;
    }
    let f = ctx.new_native_fn(
        "toJSON",
        0,
        Rc::new(|ctx, obj, _| {
            let out = object(ctx, &[])?;
            for k in [
                "x", "y", "width", "height", "top", "right", "bottom", "left",
            ] {
                let v = ctx.member_get(&obj, k)?;
                ctx.member_set(&out, k, v)?;
            }
            Ok(out)
        }),
    );
    ctx.member_set(&obj, "toJSON", f)?;
    Ok(obj)
}
pub(super) fn geometry(ctx: &mut Ctx, id: NodeId, offset: f64) -> Option<(f64, f64, f64)> {
    let state = host_state(ctx);
    crate::forced_layout::ensure_layout_fresh(&state);
    let doc = state.doc.borrow();
    let node = doc.get(id);
    let rects = state.layout_rects.borrow();
    let &(x, y, w, h) = rects.get(&id.0).or_else(|| rects.get(&node.parent?.0))?;
    let fraction = match &node.data {
        NodeData::Text(s) if !s.is_empty() => {
            (offset / s.encode_utf16().count() as f64).clamp(0., 1.)
        }
        _ => 0.,
    };
    Some((
        (x - state.viewport_scroll_x.get()) as f64 + w as f64 * fraction,
        (y - state.viewport_scroll_y.get()) as f64,
        h as f64,
    ))
}
fn caret(ctx: &mut Ctx, id: NodeId, x: f64) -> Js {
    let state = host_state(ctx);
    let offset = match (
        &state.doc.borrow().get(id).data,
        state.layout_rects.borrow().get(&id.0),
    ) {
        (NodeData::Text(s), Some(&(left, _, w, _))) if w > 0. => {
            let len = s.encode_utf16().count() as f64;
            ((x - left as f64) * len / w as f64).round().clamp(0., len)
        }
        _ => 0.,
    };
    let geom = if let Some((x, y, h)) = geometry(ctx, id, offset) {
        object(ctx, &[("x", Num(x)), ("top", Num(y)), ("height", Num(h))])?
    } else {
        Null
    };
    let node = wrap(ctx, id)?;
    let ctor = global(ctx, "CaretPosition")?;
    ctx.construct_value(ctor, &[node, Num(offset), geom])
}
fn dimension(ctx: &mut Ctx, key: &str, fallback: &str) -> Js<f64> {
    let v = number(ctx, &ctx.global_this(), key)?;
    if v > 0. {
        return Ok(v);
    }
    let doc = global(ctx, "document")?;
    let el = ctx.member_get(&doc, "documentElement")?;
    Ok(number(ctx, &el, fallback).unwrap_or_default().max(0.))
}
pub(super) fn hit(ctx: &mut Ctx, scope: Option<NodeId>, op: &str, args: &[Value]) -> Js {
    let _host = enter_host(ctx);
    let position = op == "caretPositionFromPoint";
    if position && args.len() < 2 {
        return Err(ctx.make_error("TypeError",format!("Failed to execute 'caretPositionFromPoint' on 'Document': 2 arguments required, but only {} present.",args.len())));
    }
    let x = ctx.coerce_number(arg(args, 0))?;
    let y = ctx.coerce_number(arg(args, 1))?;
    let finite = x.is_finite() && y.is_finite();
    if position && !finite {
        return Err(ctx.make_error("TypeError","Failed to execute 'caretPositionFromPoint' on 'Document': argument is not a finite number."));
    }
    let outside = finite
        && (x < 0.
            || y < 0.
            || x >= dimension(ctx, "innerWidth", "clientWidth")?
            || y >= dimension(ctx, "innerHeight", "clientHeight")?);
    let state = host_state(ctx);
    let mut node = if finite && !outside {
        crate::forced_layout::ensure_layout_fresh(&state);
        state.hit_regions.borrow().node_at(
            x as f32 + state.viewport_scroll_x.get(),
            y as f32 + state.viewport_scroll_y.get(),
        )
    } else {
        None
    };
    if position || op == "caretRangeFromPoint" {
        if outside {
            return Ok(Null);
        }
        let pos = match node {
            Some(id) => caret(ctx, id, x)?,
            None => Null,
        };
        if position {
            return Ok(pos);
        }
        let (node, offset) = if matches!(pos, Null) {
            let doc = global(ctx, "document")?;
            let mut root = ctx.member_get(&doc, "documentElement")?;
            if !root.boolean_value(ctx) {
                root = ctx.member_get(&doc, "body")?;
            }
            if !root.boolean_value(ctx) {
                return Ok(Null);
            }
            (root, Num(0.))
        } else {
            (
                ctx.member_get(&pos, "offsetNode")?,
                ctx.member_get(&pos, "offset")?,
            )
        };
        let ctor = global(ctx, "Range")?;
        let range = ctx.construct_value(ctor, &[])?;
        let args = [node, offset];
        invoke(ctx, &range, "setStart", &args)?;
        invoke(ctx, &range, "setEnd", &args)?;
        return Ok(range);
    }
    if let Some(id) = node {
        if let Some(shape) = svg_interfaces::members::graphics::hit_node(ctx, id, x, y)? {
            node = Some(shape);
        }
    }
    // A document sees a shadow tree through its host. A shadow root
    // also sees nodes in its own tree and enclosing scopes, including
    // light children distributed through slots.
    if let Some(id) = node {
        let doc = state.doc.borrow();
        let mut visible_roots = Vec::new();
        let mut current = scope;
        while let Some(root) = current {
            visible_roots.push(root);
            current = doc
                .get(root)
                .parent
                .and_then(|host| doc.containing_shadow_root(host));
        }
        let mut target = id;
        while let Some(root) = doc.containing_shadow_root(target) {
            if visible_roots.contains(&root) {
                break;
            }
            let Some(host) = doc.get(root).parent else {
                break;
            };
            target = host;
        }
        node = Some(target);
    }
    // CSSOM View falls back to the root when the point is in the
    // viewport but outside all element boxes.
    if node.is_none() && finite && !outside && scope.is_none() {
        let doc = state.doc.borrow();
        node = doc
            .get(doc.root())
            .children
            .iter()
            .copied()
            .find(|id| matches!(doc.get(*id).data, NodeData::Element(_)));
    }
    let mut elements = vec![];
    while let Some(id) = node {
        let element = {
            let doc = state.doc.borrow();
            let current = doc.get(id);
            node = current.parent;
            !current.is_shadow_root && matches!(current.data, NodeData::Element(_))
        };
        if element {
            let el = wrap(ctx, id)?;
            if op == "elementFromPoint" {
                return Ok(el);
            }
            elements.push(el);
        }
    }
    Ok(if op == "elementFromPoint" {
        Null
    } else {
        ctx.make_array(elements)
    })
}
fn canonical(label: &str) -> Option<&'static str> {
    Some(match label.trim().to_ascii_lowercase().as_str() {
        "utf-8" | "utf8" | "unicode-1-1-utf-8" => "UTF-8",
        "windows-1252" | "cp1252" | "x-cp1252" | "iso-8859-1" | "latin1" | "ascii" | "us-ascii" => {
            "windows-1252"
        }
        "iso-8859-2" | "latin2" | "l2" => "ISO-8859-2",
        "windows-1251" => "windows-1251",
        "koi8-r" => "KOI8-R",
        "shift_jis" | "sjis" => "Shift_JIS",
        "euc-jp" => "EUC-JP",
        "euc-kr" => "EUC-KR",
        "gbk" | "gb2312" => "GBK",
        "big5" => "Big5",
        "utf-16" | "utf-16le" => "UTF-16LE",
        "utf-16be" => "UTF-16BE",
        _ => return None,
    })
}
fn encoding(ctx: &mut Ctx) -> &'static str {
    let state = host_state(ctx);
    let doc = state.doc.borrow();
    let mut stack = vec![doc.root()];
    if let Some(name) = doc.source_encoding {
        return name;
    }
    let mut first = false;
    let mut fallback = None;
    while let Some(id) = stack.pop() {
        let node = doc.get(id);
        stack.extend(node.children.iter().rev().copied());
        let NodeData::Element(el) = &node.data else {
            continue;
        };
        if !el.tag.eq_ignore_ascii_case("meta") {
            continue;
        }
        if !first {
            if let Some(v) = el.attrs.get("charset") {
                first = true;
                if let Some(label) = canonical(v) {
                    return label;
                }
            }
        }
        if fallback.is_none()
            && el
                .attrs
                .get("http-equiv")
                .is_some_and(|v| v.eq_ignore_ascii_case("content-type"))
        {
            if let Some(content) = el.attrs.get("content") {
                let content = content.to_ascii_lowercase();
                fallback = content
                    .split_once("charset")
                    .and_then(|(_, tail)| tail.trim_start().strip_prefix('='))
                    .and_then(|v| {
                        v.trim_start()
                            .split(|c: char| c == ';' || c.is_whitespace())
                            .next()
                    })
                    .and_then(canonical);
            }
        }
    }
    fallback.unwrap_or("UTF-8")
}
pub(crate) fn install(ctx: &mut Ctx) -> Js<()> {
    let g = ctx.global_this();
    let doc = global(ctx, "document")?;
    let ctor = constructor(ctx, "CaretPosition", 3, |ctx, obj, args| {
        for (i, key) in ["offsetNode", "offset", "_geom"].into_iter().enumerate() {
            ctx.member_set(obj, key, arg(args, i).clone())?;
        }
        Ok(Undefined)
    })?;
    hidden(ctx, &g, "CaretPosition", ctor.clone())?;
    let p = ctx.member_get(&ctor, "prototype")?;
    methods(ctx, &p, &[("getClientRect", 0)], |ctx, obj, _, _| {
        let geom = ctx.member_get(&obj, "_geom")?;
        if !geom.boolean_value(ctx) {
            return rect(ctx, 0., 0., 0., 0.);
        }
        let x = number(ctx, &geom, "x")?;
        let y = number(ctx, &geom, "top")?;
        let h = number(ctx, &geom, "height")?;
        rect(ctx, x, y, 0., h)
    })?;
    for op in [
        "elementFromPoint",
        "elementsFromPoint",
        "caretPositionFromPoint",
        "caretRangeFromPoint",
    ] {
        let f = ctx.new_native_fn(op, 2, Rc::new(move |ctx, _, args| hit(ctx, None, op, args)));
        hidden(ctx, &doc, op, f)?;
    }
    let f = ctx.new_native_fn("hasFocus", 0, Rc::new(|_, _, _| Ok(Bool(true))));
    hidden(ctx, &doc, "hasFocus", f)?;
    ctx.member_set(&doc, "visibilityState", Value::str("visible"))?;
    ctx.member_set(&doc, "hidden", Bool(false))?;
    for key in [
        "activeElement",
        "characterSet",
        "charset",
        "inputEncoding",
        "compatMode",
        "scrollingElement",
    ] {
        let f = ctx.new_native_fn(
            key,
            0,
            Rc::new(move |ctx, _, _| {
                let doc = global(ctx, "document")?;
                match key {
                    "activeElement" => focus::active(ctx, None),
                    "scrollingElement" => scroll::scrolling_element(ctx, &doc),
                    "compatMode" => Ok(Value::str(if host_state(ctx).doc.borrow().quirks_mode {
                        "BackCompat"
                    } else {
                        "CSS1Compat"
                    })),
                    _ => Ok(Value::str(encoding(ctx))),
                }
            }),
        );
        ctx.define_accessor_value(&doc, key, Some(f), None, true);
    }
    Ok(())
}
