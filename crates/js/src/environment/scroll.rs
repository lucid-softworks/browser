//! CSSOM View scrolling. Track numeric arena ids so a scrolled, detached
//! element can still be collected. Re-clamp offsets when layout changes.
use super::*;
use dom::NodeId;
use indexmap::IndexSet;
pub(crate) mod quads;
#[derive(Default)]
struct Scrolled {
    tracked: RefCell<IndexSet<NodeId>>,
    pending: RefCell<IndexSet<NodeId>>,
    finished: RefCell<IndexSet<NodeId>>,
}
fn scrolled(ctx: &Ctx) -> Rc<Scrolled> {
    ctx.realm_resource_for_host::<Scrolled>(&ctx.global_this())
        .unwrap()
}
fn metric(ctx: &mut Ctx, el: &Value, k: &str) -> f64 {
    number(ctx, el, k)
        .ok()
        .filter(|n| n.is_finite())
        .unwrap_or_default()
}
fn style(ctx: &mut Ctx, el: &Value) -> Js {
    call(ctx, "getComputedStyle", std::slice::from_ref(el))
}
fn css(ctx: &mut Ctx, s: &Value, k: &str) -> String {
    if s.as_obj().is_none() {
        return String::new();
    }
    if let Ok(Value::Str(v)) = ctx.member_get(s, k) {
        if !v.is_empty() {
            return v.to_string();
        }
    }
    match invoke(ctx, s, "getPropertyValue", &[Value::str(k)]) {
        Ok(Value::Str(v)) => v.to_string(),
        _ => String::new(),
    }
}
fn positioned(ctx: &mut Ctx, el: &Value) -> bool {
    let s = style(ctx, el).unwrap_or(Null);
    !matches!(css(ctx, &s, "position").as_str(), "" | "static")
}
fn inset(ctx: &mut Ctx, el: &Value, s: &Value, k: &str) -> Option<f64> {
    let mut text = css(ctx, s, k);
    if text.is_empty() {
        let inline = ctx.member_get(el, "style").ok()?;
        text = css(ctx, &inline, k);
    }
    call(ctx, "parseFloat", &[Value::str(text)])
        .ok()?
        .as_num_opt()
        .filter(|n| n.is_finite())
}
fn overflow(ctx: &mut Ctx, el: &Value, vertical: bool, sticky: bool) -> Js<bool> {
    let s = style(ctx, el)?;
    let key = if vertical { "overflow-y" } else { "overflow-x" };
    let mut value = css(
        ctx,
        &s,
        if sticky {
            key
        } else if vertical {
            "overflowY"
        } else {
            "overflowX"
        },
    );
    if sticky && matches!(value.as_str(), "" | "visible") {
        value = css(ctx, &s, "overflow")
    }
    if value.is_empty() || sticky && value == "visible" {
        let s = ctx.member_get(el, "style")?;
        value = css(ctx, &s, key);
        if value.is_empty() {
            value = css(ctx, &s, "overflow")
        }
    }
    Ok(!matches!(value.as_str(), "" | "visible" | "clip"))
}
pub(crate) fn sticky(ctx: &mut Ctx, el: &Value, vertical: bool, fallback: Value) -> Js {
    let Ok(s) = style(ctx, el) else {
        return Ok(fallback);
    };
    if css(ctx, &s, "position") != "sticky" {
        return Ok(fallback);
    }
    let parent = ctx.member_get(el, "parentElement")?;
    if parent.as_obj().is_none() {
        return Ok(fallback);
    }
    let (offset, size, client, scroll, start, end) = if vertical {
        (
            "offsetTop",
            "offsetHeight",
            "clientHeight",
            "scrollTop",
            "top",
            "bottom",
        )
    } else {
        (
            "offsetLeft",
            "offsetWidth",
            "clientWidth",
            "scrollLeft",
            "left",
            "right",
        )
    };
    let mut scroller = parent.clone();
    let mut ancestor = None;
    let limit = host_state(ctx).doc.borrow().len();
    for _ in 0..limit {
        if scroller.as_obj().is_none() {
            return Ok(fallback);
        }
        if overflow(ctx, &scroller, vertical, true)? {
            break;
        }
        if ancestor.is_none() && positioned(ctx, &scroller) {
            ancestor = Some(scroller.clone())
        }
        scroller = ctx.member_get(&scroller, "parentElement")?;
    }
    // Layout already positioned the sticky box against the initial
    // scrollport. A sibling's trailing edge cannot reconstruct the
    // normal position of a grid item or a wrapped inline.
    let scroll = metric(ctx, &scroller, scroll);
    if scroll == 0. {
        return Ok(fallback);
    }
    let previous = ctx.member_get(el, "previousElementSibling")?;
    let origin = metric(ctx, &parent, offset);
    let mut result = if previous.as_obj().is_some() {
        metric(ctx, &previous, offset)
            + metric(ctx, &previous, size)
            + if positioned(ctx, &parent) { origin } else { 0. }
    } else {
        origin
    };
    let size = metric(ctx, el, size);
    if let Some(start) = inset(ctx, el, &s, start) {
        result = result.max(scroll + start)
    } else if let Some(end) = inset(ctx, el, &s, end) {
        result = result.min(scroll + metric(ctx, &scroller, client) - end - size)
    }
    result = result
        .min(origin + metric(ctx, &parent, client) - size)
        .max(origin);
    if let Some(ancestor) = ancestor {
        result -= metric(ctx, &ancestor, offset)
    }
    Ok(Num(result))
}
// CSSOM View delegates scrolling to the viewport on the root in standards
// mode, or the body in quirks mode unless it can scroll independently.
pub(crate) fn viewport_owner(ctx: &mut Ctx, id: NodeId) -> bool {
    let state = host_state(ctx);
    let root = {
        let doc = state.doc.borrow();
        if !wrappers::uses_viewport_client_size(&doc, id) {
            return false;
        }
        if !doc.quirks_mode {
            return true;
        }
        doc.get(id).parent.expect("quirks body has a parent")
    };
    crate::style_query::with_cascade_map(&state, |_, map| {
        let (Some(html), Some(body)) = (map.get(&root), map.get(&id)) else {
            return true;
        };
        if matches!(
            body.display,
            style::Display::None | style::Display::Contents
        ) || matches!(
            html.display,
            style::Display::None | style::Display::Contents
        ) {
            return true;
        }
        // Root overflow:clip counts as hidden for scrollingElement.
        !["overflow-x", "overflow-y"].iter().any(|axis| {
            html.get_property(axis) != "visible"
                && !matches!(body.get_property(axis).as_str(), "visible" | "clip")
        })
    })
}

pub(super) fn scrolling_element(ctx: &mut Ctx, doc: &Value) -> Js {
    if !host_state(ctx).doc.borrow().quirks_mode {
        return ctx.member_get(doc, "documentElement");
    }
    let body = ctx.member_get(doc, "body")?;
    if body.as_obj().is_none() {
        return Ok(Null);
    }
    let id = aria::receiver(ctx, &body)?;
    if viewport_owner(ctx, id) {
        Ok(body)
    } else {
        Ok(Null)
    }
}

/// Reveal the caret in a focused single-line editor without moving the page.
pub(super) fn reveal_selection(ctx: &mut Ctx, el: &Value, end: usize) -> Js<()> {
    let node = aria::receiver(ctx, el)?;
    if focused_node() != Some(node.0) {
        return Ok(());
    }
    let state = host_state(ctx);
    let caret = crate::style_query::with_metric_styles(&state, Some(node), |doc, styles| {
        let dom::NodeData::Element(input) = &doc.get(node).data else {
            return None;
        };
        if input.tag != "input" || !dom::is_editable_text_field(doc, node) {
            return None;
        }
        let cs = styles.get(&node)?;
        let text = super::input::value(input);
        let prefix: Vec<_> = text.encode_utf16().take(end).collect();
        let advance = crate::forced_layout::editor_advance(cs, &String::from_utf16_lossy(&prefix));
        let vertical = cs.writing_mode != style::WritingMode::HorizontalTb;
        let padding = if vertical {
            cs.padding.top + cs.padding.bottom
        } else {
            cs.padding.left + cs.padding.right
        };
        Some((
            vertical,
            cs.writing_mode.inline_reversed(cs.direction),
            f64::from(advance),
            f64::from(padding),
        ))
    });
    if let Some((vertical, reverse, pos, padding)) = caret {
        let axis = if vertical { "scrollTop" } else { "scrollLeft" };
        let size = if vertical {
            "clientHeight"
        } else {
            "clientWidth"
        };
        let port = (metric(ctx, el, size) - padding).max(0.);
        let old = metric(ctx, el, axis).abs();
        let target = old.clamp((pos - port).max(0.), pos.max(0.));
        ctx.member_set(el, axis, Num(if reverse { -target } else { target }))?;
    }
    Ok(())
}

fn access(ctx: &mut Ctx, obj: Value, vertical: bool, set: bool, args: &[Value]) -> Js {
    let node = aria::receiver(ctx, &obj)?;
    if viewport_owner(ctx, node) {
        if set {
            let value = Num(ctx.coerce_number(arg(args, 0))?);
            let coords = if vertical {
                [Undefined, value]
            } else {
                [value, Undefined]
            };
            return viewport::scroll(ctx, Undefined, "scrollTo", &coords);
        }
        let state = host_state(ctx);
        return Ok(Num(f64::from(if vertical {
            state.viewport_scroll_y.get()
        } else {
            state.viewport_scroll_x.get()
        })));
    }
    let (key, size, client) = if vertical {
        ("__scrollTopVal", "sh", "ch")
    } else {
        ("__scrollLeftVal", "sw", "cw")
    };
    let v = if set {
        ctx.coerce_number(arg(args, 0))?
    } else {
        metric(ctx, &obj, key)
    };
    let id = Num(node.0 as f64);
    let mut range = 0.;
    let editor = v != 0. && dom::is_editable_text_field(&host_state(ctx).doc.borrow(), node);
    let value = if v.is_finite()
        && v != 0.
        && (editor || overflow(ctx, &obj, vertical, false).unwrap_or(true))
    {
        let m = call(ctx, "__elemMetrics", std::slice::from_ref(&id))?;
        range = (metric(ctx, &m, size) - metric(ctx, &m, client)).max(0.);
        let reversed =
            crate::style_query::with_metric_styles(&host_state(ctx), Some(node), |_, styles| {
                styles.get(&node).is_some_and(|cs| {
                    let (left, up) = crate::primitives::reversed_scroll_axes(cs).0;
                    if vertical {
                        up
                    } else {
                        left
                    }
                })
            });
        if reversed {
            v.clamp(-range, 0.)
        } else {
            v.clamp(0., range)
        }
    } else {
        0.
    };
    if set {
        let changed = metric(ctx, &obj, key) != value;
        hidden(ctx, &obj, key, Num(value))?;
        let ids = scrolled(ctx);
        ids.tracked.borrow_mut().insert(node);
        if changed {
            let x = metric(ctx, &obj, "__scrollLeftVal") as f32;
            let y = metric(ctx, &obj, "__scrollTopVal") as f32;
            update_marker_target(ctx, node, (x, y));
            let state = host_state(ctx);
            if !vertical {
                let column =
                    crate::style_query::with_metric_styles(&state, Some(node), |_, styles| {
                        let s = styles.get(&node)?;
                        s.column_markers.as_ref()?;
                        let count = s.column_count.unwrap_or(1).max(1);
                        let width = state.layout_rects.borrow().get(&node.0)?.2
                            - s.border.left
                            - s.border.right
                            - s.padding.left
                            - s.padding.right;
                        let step = (width + s.column_gap) / count as f32;
                        Some(if range > 0. && value.abs() >= range {
                            usize::MAX
                        } else {
                            (x.abs() / step.max(1.)).round() as usize
                        })
                    });
                if let Some(column) = column {
                    let mut doc = state.doc.borrow_mut();
                    std::sync::Arc::make_mut(&mut doc.scroll_column_target).insert(node, column);
                    state.bump_dom_version();
                }
            }
            let enabled =
                crate::style_query::with_metric_styles(&state, Some(node), |doc, styles| {
                    let s = styles.get(&node)?;
                    s.scroll_buttons.as_ref()?;
                    let mut flags = doc
                        .scroll_button_enabled
                        .get(&node)
                        .copied()
                        .unwrap_or([false, false, true, true]);
                    let inline = vertical != (s.writing_mode == style::WritingMode::HorizontalTb);
                    let start = usize::from(inline);
                    flags[start] = value != 0.;
                    flags[3 - start] = value == 0. || value.abs() < range;
                    Some(flags)
                });
            if let Some(flags) = enabled {
                let mut doc = state.doc.borrow_mut();
                if doc.scroll_button_enabled.get(&node) != Some(&flags) {
                    std::sync::Arc::make_mut(&mut doc.scroll_button_enabled).insert(node, flags);
                    state.bump_dom_version();
                }
            }
            ids.pending.borrow_mut().insert(node);
            ids.finished.borrow_mut().insert(node);
        }
        Ok(Undefined)
    } else {
        Ok(Num(value))
    }
}
pub(super) fn viewport_markers(ctx: &mut Ctx, offset: (f32, f32)) {
    let state = host_state(ctx);
    let root = state.doc.borrow().root();
    crate::forced_layout::ensure_layout_fresh(&state);
    update_marker_target(ctx, root, offset);
}

fn update_marker_target(ctx: &mut Ctx, owner: NodeId, offset: (f32, f32)) {
    let state = host_state(ctx);
    let selected = crate::style_query::with_metric_styles(&state, None, |doc, styles| {
        let mut targets = Vec::new();
        if styles.get(&owner).is_some_and(|s| s.marker_group.is_some()) {
            targets = style::overflow::marker_targets(doc, styles, owner);
        }
        for (_, target, scroller) in style::overflow::link_groups(doc, styles)
            .into_iter()
            .flatten()
        {
            if scroller == owner {
                targets.push(target);
            }
        }
        // An existing destination may acquire a link after the scroll
        // (including when a group is created by a class change).
        if targets.is_empty() && owner != doc.root() {
            let mut pending = doc.get(owner).children.clone();
            while let Some(id) = pending.pop() {
                if matches!(&doc.get(id).data,dom::NodeData::Element(el) if el.id().is_some()) {
                    targets.push(id);
                }
                if !styles.get(&id).is_some_and(|s| s.overflow_scrollport) {
                    pending.extend(doc.get(id).children.iter().copied());
                }
            }
        }
        if targets.is_empty() {
            return None;
        }
        let rects = state.layout_rects.borrow();
        let (left, top, w, h) = if owner == doc.root() {
            let (w, h, _) = style::viewport_metrics();
            (0., 0., w, h)
        } else {
            *rects.get(&owner.0)?
        };
        let (old_x, old_y) = state
            .applied_scroll
            .borrow()
            .get(&owner.0)
            .copied()
            .unwrap_or_default();
        let (x, y) = (left + offset.0 - old_x, top + offset.1 - old_y);
        let distance = |&(tx, ty, _, _): &(f32, f32, f32, f32)| {
            ((tx - x) / w.max(1.)).hypot((ty - y) / h.max(1.))
        };
        targets
            .into_iter()
            .filter_map(|target| {
                let rect = rects.get(&target.0)?;
                Some((target, distance(rect)))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(target, _)| target)
    });
    if let Some(target) = selected {
        let mut doc = state.doc.borrow_mut();
        if doc.scroll_marker_targets.get(&owner) != Some(&target) {
            std::sync::Arc::make_mut(&mut doc.scroll_marker_targets).insert(owner, target);
            state.bump_dom_version();
        }
    }
}

pub(crate) fn block_progress(ctx: &mut Ctx, id: NodeId) -> Option<f32> {
    let obj = call(ctx, "__cachedNode", &[Num(id.0 as f64)]).ok()?;
    let range = metric(ctx, &obj, "scrollHeight") - metric(ctx, &obj, "clientHeight");
    (range > 0.).then(|| (metric(ctx, &obj, "scrollTop") / range) as f32)
}

fn fire(ctx: &mut Ctx, el: &Value) -> Js {
    let raw = ctx.member_get(el, "__node")?;
    if let Some(id) = wrappers::node_id(ctx, &raw) {
        scrolled(ctx).pending.borrow_mut().shift_remove(&id);
    }
    crate::events::dispatch::scroll_event(ctx, Some(el), "scroll")
}

/// Direct scrollLeft/scrollTop assignments queue one scroll notification per
/// frame. Scroll methods already dispatch their scroll event on completion.
/// Dispatch scrollend once per target after both axes have been committed.
pub(crate) fn take_notifications(ctx: &Ctx) -> (IndexSet<NodeId>, IndexSet<NodeId>) {
    let ids = scrolled(ctx);
    (ids.pending.take(), ids.finished.take())
}
pub(crate) fn notify(ctx: &mut Ctx, id: NodeId, kind: &str) -> Js {
    let el = call(ctx, "__cachedNode", &[Num(id.0 as f64)])?;
    if el.as_obj().is_none() || !flag(ctx, &el, "isConnected")? {
        return Ok(Undefined);
    }
    crate::events::dispatch::scroll_event(ctx, Some(&el), kind)
}
fn scroll(ctx: &mut Ctx, el: Value, op: &'static str, args: &[Value]) -> Js {
    let input = arg(args, 0);
    let mut changed = false;
    for (i, (k, key)) in [("left", "scrollLeft"), ("top", "scrollTop")]
        .into_iter()
        .enumerate()
    {
        let old = metric(ctx, &el, key);
        let v = if input.as_obj().is_some() {
            let value = ctx.member_get(input, k)?;
            if matches!(value, Undefined | Null) {
                continue;
            }
            value
        } else {
            arg(args, i).clone()
        };
        let v = ctx.coerce_number(&v)?;
        let v = if v.is_nan() { 0. } else { v };
        ctx.member_set(&el, key, Num(if op == "scrollBy" { old + v } else { v }))?;
        changed |= metric(ctx, &el, key) != old;
    }
    if changed {
        fire(ctx, &el)?;
    }
    Ok(Undefined)
}
fn wheel(ctx: &mut Ctx, _: Value, args: &[Value]) -> Js {
    let property = if arg(args, 2).boolean_value(ctx) {
        "scrollLeft"
    } else {
        "scrollTop"
    };
    let delta = ctx.coerce_number(arg(args, 1))?;
    for id in items(ctx, arg(args, 0))? {
        // The engine applies the wheel delta to the viewport when no
        // nested scroller consumed it. Avoid queueing the same delta twice.
        if wrappers::node_id(ctx, &id).is_some_and(|n| viewport_owner(ctx, n)) {
            continue;
        }
        let el = call(ctx, "__nodeFor", &[id])?;
        let old = metric(ctx, &el, property);
        ctx.member_set(&el, property, Num(old + delta))?;
        if metric(ctx, &el, property) != old {
            fire(ctx, &el)?;
            return Ok(Bool(true));
        }
    }
    Ok(Bool(false))
}
/// Resolve the nearest owning scroller in the current document. Markers
/// scroll only their own group, even when nested inside another scrollport.
pub(crate) fn activate(ctx: &mut Ctx, origin: layout::BoxOrigin) -> Js {
    let state = host_state(ctx);
    if let layout::BoxOrigin::ColumnMarker(owner, index, _) = origin {
        let port = call(ctx, "__nodeFor", &[Num(owner.0 as f64)])?;
        let width = metric(ctx, &port, "clientWidth");
        let offset = crate::style_query::with_metric_styles(&state, Some(owner), |_, styles| {
            styles.get(&owner).map_or(index as f64 * width, |s| {
                let gap = f64::from(s.column_gap);
                let step = (width + gap) / f64::from(s.column_count.unwrap_or(1).max(1));
                let align = s
                    .column_snap_align
                    .as_deref()
                    .unwrap_or("start")
                    .split_whitespace()
                    .next_back()
                    .unwrap_or("start");
                super::focus::delta(index as f64 * step, step - gap, 0., width, align)
            })
        });
        ctx.member_set(&port, "scrollLeft", Num(offset))?;
        let mut doc = state.doc.borrow_mut();
        std::sync::Arc::make_mut(&mut doc.scroll_column_target).insert(owner, index);
        state.bump_dom_version();
        return Ok(Undefined);
    }
    let (target, button) = match origin {
        layout::BoxOrigin::ScrollMarker(id, _) => (id, None),
        layout::BoxOrigin::ScrollButton(id, index) => (id, Some(index)),
        _ => return Ok(Undefined),
    };
    let action = crate::style_query::with_metric_styles(&state, None, |doc, styles| {
        let style = styles.get(&target)?;
        if let Some(index) = button {
            style.scroll_buttons.as_deref()?.get(index)?.as_ref()?;
            let (block, inline) = style.writing_mode.start_edges(style.direction);
            let start = if matches!(index, 0 | 3) {
                block
            } else {
                inline
            };
            let horizontal = matches!(start, style::EdgeSide::Left | style::EdgeSide::Right);
            let backwards =
                matches!(start, style::EdgeSide::Right | style::EdgeSide::Bottom) ^ (index < 2);
            return Some((target, Some((horizontal, backwards))));
        }
        let mut node = doc.get(target).parent;
        while let Some(id) = node {
            if styles
                .get(&id)
                .is_some_and(|s| s.overflow_scrollport && s.marker_group.is_some())
            {
                return Some((id, None));
            }
            node = doc.get(id).parent;
        }
        None
    });
    let Some((owner, direction)) = action else {
        return Ok(Undefined);
    };
    let port = call(ctx, "__nodeFor", &[Num(owner.0 as f64)])?;
    let tabs = crate::style_query::with_metric_styles(&state, None, |_, styles| {
        styles
            .get(&owner)
            .and_then(|s| s.extra_properties.get("scroll-marker-group"))
            .is_some_and(|v| v.ends_with("tabs"))
    });
    if button.is_some() || tabs {
        super::focus::change(ctx, &port)?;
        if focused_node() == Some(owner.0) {
            state.doc.borrow_mut().focused_scroll_control = Some(match button {
                Some(index) => dom::ScrollControl::Button { owner, index },
                None => dom::ScrollControl::Marker { owner, target },
            });
            state.bump_dom_version();
        }
    }
    let (dx, dy) = if let Some((horizontal, backwards)) = direction {
        let extent = metric(
            ctx,
            &port,
            if horizontal {
                "clientWidth"
            } else {
                "clientHeight"
            },
        );
        let delta = (extent * 0.85).round() * if backwards { -1. } else { 1. };
        if horizontal {
            (delta, 0.)
        } else {
            (0., delta)
        }
    } else {
        let el = call(ctx, "__nodeFor", &[Num(target.0 as f64)])?;
        let r = invoke(ctx, &el, "getBoundingClientRect", &[])?;
        let p = invoke(ctx, &port, "getBoundingClientRect", &[])?;
        let align = crate::style_query::with_metric_styles(&state, Some(target), |_, styles| {
            styles
                .get(&target)?
                .extra_properties
                .get("scroll-snap-align")
                .cloned()
        });
        let mut parts = align.as_deref().unwrap_or("start").split_whitespace();
        let block = parts.next().unwrap_or("start");
        let inline = parts.next().unwrap_or(block);
        (
            super::focus::delta(
                metric(ctx, &r, "left"),
                metric(ctx, &r, "width"),
                metric(ctx, &p, "left") + metric(ctx, &port, "clientLeft"),
                metric(ctx, &port, "clientWidth"),
                inline,
            ),
            super::focus::delta(
                metric(ctx, &r, "top"),
                metric(ctx, &r, "height"),
                metric(ctx, &p, "top") + metric(ctx, &port, "clientTop"),
                metric(ctx, &port, "clientHeight"),
                block,
            ),
        )
    };
    scroll(ctx, port, "scrollBy", &[Num(dx), Num(dy)])?;
    if button.is_none() {
        let mut doc = state.doc.borrow_mut();
        if doc.scroll_marker_targets.get(&owner) != Some(&target) {
            std::sync::Arc::make_mut(&mut doc.scroll_marker_targets).insert(owner, target);
            state.bump_dom_version();
        }
    }
    Ok(Undefined)
}

fn offsets(ctx: &mut Ctx, _: Value, _: &[Value]) -> Js {
    let ids = scrolled(ctx);
    let mut out = vec![];
    let snapshot = ids.tracked.borrow().clone();
    for id in snapshot {
        if viewport_owner(ctx, id) {
            ids.tracked.borrow_mut().shift_remove(&id);
            continue;
        }
        let el = call(ctx, "__cachedNode", &[Num(id.0 as f64)])?;
        if el.as_obj().is_none() {
            ids.tracked.borrow_mut().shift_remove(&id);
            continue;
        }
        if flag(ctx, &el, "isConnected")? {
            out.push(format!(
                "{}:{}:{}",
                id.0,
                metric(ctx, &el, "scrollLeft"),
                metric(ctx, &el, "scrollTop")
            ));
        }
    }
    Ok(Value::str(out.join(";")))
}
pub(crate) fn rect(ctx: &mut Ctx, el: Value, op: &'static str, _: &[Value]) -> Js {
    let raw = ctx.member_get(&el, "__node")?;
    let ids = scrolled(ctx);
    let mut args = vec![raw.clone()];
    if !ids.tracked.borrow().is_empty() {
        let state = host_state(ctx);
        let mut id = wrappers::node_id(ctx, &raw);
        let (mut x, mut y) = (0., 0.);
        while let Some(n) = id {
            id = state.doc.borrow().get(n).parent;
            if let Some(p) = id.filter(|p| ids.tracked.borrow().contains(p)) {
                let el = call(ctx, "__cachedNode", &[Num(p.0 as f64)])?;
                if el.as_obj().is_some() {
                    x += metric(ctx, &el, "scrollLeft");
                    y += metric(ctx, &el, "scrollTop");
                }
            }
        }
        args.extend([Num(x), Num(y)]);
    }
    let mut r = call(ctx, "__rect", &args)?;
    if r.as_obj().is_none() {
        if let Some(id) = wrappers::node_id(ctx, &raw) {
            if let Some([x, y, w, h]) = crate::svg_interfaces::members::client_rect(ctx, id)? {
                let offset = |i| match args.get(i) {
                    Some(Num(n)) => *n,
                    _ => 0.,
                };
                r = points::rect(ctx, x - offset(1), y - offset(2), w, h)?;
            }
        }
    }
    let list = op == "getClientRects";
    if r.as_obj().is_none() {
        return if list {
            Ok(ctx.make_array(vec![]))
        } else {
            points::rect(ctx, 0., 0., 0., 0.)
        };
    }
    if list {
        let state = host_state(ctx);
        let fragments = wrappers::node_id(ctx, &raw).and_then(|id| {
            let parts = state.inline_fragments.borrow().get(&id.0)?.clone();
            // Fractions and scripts have vertically separated runs inside
            // a single atomic math box, not separate CSS line fragments.
            if matches!(&state.doc.borrow().get(id).data, dom::NodeData::Element(e)
                if e.tag=="math" && e.namespace.as_deref()==Some("http://www.w3.org/1998/Math/MathML")) {
                return None;
            }
            let (x, y, _, _) = *state.layout_rects.borrow().get(&id.0)?;
            Some((parts, x, y))
        });
        if let Some((parts, x, y)) = fragments {
            // Apply the same viewport and ancestor scroll translation as __rect.
            let dx = number(ctx, &r, "left")? - x as f64;
            let dy = number(ctx, &r, "top")? - y as f64;
            let mut result = Vec::with_capacity(parts.len());
            for part in parts {
                result.push(points::rect(
                    ctx,
                    part.x as f64 + dx,
                    part.y as f64 + dy,
                    part.width as f64,
                    part.height as f64,
                )?);
            }
            return Ok(ctx.make_array(result));
        }
    }
    let f = ctx.new_native_fn("toJSON", 0, Rc::new(|_, obj, _| Ok(obj)));
    ctx.member_set(&r, "toJSON", f)?;
    Ok(if list { ctx.make_array(vec![r]) } else { r })
}
/// Origin of an element's padding box in viewport coordinates.
pub(crate) fn padding_edge(ctx: &mut Ctx, el: &Value, vertical: bool) -> Js<f64> {
    let bounds = rect(ctx, el.clone(), "getBoundingClientRect", &[])?;
    let (edge, border) = if vertical {
        ("top", "clientTop")
    } else {
        ("left", "clientLeft")
    };
    Ok(metric(ctx, &bounds, edge) + metric(ctx, el, border))
}
/// Read the first client rectangle without invoking a page-provided method.
pub(crate) fn webdriver_first_rect(ctx: &mut Ctx, handle: usize) -> Js<Option<layout::Rect>> {
    let handles = crate::session::webdriver_handles(ctx);
    let element = ctx.member_get(&handles, &handle.to_string())?;
    if element.as_obj().is_none() {
        return Ok(None);
    }
    let list = rect(ctx, element, "getClientRects", &[])?;
    let first = ctx.member_get(&list, "0")?;
    if first.as_obj().is_none() {
        return Ok(Some(layout::Rect::default()));
    }
    Ok(Some(layout::Rect {
        x: number(ctx, &first, "left")? as f32,
        y: number(ctx, &first, "top")? as f32,
        width: number(ctx, &first, "width")? as f32,
        height: number(ctx, &first, "height")? as f32,
    }))
}

pub(crate) fn install(ctx: &mut Ctx, proto: &Value) -> Js<()> {
    let g = ctx.global_this();
    ctx.set_realm_resource_for_host(&g, Rc::new(Scrolled::default()));
    for (k, vertical) in [("scrollTop", true), ("scrollLeft", false)] {
        let get = ctx.new_native_fn(
            &format!("get {k}"),
            0,
            Rc::new(move |ctx, obj, a| access(ctx, obj, vertical, false, a)),
        );
        let set = ctx.new_native_fn(
            &format!("set {k}"),
            1,
            Rc::new(move |ctx, obj, a| access(ctx, obj, vertical, true, a)),
        );
        ctx.define_accessor_value(proto, k, Some(get), Some(set), true);
    }
    for k in [
        "scroll",
        "scrollBy",
        "getBoundingClientRect",
        "getClientRects",
    ] {
        let scrolling = k.starts_with("scroll");
        let f = ctx.new_native_fn(
            k,
            if scrolling { 2 } else { 0 },
            Rc::new(move |ctx, obj, args| {
                aria::receiver(ctx, &obj)?;
                if scrolling {
                    scroll(ctx, obj, k, args)
                } else {
                    rect(ctx, obj, k, args)
                }
            }),
        );
        hidden(ctx, proto, k, f.clone())?;
        if k == "scroll" {
            hidden(ctx, proto, "scrollTo", f)?
        }
    }
    let f = ctx.new_native_fn("__scrollElements", 3, Rc::new(wheel));
    set_host_value(ctx, "__scrollElements", f)?;
    let f = ctx.new_native_fn("__elementScrollOffsets", 0, Rc::new(offsets));
    set_host_value(ctx, "__elementScrollOffsets", f)
}
