use crate::*;

pub(crate) struct CachedCascade {
    version: u64,
    baseline: Option<(dom::Document, Rc<[css::Stylesheet]>)>,
    styles: HashMap<dom::NodeId, style::ComputedStyle>,
    scope: CascadeScope,
    additional_scopes: Vec<CascadeScope>,
    serialized: Option<(dom::NodeId, String, Value)>,
    classes: Option<std::sync::Arc<style::ClassDependencies>>,
}

/// A transition requires a before-change style from an earlier style update.
/// Avoid forcing a new cascade for each CSSOM write.
pub(crate) fn before_change_style<R>(
    state: &HostState,
    id: dom::NodeId,
    read: impl FnOnce(&style::ComputedStyle) -> R,
) -> Option<R> {
    let cache = state.computed_cache.borrow();
    let style = cache.as_ref()?.styles.get(&id)?;
    Some(read(style))
}

#[derive(Clone, Copy, PartialEq)]
enum CascadeScope {
    Document,
    Element(dom::NodeId),
    Branch(dom::NodeId),
}

fn ensure_cascade(state: &HostState, target: CascadeScope) {
    sync_style_context(state);
    let version = state.dom_version.get();
    let mut cache = state.computed_cache.borrow_mut();
    if cache
        .as_ref()
        .filter(|c| c.version == version)
        .is_some_and(|c| {
            c.scope == CascadeScope::Document
                || c.scope == target
                || c.additional_scopes.contains(&target)
                || matches!(target, CascadeScope::Element(id) if c.styles.contains_key(&id))
        })
    {
        return;
    }
    let doc = state.doc.borrow();
    let sheets = state.author_sheets(&doc);
    // Query containers need sibling layout, even for a single style read.
    let has_queries = style::has_container_queries(&sheets);
    if let Some(c) = cache.as_mut() {
        if let Some((old, previous)) = &mut c.baseline {
            if Rc::ptr_eq(previous, &sheets) {
                if let Some(reflow) = style::restyle_edits(&doc, old, &sheets, &mut c.styles) {
                    if !reflow && state.rects_dom_version.get() == c.version {
                        state.rects_dom_version.set(version);
                    }
                    *old = doc.clone();
                    c.version = version;
                    return;
                }
            }
        }
    }
    let current = cache.as_ref().filter(|c| c.version == version);
    // A few reads of different labels or controls after a mutation should
    // not style thousands of unrelated siblings. Cache at most three paths
    // or small branches before promoting a scan to a document cascade.
    // Only Branch covers descendants, even when an ancestor is in styles.
    if !has_queries
        && (matches!(target, CascadeScope::Element(_)) || doc.len() >= 1024)
        && current.is_none_or(|c| c.additional_scopes.len() < 2 && c.styles.len() <= doc.len() / 8)
    {
        let mut classes = None;
        let partial = match target {
            CascadeScope::Element(id) => {
                style::cascade_ancestors_with_classes(&doc, &sheets, id, &mut classes)
            }
            CascadeScope::Branch(id) => style::cascade_branch(&doc, &sheets, id),
            CascadeScope::Document => None,
        };
        if let Some(styles) = partial {
            if let Some(c) = cache.as_mut().filter(|c| c.version == version) {
                c.styles.extend(styles);
                c.additional_scopes.push(target);
            } else {
                *cache = Some(CachedCascade {
                    version,
                    styles,
                    baseline: None,
                    scope: target,
                    classes,
                    additional_scopes: Vec::new(),
                    serialized: None,
                });
            }
            return;
        }
    }
    let (mut styles, classes) = style::cascade_with_class_dependencies(&doc, &sheets);
    style::resolve_size_queries(&doc, &sheets, &mut styles, |map| {
        let (vw, vh, _) = crate::device_metrics();
        layout::query_sizes(
            &crate::forced_layout::measure(state, &doc, map, vw, vh, None),
            map,
        )
    });
    *cache = Some(CachedCascade {
        version,
        styles,
        baseline: (!has_queries && doc.len() >= 1024).then(|| (doc.clone(), sheets)),
        classes: Some(classes),
        scope: CascadeScope::Document,
        additional_scopes: Vec::new(),
        serialized: None,
    });
}

/// Recompute the cascade if the cache is missing or stale (DOM changed since it was built), then run
/// `f` over the cached `ComputedStyle` for `id` (`None` if `id` has no computed style — e.g. a text
/// node or out-of-range id). Keeps the borrow of `computed_cache` scoped to this call.
pub(crate) fn with_computed_style<R>(
    state: &HostState,
    id: dom::NodeId,
    f: impl FnOnce(Option<&style::ComputedStyle>) -> R,
) -> R {
    ensure_cascade(state, CascadeScope::Element(id));
    let cache = state.computed_cache.borrow();
    let map = cache.as_ref().map(|c| &c.styles);
    if let Some(m) = map {
        if let Some(cs) = m.get(&id) {
            return f(Some(cs));
        }
        // Not in the main document cascade — it may live in an <iframe> facade document. Cascade that
        // detached subtree on its own, with the iframe's size as the viewport so the frame's @media
        // queries get their own context (re-resolved live as the iframe resizes).
        let doc = state.doc.borrow();
        if let Some((facade_root, iframe_id)) = find_facade_root(&doc, id) {
            // A `display: none` iframe isn't rendered, so its document has no boxes — getComputedStyle
            // returns the empty (no-value) style for its elements.
            if m.get(&iframe_id).map(|cs| cs.display_none).unwrap_or(false) {
                return f(None);
            }
            let attr_dim = |name: &str| -> Option<f32> {
                if let dom::NodeData::Element(e) = &doc.get(iframe_id).data {
                    e.attrs.get(name).and_then(|v| v.trim().parse::<f32>().ok())
                } else {
                    None
                }
            };
            // Content width is resolved recursively (a nested iframe's % width is relative to the
            // outer iframe's content width); height uses the simpler CSS-or-attr-or-default form.
            let iw = iframe_content_width(state, &doc, m, iframe_id, 0);
            let ih = m
                .get(&iframe_id)
                .and_then(|cs| cs.height)
                .or_else(|| attr_dim("height"))
                .unwrap_or(150.0);
            let sheets = collect_facade_sheets(&doc, facade_root, &state.fetcher);
            let (sw, sh, sd) = style::viewport_metrics();
            style::set_viewport_metrics(iw, ih, sd);
            let mut submap = style::cascade_subtree(&doc, facade_root, &sheets);
            style::set_viewport_metrics(sw, sh, sd);
            // Resolve percentage widths against the iframe content width (top-down), so
            // getComputedStyle reports their used px value (the frame has no real layout pass).
            resolve_facade_widths(&doc, &mut submap, facade_root, iw);
            return f(submap.get(&id));
        }
    }
    f(None)
}

/// Walk up from `id` to the nearest `<iframe>` facade-document root (its body carries a
/// `data-frame-host` attribute = the host iframe's node id). Returns `(facade_root, iframe_node)`.
pub(crate) fn find_facade_root(
    doc: &dom::Document,
    id: dom::NodeId,
) -> Option<(dom::NodeId, dom::NodeId)> {
    let mut cur = Some(id);
    while let Some(c) = cur {
        if c.0 < doc.len() {
            if let dom::NodeData::Element(e) = &doc.get(c).data {
                if let Some(v) = e.attrs.get("data-frame-host") {
                    if let Ok(raw) = v.trim().parse::<usize>() {
                        return Some((c, dom::NodeId(raw)));
                    }
                }
            }
        }
        cur = doc.get(c).parent;
    }
    None
}

/// The content width of an `<iframe>` in CSS px: explicit CSS width, else the `width` HTML attribute,
/// else — for a nested iframe whose width is a percentage — resolved by cascading the *outer* iframe
/// facade (recursing through outer frames), else the conventional 300px default.
pub(crate) fn iframe_content_width(
    state: &HostState,
    doc: &dom::Document,
    map: &HashMap<dom::NodeId, style::ComputedStyle>,
    iframe_id: dom::NodeId,
    depth: u32,
) -> f32 {
    if depth > 8 {
        return 300.0;
    }
    if let Some(w) = map.get(&iframe_id).and_then(|c| c.width) {
        return w;
    }
    if let dom::NodeData::Element(e) = &doc.get(iframe_id).data {
        if let Some(w) = e
            .attrs
            .get("width")
            .and_then(|v| v.trim().parse::<f32>().ok())
        {
            return w;
        }
    }
    // Not sized directly: the iframe lives inside an outer iframe's facade (a nested frame). Cascade
    // that outer facade against the outer iframe's content width, resolve widths, and read this
    // iframe's used width there.
    if let Some((outer_root, outer_iframe)) = find_facade_root(doc, iframe_id) {
        let outer_w = iframe_content_width(state, doc, map, outer_iframe, depth + 1);
        let sheets = collect_facade_sheets(doc, outer_root, &state.fetcher);
        let (sw, sh, sd) = style::viewport_metrics();
        style::set_viewport_metrics(outer_w, 150.0, sd);
        let mut submap = style::cascade_subtree(doc, outer_root, &sheets);
        style::set_viewport_metrics(sw, sh, sd);
        resolve_facade_widths(doc, &mut submap, outer_root, outer_w);
        if let Some(w) = submap.get(&iframe_id).and_then(|c| c.width) {
            return w;
        }
    }
    300.0
}

/// Resolve percentage / auto block widths down a facade subtree so getComputedStyle reports a used
/// px width (the frame has no layout pass). `avail_width` is the containing block's content width.
pub(crate) fn resolve_facade_widths(
    doc: &dom::Document,
    submap: &mut HashMap<dom::NodeId, style::ComputedStyle>,
    id: dom::NodeId,
    avail_width: f32,
) {
    let content_w = if let Some(cs) = submap.get_mut(&id) {
        match cs.resolve_width(avail_width) {
            Some(w) => {
                cs.width = Some(w);
                (w - cs.padding.left - cs.padding.right - cs.border.left - cs.border.right).max(0.0)
            }
            None => (avail_width
                - cs.margin.left
                - cs.margin.right
                - cs.padding.left
                - cs.padding.right
                - cs.border.left
                - cs.border.right)
                .max(0.0),
        }
    } else {
        avail_width
    };
    let children: Vec<dom::NodeId> = doc.get(id).children.clone();
    for child in children {
        resolve_facade_widths(doc, submap, child, content_w);
    }
}

/// The author CSS inside an iframe facade subtree (its `<style>` text + `<link>` CSS), as one sheet.
pub(crate) fn collect_facade_sheets(
    doc: &dom::Document,
    root: dom::NodeId,
    fetcher: &Rc<dyn Fn(&str) -> Option<(String, String)>>,
) -> Vec<css::Stylesheet> {
    fn walk(
        doc: &dom::Document,
        id: dom::NodeId,
        out: &mut String,
        fetcher: &Rc<dyn Fn(&str) -> Option<(String, String)>>,
    ) {
        if let dom::NodeData::Element(e) = &doc.get(id).data {
            if e.tag.eq_ignore_ascii_case("style") {
                out.push_str(&text_content(doc, id));
                out.push('\n');
                return;
            }
            if let Some((href, _)) = e.stylesheet_link() {
                if let Some(css) = fetch_link_css(href, fetcher) {
                    out.push_str(&css);
                    out.push('\n');
                }
            }
        }
        for &child in &doc.get(id).children {
            walk(doc, child, out, fetcher);
        }
    }
    let mut css_src = String::new();
    walk(doc, root, &mut css_src, fetcher);
    if css_src.trim().is_empty() {
        Vec::new()
    } else {
        vec![css::parse(&css_src)]
    }
}

pub(crate) fn rendered_text(state: &HostState, id: dom::NodeId) -> Option<String> {
    let doc = state.doc.borrow();
    if !inner_text::is_html_element(&doc, id) {
        return None;
    }
    ensure_cascade(state, CascadeScope::Branch(id));
    let cache = state.computed_cache.borrow();
    let map = &cache.as_ref().expect("cascade just populated").styles;
    Some(inner_text::inner_text(&doc, map, id))
}

/// Like [`with_computed_style`] but exposes the whole cascade `map` plus the live `Document`, so a
/// caller can read several elements at once (e.g. an element and its containing block, for the
/// CSSOM resolved-value of insets). Recomputes the cascade if stale, same as `with_computed_style`.
pub(crate) fn with_cascade_map<R>(
    state: &HostState,
    f: impl FnOnce(&dom::Document, &HashMap<dom::NodeId, style::ComputedStyle>) -> R,
) -> R {
    with_metric_styles(state, None, f)
}

/// Offset and client geometry only inspect the element and its ancestors.
/// Overflow measurements also walk descendants and need the document map.
pub(crate) fn with_metric_styles<R>(
    state: &HostState,
    path: Option<dom::NodeId>,
    f: impl FnOnce(&dom::Document, &HashMap<dom::NodeId, style::ComputedStyle>) -> R,
) -> R {
    ensure_cascade(
        state,
        path.map_or(CascadeScope::Document, CascadeScope::Element),
    );
    let cache = state.computed_cache.borrow();
    let map = cache
        .as_ref()
        .map(|c| &c.styles)
        .expect("cascade just populated");
    let doc = state.doc.borrow();
    f(&doc, map)
}

/// Compute the requested pseudo-element's `ComputedStyle` for node `id` and run `f` over it
/// (`None` when `id` isn't an element). `pseudo_key` is the canonical key from
/// [`style::parse_gcs_pseudo`] (`"before"`, `"marker"`, `"highlight(x)"`, …). Recomputes the
/// element cascade if stale (same freshness check as [`with_computed_style`]), then derives the
/// pseudo style on demand from the element's cascaded style + the author sheets.
pub(crate) fn with_pseudo_style<R>(
    state: &HostState,
    id: dom::NodeId,
    pseudo_key: &str,
    f: impl FnOnce(Option<&style::ComputedStyle>) -> R,
) -> R {
    ensure_cascade(state, CascadeScope::Document);
    let cache = state.computed_cache.borrow();
    let map = cache
        .as_ref()
        .map(|c| &c.styles)
        .expect("cascade just populated");
    let doc = state.doc.borrow();
    let element_style = map.get(&id);
    let pseudo = element_style.and_then(|es| {
        let sheets = state.author_sheets(&doc);
        let key = if pseudo_key == "scroll-marker" {
            style::overflow::marker_state(&doc, map, id).unwrap_or(pseudo_key)
        } else {
            pseudo_key
        };
        style::compute_pseudo_style(&doc, &sheets, id, es, key)
    });
    f(pseudo.as_ref())
}

/// The content-box and padding-box extents (width, height) of an element's box, derived from its
/// computed style. Standard box-sizing: `width`/`height` are the content box; the padding box adds
/// the padding edges. Used as the percentage basis / containing-block extent when resolving insets.
pub(crate) fn box_extents(cs: &style::ComputedStyle) -> ((f32, f32), (f32, f32)) {
    let cw = cs.width.unwrap_or(0.0);
    let ch = cs.height.unwrap_or(0.0);
    let pw = cw + cs.padding.left + cs.padding.right;
    let ph = ch + cs.padding.top + cs.padding.bottom;
    ((cw, ch), (pw, ph))
}

/// Compute the CSSOM resolved value of inset `side` (top/right/bottom/left) for node `id`, given a
/// freshly-cascaded `map`. Walks the DOM to find the element's containing block and computes the
/// percentage basis from that block's specified geometry (no layout needed for the cases the WPT
/// inset tests exercise — the containers have explicit px sizes). Returns `None` for non-elements.
pub(crate) fn resolved_inset_value(
    doc: &dom::Document,
    map: &HashMap<dom::NodeId, style::ComputedStyle>,
    id: dom::NodeId,
    side: style::EdgeSide,
    used: Option<f32>,
) -> Option<String> {
    let cs = map.get(&id)?;
    // A box-less element (display:none, or an ancestor is) has no used value → computed value.
    let box_less = cs.display == style::Display::None || ancestor_display_none(doc, map, id);
    if box_less || cs.position == style::Position::Static {
        return Some(cs.resolved_inset(side, true, f32::NAN));
    }

    // Absolute / fixed with BOTH opposite insets `auto`: the box sits at its static position, whose
    // used inset value needs layout. We compute it synchronously from specified geometry (the WPT
    // containers have explicit px sizes) — the engine-pushed used px (`used`) is a fallback for cases
    // where the static position can't be derived from specified geometry alone.
    if matches!(
        cs.position,
        style::Position::Absolute | style::Position::Fixed
    ) {
        let (spec, opposite) = match side {
            style::EdgeSide::Top => (cs.top_spec, cs.bottom_spec),
            style::EdgeSide::Bottom => (cs.bottom_spec, cs.top_spec),
            style::EdgeSide::Left => (cs.left_spec, cs.right_spec),
            style::EdgeSide::Right => (cs.right_spec, cs.left_spec),
            style::EdgeSide::All => (cs.top_spec, cs.bottom_spec),
        };
        let both_auto =
            matches!(spec, style::InsetValue::Auto) && matches!(opposite, style::InsetValue::Auto);
        if both_auto {
            // Prefer the engine-pushed used value (from real layout) when present; otherwise derive
            // the static position synchronously from specified geometry (covers the synchronous
            // mutate-then-read pattern the CSSOM tests use, before any layout/push has run).
            if let Some(px_val) = used {
                return Some(style::serialize_px(px_val));
            }
            let want_height = matches!(side, style::EdgeSide::Top | style::EdgeSide::Bottom);
            let kind = if cs.position == style::Position::Absolute {
                ContainingBlock::PositionedPadding
            } else {
                ContainingBlock::TransformedPadding
            };
            let cb_node = containing_block_node(doc, map, id, kind);
            let static_off = static_position_offset(doc, map, id, cb_node, want_height);
            let cb_extent = containing_block_extent(doc, map, id, kind, want_height);
            let mb_size = if want_height {
                cs.height.unwrap_or(0.0)
                    + cs.padding.top
                    + cs.padding.bottom
                    + cs.border.top
                    + cs.border.bottom
                    + cs.margin.top
                    + cs.margin.bottom
            } else {
                cs.width.unwrap_or(0.0)
                    + cs.padding.left
                    + cs.padding.right
                    + cs.border.left
                    + cs.border.right
                    + cs.margin.left
                    + cs.margin.right
            };
            // Map the static position to the *containing block's* writing mode: a physical side that
            // is the cb's block- or inline-START takes the static offset directly; the opposite side
            // measures from the far edge (cb extent − offset − the box's margin-box size).
            let (block_start, inline_start) = cb_node
                .and_then(|n| map.get(&n))
                .map(|c| c.writing_mode.start_edges(c.direction))
                .unwrap_or((style::EdgeSide::Top, style::EdgeSide::Left));
            let used_val = if side == block_start || side == inline_start {
                static_off
            } else {
                cb_extent - static_off - mb_size
            };
            return Some(style::serialize_px(used_val));
        }
    }

    // Find the containing block and the relevant axis extent (height for top/bottom, width for
    // left/right). For in-flow / relative / sticky the cb is the parent's *content* box; for
    // absolute the nearest positioned ancestor's *padding* box; for fixed the nearest transformed
    // ancestor's padding box (the viewport otherwise — approximated by the document element).
    let want_height = matches!(side, style::EdgeSide::Top | style::EdgeSide::Bottom);
    let basis = match cs.position {
        style::Position::Relative => {
            containing_block_extent(doc, map, id, ContainingBlock::ParentContent, want_height)
        }
        // Sticky insets resolve against the nearest scrollport (overflow != visible) ancestor's
        // content box, not the parent — per the CSSOM sticky resolved-value rule.
        style::Position::Sticky => {
            containing_block_extent(doc, map, id, ContainingBlock::StickyScrollport, want_height)
        }
        style::Position::Absolute => containing_block_extent(
            doc,
            map,
            id,
            ContainingBlock::PositionedPadding,
            want_height,
        ),
        style::Position::Fixed => containing_block_extent(
            doc,
            map,
            id,
            ContainingBlock::TransformedPadding,
            want_height,
        ),
        style::Position::Static => f32::NAN,
    };
    Some(cs.resolved_inset(side, false, basis))
}

/// Which ancestor establishes the containing block, and which box of it forms the basis.
#[derive(Clone, Copy)]
pub(crate) enum ContainingBlock {
    /// Parent element's content box (in-flow / relative / sticky).
    ParentContent,
    /// Nearest positioned ancestor's padding box (absolute).
    PositionedPadding,
    /// Nearest ancestor with a transform's padding box, else the document element (fixed).
    TransformedPadding,
    /// Nearest scroll-container (scrollport) ancestor's content box — the box a `position: sticky`
    /// element's inset percentages resolve against (the nearest ancestor with `overflow != visible`,
    /// else the parent). CSSOM resolved value for sticky insets.
    StickyScrollport,
}

/// Find the containing-block element for `id` per `kind` (the abspos/fixed cb walk), returning its
/// node id, or `None` if none is found (the cb is the viewport / initial containing block).
pub(crate) fn containing_block_node(
    doc: &dom::Document,
    map: &HashMap<dom::NodeId, style::ComputedStyle>,
    id: dom::NodeId,
    kind: ContainingBlock,
) -> Option<dom::NodeId> {
    let mut cur = doc.get(id).parent;
    match kind {
        ContainingBlock::ParentContent => cur,
        ContainingBlock::PositionedPadding => {
            while let Some(a) = cur {
                if map
                    .get(&a)
                    .map(|acs| acs.position != style::Position::Static)
                    .unwrap_or(false)
                {
                    return Some(a);
                }
                cur = doc.get(a).parent;
            }
            None
        }
        ContainingBlock::TransformedPadding => {
            while let Some(a) = cur {
                if map
                    .get(&a)
                    .map(|acs| acs.transform.is_some())
                    .unwrap_or(false)
                {
                    return Some(a);
                }
                cur = doc.get(a).parent;
            }
            None
        }
        ContainingBlock::StickyScrollport => {
            while let Some(a) = cur {
                if map
                    .get(&a)
                    .map(|acs| acs.overflow_scrollport)
                    .unwrap_or(false)
                {
                    return Some(a);
                }
                cur = doc.get(a).parent;
            }
            None
        }
    }
}

/// The static-position offset of out-of-flow `id`'s margin box from its containing block's
/// content-area start edge, on one axis (`want_height` → vertical/top, else horizontal/left), in px.
///
/// The hypothetical in-flow position of `id` is the start of its parent's content box; the parent's
/// content box is in turn offset from the containing block (`cb`, exclusive) by each intervening
/// ancestor's margin + border + padding start edge, plus the cb's own padding start edge. Computed
/// from specified geometry (the WPT inset containers all have explicit px sizes), so it matches real
/// layout for those tests without a layout pass. `cb` = `None` means the containing block is the
/// initial containing block (the document root), so we accumulate up to (and including) the root.
pub(crate) fn static_position_offset(
    doc: &dom::Document,
    map: &HashMap<dom::NodeId, style::ComputedStyle>,
    id: dom::NodeId,
    cb: Option<dom::NodeId>,
    want_height: bool,
) -> f32 {
    let start_edge = |e: &style::Edges| if want_height { e.top } else { e.left };
    let mut offset = 0.0;
    // The cb's own padding start edge: its content box begins after its padding.
    if let Some(cbid) = cb {
        if let Some(cbcs) = map.get(&cbid) {
            offset += start_edge(&cbcs.padding);
        }
    }
    // Each ancestor strictly between `id` and the cb contributes its full start margin+border+padding.
    let mut cur = doc.get(id).parent;
    while let Some(a) = cur {
        if Some(a) == cb {
            break;
        }
        if let Some(acs) = map.get(&a) {
            offset += start_edge(&acs.margin) + start_edge(&acs.border) + start_edge(&acs.padding);
        }
        cur = doc.get(a).parent;
    }
    offset
}

/// Walk up from `id` to find its containing block per `kind`, returning the requested axis extent
/// (height when `want_height`, else width). Falls back to `0.0` if no suitable ancestor is found.
pub(crate) fn containing_block_extent(
    doc: &dom::Document,
    map: &HashMap<dom::NodeId, style::ComputedStyle>,
    id: dom::NodeId,
    kind: ContainingBlock,
    want_height: bool,
) -> f32 {
    let pick = |extents: ((f32, f32), (f32, f32)), padding: bool| {
        let (content, pad) = extents;
        let (w, h) = if padding { pad } else { content };
        if want_height {
            h
        } else {
            w
        }
    };
    let mut cur = doc.get(id).parent;
    match kind {
        ContainingBlock::ParentContent => {
            if let Some(p) = cur {
                if let Some(pcs) = map.get(&p) {
                    return pick(box_extents(pcs), false);
                }
            }
            0.0
        }
        ContainingBlock::PositionedPadding => {
            while let Some(a) = cur {
                if let Some(acs) = map.get(&a) {
                    if acs.position != style::Position::Static {
                        return pick(box_extents(acs), true);
                    }
                }
                cur = doc.get(a).parent;
            }
            0.0
        }
        ContainingBlock::TransformedPadding => {
            while let Some(a) = cur {
                if let Some(acs) = map.get(&a) {
                    if acs.transform.is_some() {
                        return pick(box_extents(acs), true);
                    }
                }
                cur = doc.get(a).parent;
            }
            0.0
        }
        ContainingBlock::StickyScrollport => {
            // Nearest scrollport ancestor's content box; fall back to the parent's content box when
            // there's no scroll container (the box's normal containing block).
            let mut fallback = None;
            while let Some(a) = cur {
                if let Some(acs) = map.get(&a) {
                    if fallback.is_none() {
                        fallback = Some(pick(box_extents(acs), false));
                    }
                    if acs.overflow_scrollport {
                        return pick(box_extents(acs), false);
                    }
                }
                cur = doc.get(a).parent;
            }
            fallback.unwrap_or(0.0)
        }
    }
}

/// True if any ancestor of `id` has `display: none` (so `id` has no rendered box even if its own
/// `display` is not `none`).
pub(crate) fn ancestor_display_none(
    doc: &dom::Document,
    map: &HashMap<dom::NodeId, style::ComputedStyle>,
    id: dom::NodeId,
) -> bool {
    let mut cur = doc.get(id).parent;
    while let Some(a) = cur {
        if let Some(acs) = map.get(&a) {
            if acs.display == style::Display::None {
                return true;
            }
        }
        cur = doc.get(a).parent;
    }
    false
}

/// Standalone JS hosts can supply rectangles without a full layout snapshot.
fn resolved_grid_tracks(
    tracks: &[style::TrackSize],
    available: f32,
    gap: f32,
    item_count: usize,
) -> String {
    layout::resolve_unmeasured_grid_tracks(tracks, available, gap, item_count)
        .into_iter()
        .map(style::serialize_px)
        .collect::<Vec<_>>()
        .join(" ")
}

/// `__computedStyleProp(id, name) -> string` — the computed value of CSS property `name` (kebab,
/// lowercased by JS) for node `id`, or "" if there's no computed style (non-element / unknown id) or
/// the property isn't tracked.
pub(crate) fn prim_computed_style_prop(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let name = arg_str(scope, &args, 1);
    let pseudo = style::parse_gcs_pseudo(&arg_str(scope, &args, 2));
    // A 4th truthy arg requests the *computed* value (computedStyleMap) rather than the resolved
    // value (getComputedStyle) — they differ for colors the forced-colors override replaced.
    let raw = matches!(args.get(3), Value::Bool(true));
    rv.set(resolved_property(scope, node, name, pseudo, raw));
}

/// A serialized value needs no thread-local CSS setup. Only properties
/// independent of geometry are stored by resolved_property below.
pub(crate) fn cached_property(state: &HostState, id: dom::NodeId, name: &str) -> Option<Value> {
    // Animation samples can advance without a DOM version change.
    if matches!(name, "opacity" | "transform" | "box-shadow")
        && state.animation_samples.borrow().contains_key(&(id, ""))
    {
        return None;
    }
    let cache = state.computed_cache.borrow();
    let current = cache.as_ref()?;
    let (node, key, value) = current.serialized.as_ref()?;
    (*node == id
        && key == name
        && current.version == state.dom_version.get()
        && style_context_current(state))
    .then(|| value.clone())
}

pub(crate) fn resolved_property(
    scope: &mut Ctx,
    node: Option<dom::NodeId>,
    name: String,
    pseudo: style::GcsPseudo,
    raw: bool,
) -> Value {
    let get = |cs: &style::ComputedStyle| {
        if raw {
            cs.get_property_computed(&name)
        } else {
            cs.get_property(&name)
        }
    };
    let state = host_state(scope);
    let value = match (node, &pseudo) {
        (None, _) | (_, style::GcsPseudo::Invalid) => String::new(),
        (Some(n), style::GcsPseudo::Pseudo(key)) => with_pseudo_style(&state, n, key, |cs| {
            let Some(style) = cs else {
                return String::new();
            };
            let pseudo_name = match key.as_str() {
                "before" => "::before",
                "after" => "::after",
                _ => return get(style),
            };
            state
                .animation_samples
                .borrow()
                .get(&(n, pseudo_name))
                .and_then(|sample| sample.property(style, &name))
                .map(str::to_owned)
                .unwrap_or_else(|| get(style))
        }),
        (Some(n), style::GcsPseudo::Element) => {
            if name == "opacity"
                && with_computed_style(&state, n, |s| {
                    s.is_some_and(|cs| {
                        cs.extra_properties
                            .get("animation-timeline")
                            .is_some_and(|t| t.starts_with("scroll("))
                    })
                })
            {
                let port = with_cascade_map(&state, |doc, styles| {
                    let mut ancestor = doc.get(n).parent;
                    while let Some(p) = ancestor {
                        if styles.get(&p).is_some_and(|s| s.overflow_scrollport) {
                            return Some(p);
                        }
                        ancestor = doc.get(p).parent;
                    }
                    None
                });
                if let Some(progress) =
                    port.and_then(|p| crate::environment::scroll::block_progress(scope, p))
                {
                    let sheets = state.author_sheets(&state.doc.borrow());
                    if let Some(value) = with_computed_style(&state, n, |cs| {
                        cs.map(|base| {
                            get(&style::Animations::scroll_sample(&sheets, base, progress))
                        })
                    }) {
                        return js_str(scope, &value);
                    }
                }
            }
            if matches!(name.as_str(), "opacity" | "transform" | "box-shadow") {
                if let Some(sample) = state.animation_samples.borrow().get(&(n, "")) {
                    if let Some(value) =
                        with_computed_style(&state, n, |cs| sample.property(cs?, &name))
                    {
                        return js_str(scope, value);
                    }
                }
            }
            let grid_axis_is_columns = match name.as_str() {
                "grid-template-columns" => Some(true),
                "grid-template-rows" => Some(false),
                _ => None,
            };
            // Inset longhands need the CSSOM resolved-value algorithm (position + containing
            // block), which reads more than one element's style — handle them via the cascade map.
            let inset_side = match name.as_str() {
                "top" => Some(style::EdgeSide::Top),
                "right" => Some(style::EdgeSide::Right),
                "bottom" => Some(style::EdgeSide::Bottom),
                "left" => Some(style::EdgeSide::Left),
                _ => None,
            };
            // Margin longhands report the CSSOM *used* value: the engine pushes resolved margins
            // (including `auto` centering / over-constrained boxes) keyed by node id.
            let margin_idx = match name.as_str() {
                "margin-top" => Some(0usize),
                "margin-right" => Some(1),
                "margin-bottom" => Some(2),
                "margin-left" => Some(3),
                _ => None,
            };
            // width/height report the CSSOM *used* (content-box px) value when the element has a box
            // and the property applies — e.g. a percentage width the cascade couldn't resolve.
            // min-width / min-height: auto resolves to 0px, except a box with a preferred aspect
            // ratio or a flex/grid item keeps `auto`; a box-less element (no layout box) is 0px.
            if name == "transform-origin" && !raw {
                crate::forced_layout::ensure_layout_fresh(&state);
                with_computed_style(&state, n, |cs| {
                    let Some(cs) = cs else { return String::new() };
                    let Some(&(_, _, width, height)) = state.layout_rects.borrow().get(&n.0) else {
                        return cs.get_property(&name);
                    };
                    cs.resolved_transform_origin(width, height)
                })
            } else if name == "grid-template" {
                crate::forced_layout::ensure_layout_fresh(&state);
                with_computed_style(&state, n, |cs| {
                    let Some(cs) = cs else { return String::new() };
                    // Keep explicit track syntax together with the named
                    // areas it describes. An entirely implicit template
                    // can be serialized from the generated tracks.
                    let template = cs.get_property(&name);
                    if template != "none"
                        || !matches!(
                            cs.display,
                            style::Display::Grid | style::Display::InlineGrid
                        )
                    {
                        return template;
                    }
                    let grids = state.grid_tracks.borrow();
                    let Some(grid) = grids.get(&n.0) else {
                        return template;
                    };
                    if grid
                        .iter()
                        .any(|axis| axis.sizes.is_empty() || axis.subgrid)
                    {
                        return template;
                    }
                    let axis = |index: usize| {
                        grid[index]
                            .sizes
                            .iter()
                            .map(|v| style::serialize_px(*v))
                            .collect::<Vec<_>>()
                            .join(" ")
                    };
                    format!("{} / {}", axis(1), axis(0))
                })
            } else if let Some(columns) = grid_axis_is_columns {
                crate::forced_layout::ensure_layout_fresh(&state);
                let item_count = state.doc.borrow().get(n).children.len();
                with_computed_style(&state, n, |cs| {
                    let Some(cs) = cs else {
                        return String::new();
                    };
                    if !matches!(
                        cs.display,
                        style::Display::Grid | style::Display::InlineGrid
                    ) {
                        // Intrinsic auto-repeat is restricted to grid lanes.
                        let tracks = if columns {
                            &cs.grid_template_columns
                        } else {
                            &cs.grid_template_rows
                        };
                        if cs.grid_patterns[usize::from(!columns)]
                            .as_ref()
                            .and_then(|p| p.repeat.as_ref())
                            .and_then(|(range, _)| tracks.get(range.clone()))
                            .is_some_and(|body| {
                                body.iter().any(|t| {
                                    matches!(
                                        t,
                                        style::TrackSize::Auto
                                            | style::TrackSize::MinContent
                                            | style::TrackSize::MaxContent
                                            | style::TrackSize::FitContent(_)
                                    )
                                })
                            })
                        {
                            return "none".into();
                        }
                        return cs.get_property(&name);
                    }
                    if let Some(grid) = state.grid_tracks.borrow().get(&n.0) {
                        let axis = &grid[usize::from(!columns)];
                        if let Some(value) = cs.extra_properties.get(&name) {
                            if value.split_whitespace().next() == Some("subgrid") {
                                return if axis.subgrid {
                                    style::resolved_subgrid(value, axis.sizes.len())
                                } else {
                                    "none".into()
                                };
                            }
                        }
                        if let Some(pattern) = &cs.grid_patterns[usize::from(!columns)] {
                            let names = pattern.expanded_names(axis.repetitions);
                            let mut parts = Vec::new();
                            for i in 0..=axis.sizes.len() {
                                if let Some(group) = i
                                    .checked_sub(axis.implicit_before)
                                    .and_then(|line| names.get(line))
                                    .filter(|group| !group.is_empty())
                                {
                                    parts.push(format!("[{}]", group.join(" ")));
                                }
                                if let Some(size) = axis.sizes.get(i) {
                                    parts.push(style::serialize_px(*size));
                                }
                            }
                            return parts.join(" ");
                        }
                        if !axis.sizes.is_empty() {
                            return axis
                                .sizes
                                .iter()
                                .map(|v| style::serialize_px(*v))
                                .collect::<Vec<_>>()
                                .join(" ");
                        }
                    }
                    let tracks = if columns {
                        &cs.grid_template_columns
                    } else {
                        &cs.grid_template_rows
                    };
                    if tracks.is_empty() {
                        return "none".to_string();
                    }
                    let Some(&(_, _, width, height)) = state.layout_rects.borrow().get(&n.0) else {
                        return cs.get_property(&name);
                    };
                    let available = if columns {
                        width
                            - cs.border.left
                            - cs.border.right
                            - cs.padding.left
                            - cs.padding.right
                    } else {
                        height
                            - cs.border.top
                            - cs.border.bottom
                            - cs.padding.top
                            - cs.padding.bottom
                    }
                    .max(0.0);
                    let gap = if columns { cs.column_gap } else { cs.row_gap };
                    resolved_grid_tracks(tracks, available, gap, item_count)
                })
            } else if matches!(name.as_str(), "min-width" | "min-height") {
                with_cascade_map(&state, |doc, map| {
                    let cs = match map.get(&n) {
                        Some(c) => c,
                        None => return String::new(),
                    };
                    let computed = cs.get_property(&name);
                    if computed != "auto" {
                        return computed;
                    }
                    // A box-less element (display:none, or inside one) generates no box → 0px.
                    if cs.display_none || ancestor_display_none(doc, map, n) {
                        return "0px".to_string();
                    }
                    // A display:contents ancestor generates no box. The
                    // next ancestor with a box determines item status.
                    let parent_flex_grid =
                        std::iter::successors(doc.get(n).parent, |id| doc.get(*id).parent)
                            .filter_map(|id| map.get(&id))
                            .find(|s| s.display != style::Display::Contents)
                            .is_some_and(|p| {
                                matches!(
                                    p.display,
                                    style::Display::Flex
                                        | style::Display::InlineFlex
                                        | style::Display::Grid
                                        | style::Display::InlineGrid
                                )
                            });
                    if cs.aspect_ratio_set || parent_flex_grid {
                        "auto".to_string()
                    } else {
                        "0px".to_string()
                    }
                })
            } else if matches!(
                name.as_str(),
                "width" | "height" | "inline-size" | "block-size"
            ) {
                // Most feature-detection probes read explicit sizes. These and
                // fixed margins can use an ancestor cascade without laying out
                // the whole document. Release the style borrow before reflow.
                let (computed, edges) = with_computed_style(&state, n, |cs| {
                    let Some(cs) = cs else {
                        return (String::new(), None);
                    };
                    let horizontal = cs.writing_mode == style::WritingMode::HorizontalTb;
                    let is_width = match name.as_str() {
                        "inline-size" => horizontal,
                        "block-size" => !horizontal,
                        "width" => true,
                        _ => false,
                    };
                    let computed = cs.get_property(&name);
                    if cs.display_none
                        || (cs.display == style::Display::Inline
                            && !matches!(&state.doc.borrow().get(n).data, dom::NodeData::Element(e)
                                if matches!(e.tag.as_str(), "img" | "video" | "canvas" | "iframe" | "embed" | "object" | "svg" | "input" | "textarea" | "button" | "select" | "meter" | "progress")))
                    {
                        return (computed, None);
                    }
                    let (size, min, max) = if is_width {
                        (cs.width, cs.min_width, cs.max_width)
                    } else {
                        (cs.height, cs.min_height, cs.max_height)
                    };
                    // Absolute constraints can be applied without a layout flush.
                    if let (
                        Some(mut px),
                        None | Some(style::SizeConstraint::Px(_)),
                        None | Some(style::SizeConstraint::Px(_)),
                    ) = (size, min, max)
                    {
                        if let Some(style::SizeConstraint::Px(limit)) = max {
                            px = px.min(limit);
                        }
                        if let Some(style::SizeConstraint::Px(limit)) = min {
                            px = px.max(limit);
                        }
                        return (style::serialize_px(px), None);
                    }
                    let edges = if cs.box_sizing == style::BoxSizing::BorderBox {
                        (0., 0., 0., 0.)
                    } else if is_width {
                        (
                            cs.border.left,
                            cs.border.right,
                            cs.padding.left,
                            cs.padding.right,
                        )
                    } else {
                        (
                            cs.border.top,
                            cs.border.bottom,
                            cs.padding.top,
                            cs.padding.bottom,
                        )
                    };
                    (computed, Some((is_width, edges)))
                });
                if let Some((is_width, (b0, b1, p0, p1))) = edges {
                    crate::forced_layout::ensure_layout_fresh(&state);
                    state
                        .layout_rects
                        .borrow()
                        .get(&n.0)
                        .map(|&(_, _, w, h)| {
                            let border_box = if is_width { w } else { h };
                            style::serialize_px((border_box - b0 - b1 - p0 - p1).max(0.))
                        })
                        .unwrap_or(computed)
                } else {
                    computed
                }
            } else if let Some(idx) = [
                "padding-top",
                "padding-right",
                "padding-bottom",
                "padding-left",
            ]
            .iter()
            .position(|k| *k == name)
            {
                let (computed, pct) = with_computed_style(&state, n, |cs| {
                    let Some(cs) = cs else {
                        return (String::new(), false);
                    };
                    let p = cs.padding_pct;
                    (
                        cs.get_property(&name),
                        [p.top, p.right, p.bottom, p.left][idx] != 0.,
                    )
                });
                if pct && !raw {
                    crate::forced_layout::ensure_layout_fresh(&state);
                    state
                        .used_paddings
                        .borrow()
                        .get(&n.0)
                        .map(|p| style::serialize_px(p[idx]))
                        .unwrap_or(computed)
                } else {
                    computed
                }
            } else if let Some(idx) = margin_idx {
                let (computed, needs_layout) = with_computed_style(&state, n, |cs| {
                    let Some(cs) = cs else {
                        return (String::new(), false);
                    };
                    (
                        cs.get_property(&name),
                        cs.margin_auto[idx]
                            || cs.margin_pct[idx].is_some()
                            || cs.margin_ch[idx] != 0.
                            || cs.margin_math.is_some(),
                    )
                });
                if needs_layout {
                    crate::forced_layout::ensure_layout_fresh(&state);
                    state
                        .used_margins
                        .borrow()
                        .get(&n.0)
                        .map(|&(t, r, b, l)| style::serialize_px([t, r, b, l][idx]))
                        .unwrap_or(computed)
                } else {
                    computed
                }
            } else {
                match inset_side {
                    Some(side) => {
                        // The engine pushed this box's used inset values (px) keyed by node id; pick this
                        // side. Used by the resolved-value algorithm for cases that need real layout
                        // (absolute/fixed static position when both opposite insets are `auto`).
                        let used =
                            state
                                .used_insets
                                .borrow()
                                .get(&n.0)
                                .map(|&(t, r, b, l)| match side {
                                    style::EdgeSide::Top => t,
                                    style::EdgeSide::Right => r,
                                    style::EdgeSide::Bottom => b,
                                    style::EdgeSide::Left => l,
                                    style::EdgeSide::All => t,
                                });
                        with_cascade_map(&state, |doc, map| {
                            resolved_inset_value(doc, map, n, side, used).unwrap_or_default()
                        })
                    }
                    // Only the pure computed-value path may reuse serialization.
                    // Used sizes, insets, grid tracks and pseudo styles above
                    // can depend on geometry or a separate style context.
                    None if !raw && name.len() <= 128 && !name.starts_with("--") => {
                        ensure_cascade(&state, CascadeScope::Element(n));
                        if let Some(cache) = state.computed_cache.borrow_mut().as_mut() {
                            if let Some((node, key, text)) = &cache.serialized {
                                if *node == n && *key == name {
                                    return text.clone();
                                }
                            }
                            if let Some(cs) = cache.styles.get(&n) {
                                let value = js_str(scope, &get(cs));
                                if let Value::Str(text) = &value {
                                    if text.len() <= 1024 {
                                        cache.serialized = Some((n, name, value.clone()));
                                    }
                                }
                                return value;
                            }
                        }
                        with_computed_style(&state, n, |cs| cs.map(get).unwrap_or_default())
                    }
                    None => with_computed_style(&state, n, |cs| cs.map(get).unwrap_or_default()),
                }
            }
        }
    };
    js_str(scope, &value)
}

/// The computed-style property names for one element: the standard tracked longhands plus this
/// element's resolved custom properties (`--name`), which `getComputedStyle(el)` enumerates per
/// CSSOM in lexicographical order — with vendor-prefixed / custom names (leading `-`) sorted last.
pub(crate) fn computed_names_with_custom(cs: &style::ComputedStyle) -> Vec<String> {
    let mut names: Vec<String> = cs.property_names().iter().map(|s| s.to_string()).collect();
    names.extend(cs.custom_props.keys().cloned());
    names.sort_by(|a, b| {
        // A leading `-` (vendor prefix / `--custom`) sorts after unprefixed; then lexicographic.
        a.starts_with('-')
            .cmp(&b.starts_with('-'))
            .then_with(|| a.cmp(b))
    });
    names
}

/// `__computedStyleNames(id) -> [name...]` — the property names with non-empty computed values for
/// node `id` (backs `length`/`item(i)`/index access/iteration). Empty array for non-elements.
pub(crate) fn prim_computed_style_names(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let pseudo = style::parse_gcs_pseudo(&arg_str(scope, &args, 1));
    let state = host_state(scope);
    let names: Vec<String> = match (node, &pseudo) {
        (None, _) | (_, style::GcsPseudo::Invalid) => Vec::new(),
        (Some(n), style::GcsPseudo::Pseudo(key)) => with_pseudo_style(&state, n, key, |cs| {
            cs.map(computed_names_with_custom).unwrap_or_default()
        }),
        (Some(n), style::GcsPseudo::Element) => with_computed_style(&state, n, |cs| {
            cs.map(computed_names_with_custom).unwrap_or_default()
        }),
    };
    let arr = js_str_array(scope, &names);
    rv.set(arr);
}

pub(crate) fn update_image_request(state: &HostState, n: dom::NodeId, name: &str) {
    if !matches!(name, "src" | "srcset" | "sizes") {
        return;
    }
    state.image_natural.borrow_mut().remove(&n.0);
    state.image_readbacks.borrow_mut().remove(&n.0);
    state.failed_images.borrow_mut().remove(&n.0);
    state.frame_image_loads.borrow_mut().retain(|&id| id != n.0);
    if state.doc.borrow().constructed_images.contains_key(&n) {
        let mut doc = state.doc.borrow_mut();
        Arc::make_mut(&mut doc.constructed_images).insert(n, state.dom_version.get());
        if let Some(wrapper) = state
            .node_wrappers
            .borrow()
            .get(&n)
            .and_then(|weak| weak.upgrade())
        {
            state.pending_image_wrappers.borrow_mut().insert(n, wrapper);
        }
    }
}

/// `__setAttr(id, name, val)`
pub(crate) fn prim_set_attr(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let name = arg_str(scope, &args, 1);
    let value = arg_str(scope, &args, 2);
    if let Some(n) = node {
        set_dom_attribute(&host_state(scope), n, name, value);
    }
}

/// Keep one small path cascade across consecutive class writes. Outside
/// the cached path, classes can affect its styles only via selector tests.
/// On the path require exact equality if attr(class) can read raw text.
/// Geometry and the DOM generation are never restored.
pub(crate) struct ClassSnapshot {
    node: dom::NodeId,
    class: String,
    cascade: CachedCascade,
}

fn save_class_path(state: &HostState, node: dom::NodeId, value: &str) {
    let version = state.dom_version.get();
    let mut cache = state.computed_cache.borrow_mut();
    let mut previous = state.previous_class_style.borrow_mut();
    let restored = previous.take().filter(|old| {
        old.node == node
            && old.cascade.version.wrapping_add(1) == version
            && (old.class == value
                || ((!old.cascade.styles.contains_key(&node)
                    || (!state.linked_css.borrow().references_attribute("class")
                        && matches!(&state.doc.borrow().get(node).data,
                                dom::NodeData::Element(e) if !e.attrs.contains_key("style"))))
                    && old
                        .cascade
                        .classes
                        .as_ref()
                        .is_some_and(|deps| !deps.affected(Some(&old.class), value))))
    });
    if cache.as_ref().is_some_and(|c| {
        c.version == version && matches!(c.scope, CascadeScope::Element(_)) && c.styles.len() <= 32
    }) {
        if let dom::NodeData::Element(e) = &state.doc.borrow().get(node).data {
            if let Some(class) = e.attrs.get("class") {
                *previous = Some(ClassSnapshot {
                    node,
                    class: class.clone(),
                    cascade: cache.take().unwrap(),
                });
            }
        }
    }
    if let Some(mut old) = restored {
        old.cascade.version = version.wrapping_add(1);
        *cache = Some(old.cascade);
    }
}

// Keep the DOM mutation visible to live collections and observers while
// carrying forward only geometry and styles known to be current.
fn preserve_class_layout(state: &HostState, n: dom::NodeId, value: &str) {
    let version = state.dom_version.get();
    if state.rects_dom_version.get() != version {
        return;
    }
    let mut cache = state.computed_cache.borrow_mut();
    let Some(current) = cache.as_mut().filter(|c| c.version == version) else {
        return;
    };
    if current.scope != CascadeScope::Document {
        return;
    }
    let Some(classes) = &current.classes else {
        return;
    };
    let Some(style) = current.styles.get(&n) else {
        return;
    };
    // Generated content can read attr(class) independently of selectors.
    if style.before.is_some() || style.after.is_some() {
        return;
    }
    let doc = state.doc.borrow();
    if let dom::NodeData::Element(e) = &doc.get(n).data {
        if !classes.affected(e.attrs.get("class").map(String::as_str), value) {
            current.version = version.wrapping_add(1);
            state.rects_dom_version.set(current.version);
        }
    }
}

// Metadata updates are still observable DOM mutations. If CSS cannot see
// this attribute, keep the same branch styles and any already-valid layout.
fn preserve_data_layout(state: &HostState, n: dom::NodeId, name: &str) {
    if !name.starts_with("data-")
        || matches!(name, "data-base-url" | "data-frame-host")
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
    {
        return;
    }
    let version = state.dom_version.get();
    let mut cache = state.computed_cache.borrow_mut();
    let Some(current) = cache.as_mut().filter(|c| c.version == version) else {
        return;
    };
    let doc = state.doc.borrow();
    let dom::NodeData::Element(e) = &doc.get(n).data else {
        return;
    };
    if e.attrs
        .get("style")
        .is_some_and(|v| v.to_ascii_lowercase().contains("attr("))
        || state.linked_css.borrow().references_attribute(name)
    {
        return;
    }
    current.version = version.wrapping_add(1);
    if state.rects_dom_version.get() == version {
        state.rects_dom_version.set(current.version);
    }
}

pub(crate) fn set_dom_attribute(state: &HostState, n: dom::NodeId, name: String, value: String) {
    // Repeated UI state writes still enqueue an attribute mutation, but
    // need no copy-on-write DOM page or new style generation. Keep resource
    // requests and form state on their normal attribute-change paths.
    if (matches!(name.as_str(), "class" | "style" | "hidden")
        || name.starts_with("aria-")
        || name.starts_with("data-"))
        && matches!(&state.doc.borrow().get(n).data, dom::NodeData::Element(e)
            if e.attrs.get(&name) == Some(&value))
    {
        state.record_mutation(MutationRec {
            kind: "attributes",
            target: n,
            attr_name: Some(name),
            old_value: Some(value),
            added: Vec::new(),
            removed: Vec::new(),
        });
        return;
    }
    if name == "class" {
        preserve_class_layout(state, n, &value);
        save_class_path(state, n, &value);
    } else {
        preserve_data_layout(state, n, &name);
    }
    state.bump_dom_version();
    update_image_request(state, n, &name);
    let old = if state.observers_active.get() {
        // Capture the old value BEFORE overwriting (for `attributeOldValue`).
        match &state.doc.borrow().get(n).data {
            dom::NodeData::Element(e) => e.attrs.get(&name).cloned(),
            _ => None,
        }
    } else {
        None
    };
    let mut group = None;
    if let dom::NodeData::Element(e) = &mut state.doc.borrow_mut().get_mut(n).data {
        if attr_names_document(e, &name) {
            state.bump_document_names();
        }
        if name == "type" && !value.eq_ignore_ascii_case("file") {
            state.file_lists.borrow_mut().remove(&n);
        }
        let previous = e.attrs.insert(name.clone(), value);
        if e.tag == "details"
            && ((name == "open" && previous.is_none())
                || (name == "name"
                    && e.attrs.contains_key("open")
                    && previous.as_ref() != e.attrs.get("name")))
        {
            group = e
                .attrs
                .get("name")
                .filter(|v| !v.is_empty())
                .map(|v| (v.clone(), name == "open"));
        }
        if name == "type" && e.tag == "input" {
            environment::input::type_changed(e, previous.as_deref());
        }
    }
    if name == "selected" {
        environment::elements::controls::default_selected_changed(
            &mut state.doc.borrow_mut(),
            n,
            true,
        );
    }
    state.record_mutation(MutationRec {
        kind: "attributes",
        target: n,
        attr_name: Some(name),
        old_value: old,
        added: Vec::new(),
        removed: Vec::new(),
    });
    if let Some((group, opening)) = group {
        enforce_details_group(state, n, &group, opening);
    }
}

// Opening a member closes its peers. An already-open element joining a
// group instead yields to the existing member. Groups are tree-scoped.
fn enforce_details_group(state: &HostState, id: dom::NodeId, name: &str, opening: bool) {
    let doc = state.doc.borrow();
    let mut root = id;
    while let Some(parent) = doc.get(root).parent {
        root = parent;
    }
    let mut close = Vec::new();
    let mut stack = vec![root];
    while let Some(other) = stack.pop() {
        let node = doc.get(other);
        if other != id
            && matches!(&node.data, dom::NodeData::Element(e)
            if e.tag == "details" && e.attrs.contains_key("open") && e.attrs.get("name").is_some_and(|v| v == name))
        {
            if !opening {
                close.push(id);
                break;
            }
            close.push(other);
        }
        stack.extend(node.children.iter().rev().copied());
    }
    drop(doc);
    for target in close {
        remove_dom_attribute(state, target, "open".into());
    }
}

/// `__removeAttr(id, name)`
pub(crate) fn prim_remove_attr(scope: &mut Ctx, args: NativeArgs, _rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let name = arg_str(scope, &args, 1);
    if let Some(n) = node {
        remove_dom_attribute(&host_state(scope), n, name);
    }
}

pub(crate) fn remove_dom_attribute(state: &HostState, n: dom::NodeId, name: String) {
    if !matches!(&state.doc.borrow().get(n).data, dom::NodeData::Element(e) if e.attrs.contains_key(&name))
    {
        return;
    }
    if name == "open" {
        std::sync::Arc::make_mut(&mut state.doc.borrow_mut().modal_dialogs).shift_remove(&n);
    }
    if name == "popover" {
        std::sync::Arc::make_mut(&mut state.doc.borrow_mut().open_popovers).shift_remove(&n);
    }
    preserve_data_layout(state, n, &name);
    state.bump_dom_version(); // invalidate getComputedStyle cache
    update_image_request(state, n, &name);
    let old = if state.observers_active.get() {
        match &state.doc.borrow().get(n).data {
            dom::NodeData::Element(e) => e.attrs.get(&name).cloned(),
            _ => None,
        }
    } else {
        None
    };
    if let dom::NodeData::Element(e) = &mut state.doc.borrow_mut().get_mut(n).data {
        if attr_names_document(e, &name) {
            state.bump_document_names();
        }
        if name == "type" {
            state.file_lists.borrow_mut().remove(&n);
        }
        // shift_remove preserves the insertion order of the remaining attributes (swap_remove,
        // the `remove` alias on IndexMap, would not — the DOM exposes attributes in order).
        let previous = e.attrs.shift_remove(&name);
        if name == "type" && e.tag == "input" {
            environment::input::type_changed(e, previous.as_deref());
        }
    }
    if name == "selected" {
        environment::elements::controls::default_selected_changed(
            &mut state.doc.borrow_mut(),
            n,
            false,
        );
    }
    state.record_mutation(MutationRec {
        kind: "attributes",
        target: n,
        attr_name: Some(name),
        old_value: old,
        added: Vec::new(),
        removed: Vec::new(),
    });
}

/// `__attrNames(id) -> [name...]`
pub(crate) fn prim_attr_names(scope: &mut Ctx, args: NativeArgs, rv: &mut NativeReturn) {
    let node = arg_node(scope, &args, 0);
    let state = host_state(scope);
    let names: Vec<String> = node
        .map(|n| match &state.doc.borrow().get(n).data {
            dom::NodeData::Element(e) => e.attrs.keys().cloned().collect(),
            _ => Vec::new(),
        })
        .unwrap_or_default();
    let arr = js_str_array(scope, &names);
    rv.set(arr);
}

#[cfg(test)]
mod cascade_tests {
    use super::*;

    #[test]
    fn has_class_reuse_checks_nested_selectors_and_attribute_tests() {
        let doc = html::parse(
            "<style>main {width:10px} main:has(> :is(.on,.active)) {width:20px}
          main:has([class$=wide]) {width:30px!important}</style><main><i class=off></i></main>",
        );
        let main = find_by_tag(&doc, doc.root(), "main").unwrap();
        let i = find_by_tag(&doc, doc.root(), "i").unwrap();
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        let width = || with_computed_style(&state, main, |cs| cs.unwrap().width.unwrap());
        assert_eq!(width(), 10.);
        for (class, expected) in [
            ("on a", 20.),
            ("off b", 10.),
            ("on c", 20.),
            ("off wide", 30.),
            ("active", 20.),
            ("on", 20.),
            ("on wide", 30.),
        ] {
            set_dom_attribute(&state, i, "class".into(), class.into());
            assert_eq!(width(), expected, "{class}");
        }
    }

    #[test]
    fn class_reversal_preserves_raw_class_reads() {
        let doc = html::parse(
            "<style>.row.on { width: 42px } .row::before { content: attr(class) }</style>
             <div class='row'></div>",
        );
        let id = find_by_tag(&doc, doc.root(), "div").unwrap();
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        for class in ["row on x", "row y", "row on z", "row w"] {
            set_dom_attribute(&state, id, "class".into(), class.into());
            with_computed_style(&state, id, |cs| {
                let cs = cs.unwrap();
                assert_eq!(cs.width, class.contains("on").then_some(42.));
                assert_eq!(cs.before.as_ref().unwrap().content.as_deref(), Some(class));
            });
        }
    }

    #[test]
    fn has_class_reversal_requires_an_unchanged_tree() {
        let doc = html::parse(
            "<style>main {width:10px} main:has(.on) {width:20px}</style>
            <main><i class=off></i><b></b></main>",
        );
        let main = find_by_tag(&doc, doc.root(), "main").unwrap();
        let i = find_by_tag(&doc, doc.root(), "i").unwrap();
        let b = find_by_tag(&doc, doc.root(), "b").unwrap();
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        let width = || with_computed_style(&state, main, |cs| cs.unwrap().width.unwrap());
        let write = |id, value: &str| set_dom_attribute(&state, id, "class".into(), value.into());
        assert_eq!(width(), 10.);
        for _ in 0..3 {
            write(i, "on");
            assert_eq!(width(), 20.);
            write(i, "off");
            assert_eq!(width(), 10.);
        }
        write(i, "on");
        assert_eq!(width(), 20.);
        write(b, "on");
        write(i, "off");
        assert_eq!(width(), 20.);
        write(b, "off");
        assert_eq!(width(), 10.);
    }

    #[test]
    fn unreferenced_class_writes_preserve_current_layout_only() {
        let doc = html::parse(
            "<style>.card {width:20px} main:has(.wide) .card {width:40px}
            [class$='-active'] {height:32px} .label::before {content:attr(class)}
            </style><main><div class='card'></div><span class='label'></span></main>",
        );
        let card = find_by_tag(&doc, doc.root(), "div").unwrap();
        let label = find_by_tag(&doc, doc.root(), "span").unwrap();
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        let refresh = || {
            with_cascade_map(&state, |_, _| {});
            state.rects_dom_version.set(state.dom_version.get());
        };
        let write = |id, value: &str| set_dom_attribute(&state, id, "class".into(), value.into());
        let fresh = || state.rects_dom_version.get() == state.dom_version.get();
        refresh();
        let version = state.dom_version.get();
        write(card, "card observer");
        assert_ne!(version, state.dom_version.get());
        assert!(fresh());
        assert_eq!(
            state.computed_cache.borrow().as_ref().unwrap().version,
            state.dom_version.get()
        );
        write(card, "card wide");
        assert!(!fresh());
        write(card, "card wide observer");
        assert!(!fresh());
        refresh();
        with_computed_style(&state, card, |cs| assert_eq!(cs.unwrap().width, Some(40.)));
        write(card, "card wide observer-active");
        assert!(!fresh());
        refresh();
        with_computed_style(&state, card, |cs| assert_eq!(cs.unwrap().height, Some(32.)));
        write(label, "label observer");
        assert!(!fresh());
        with_computed_style(&state, label, |cs| {
            assert_eq!(
                cs.unwrap().before.as_ref().unwrap().content.as_deref(),
                Some("label observer")
            )
        });
    }

    #[test]
    fn fresh_dimensions_use_snapshot_and_only_style_positioned_ancestors() {
        use crate::*;
        let mut engine = lumen::Engine::new();
        let ctx = engine.ctx();
        let doc = html::parse(&format!(
            r#"<!doctype html><html><body><section style="position:relative;border:2px solid"><div id="box" style="width:30px;height:20px;border:1px solid"></div></section>{}</body></html>"#,
            "<aside></aside>".repeat(1100)
        ));
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        install_host_state(ctx, state.clone());
        install_browser_environment(ctx, "https://example.test/").unwrap();
        let read = |ctx: &mut Ctx, src: &str| eval_source(ctx, src, "<test>").value.unwrap();
        read(
            ctx,
            "const box=document.getElementById('box');box.getBoundingClientRect().width",
        );
        // Simulate a frame supplied by the engine without a script-side cascade.
        state.computed_cache.borrow_mut().take();
        assert_eq!(
            read(
                ctx,
                "[box.offsetWidth,box.offsetHeight,document.documentElement.scrollHeight>0].join()"
            ),
            "32,22,true"
        );
        assert!(state.computed_cache.borrow().is_none());
        assert_eq!(
            read(
                ctx,
                "[box.clientWidth,box.clientTop,box.offsetParent===box.parentNode].join()"
            ),
            "30,1,true"
        );
        assert!(state.computed_cache.borrow().as_ref().unwrap().styles.len() < 10);
        assert_eq!(
            read(
                ctx,
                "box.style.width='56px';[box.offsetWidth,box.clientWidth].join()"
            ),
            "58,56"
        );
    }

    #[test]
    fn rendered_text_reads_include_descendants_and_skip_unrelated_branches() {
        let doc = html::parse(&format!(
            "<html><head><style>section {{text-transform:uppercase}}
             p + span {{display:none}}</style></head><body>
             <section><div><p>hello</p><span>hidden</span></div></section>{}</body></html>",
            "<aside>unrelated</aside>".repeat(1024)
        ));
        let id = (0..doc.len())
            .map(dom::NodeId)
            .find(|&id| matches!(&doc.get(id).data, dom::NodeData::Element(e) if e.tag == "div"))
            .unwrap();
        let parent = doc.get(id).parent.unwrap();
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        let read = || rendered_text(&state, id).unwrap();
        assert_eq!(read(), "HELLO");
        assert_eq!(read(), "HELLO");
        assert!(state.computed_cache.borrow().as_ref().unwrap().styles.len() < 10);
        if let dom::NodeData::Element(e) = &mut state.doc.borrow_mut().get_mut(parent).data {
            e.attrs.insert("style".into(), "display:none".into());
        }
        state.bump_dom_version();
        assert_eq!(read(), "hellohidden");
        with_cascade_map(&state, |_, map| assert!(map.len() >= 1024));
    }

    #[test]
    fn cached_ancestors_still_need_descendant_styles_for_inner_text() {
        let doc = html::parse(&format!(
            "<article><span>first</span><b style='display:none'>hidden</b><i>last</i></article>{}",
            "<aside>unrelated</aside>".repeat(1024)
        ));
        let span = (0..doc.len())
            .map(dom::NodeId)
            .find(|&id| matches!(&doc.get(id).data, dom::NodeData::Element(e) if e.tag == "span"))
            .unwrap();
        let article = doc.get(span).parent.unwrap();
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        assert_eq!(rendered_text(&state, span).unwrap(), "first");
        assert_eq!(rendered_text(&state, article).unwrap(), "firstlast");
        assert!(state.computed_cache.borrow().as_ref().unwrap().styles.len() < 10);
        with_cascade_map(&state, |_, map| assert!(map.len() >= 1024));
    }

    #[test]
    fn repeated_control_state_writes_preserve_geometry_and_notify_observers() {
        let doc = html::parse("<button aria-expanded='false'>open</button>");
        let button = (0..doc.len())
            .map(dom::NodeId)
            .find(|&id| matches!(&doc.get(id).data, dom::NodeData::Element(e) if e.tag == "button"))
            .unwrap();
        let snapshot = doc.clone();
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        state.observers_active.set(true);
        let version = state.dom_version.get();
        set_dom_attribute(&state, button, "aria-expanded".into(), "false".into());
        remove_dom_attribute(&state, button, "hidden".into());
        assert!(snapshot.shares_snapshot(&state.doc.borrow()));
        assert_eq!(state.dom_version.get(), version);
        assert_eq!(state.mutations.borrow().len(), 1);
        assert_eq!(
            state.mutations.borrow()[0].old_value.as_deref(),
            Some("false")
        );
        set_dom_attribute(&state, button, "aria-expanded".into(), "true".into());
        assert_ne!(state.dom_version.get(), version);
        assert!(!snapshot.shares_snapshot(&state.doc.borrow()));
    }

    #[test]
    fn metadata_writes_preserve_cached_styles_only_for_unreferenced_attributes() {
        let doc = html::parse(
            r#"<style>article[data-active] span{text-transform:uppercase} article::after{content:attr(data-caption)}</style><article><span>news</span></article>"#,
        );
        let article = (0..doc.len())
            .map(dom::NodeId)
            .find(|&id| matches!(&doc.get(id).data,dom::NodeData::Element(e) if e.tag=="article"))
            .unwrap();
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        assert_eq!(rendered_text(&state, article).as_deref(), Some("news"));
        state.rects_dom_version.set(state.dom_version.get());
        let fresh =
            || state.computed_cache.borrow().as_ref().unwrap().version == state.dom_version.get();
        set_dom_attribute(&state, article, "data-card_index".into(), "3".into());
        assert!(fresh());
        assert_eq!(state.rects_dom_version.get(), state.dom_version.get());
        remove_dom_attribute(&state, article, "data-card_index".into());
        assert!(fresh());
        set_dom_attribute(&state, article, "data-active".into(), "".into());
        assert!(!fresh());
        assert_eq!(rendered_text(&state, article).as_deref(), Some("NEWS"));
        set_dom_attribute(&state, article, "data-caption".into(), "new".into());
        assert!(!fresh());
    }

    #[test]
    fn reading_a_control_style_does_not_mark_its_children_as_styled() {
        let doc = html::parse(&format!(
            "<style>span {{ display:none }}</style><button>play<span>hidden</span></button>{}",
            "<aside>unrelated</aside>".repeat(1024)
        ));
        let button = (0..doc.len())
            .map(dom::NodeId)
            .find(|&id| matches!(&doc.get(id).data, dom::NodeData::Element(e) if e.tag == "button"))
            .unwrap();
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        with_computed_style(&state, button, |style| assert!(style.is_some()));
        assert_eq!(rendered_text(&state, button).as_deref(), Some("play"));
        assert!(state.computed_cache.borrow().as_ref().unwrap().styles.len() < 10);
    }

    #[test]
    fn rendered_text_caches_small_branches_and_promotes_long_scans() {
        let doc = html::parse(&format!(
            "<style>article {{ text-transform: uppercase }} span {{ display:none }}</style>
             <article>a<span>hidden</span></article><section>b</section><nav>c</nav><footer>d</footer>{}",
            "<aside>unrelated</aside>".repeat(1024)
        ));
        let [a, b, c, d] =
            ["article", "section", "nav", "footer"].map(|tag| {
                (0..doc.len()).map(dom::NodeId).find(|&id|
                matches!(&doc.get(id).data, dom::NodeData::Element(e) if e.tag == tag)).unwrap()
            });
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        let read = |id| rendered_text(&state, id).unwrap();
        assert_eq!(read(a), "A");
        assert_eq!(read(b), "b");
        assert_eq!(read(a), "A");
        assert_eq!(read(c), "c");
        assert!(state.computed_cache.borrow().as_ref().unwrap().styles.len() < 10);
        assert_eq!(read(d), "d");
        assert!(state.computed_cache.borrow().as_ref().unwrap().styles.len() >= 1024);
        // A local edit after promotion patches the existing full map.
        // A later read of an unrelated branch should need no new cascade.
        let cached = || {
            let cache = state.computed_cache.borrow();
            let c = cache.as_ref().unwrap();
            assert!(c.scope == CascadeScope::Document);
            std::ptr::from_ref(&c.styles[&d])
        };
        let footer = cached();
        set_dom_attribute(&state, a, "style".into(), "text-transform:none".into());
        assert_eq!(read(a), "a");
        assert_eq!(cached(), footer);
        assert_eq!(read(d), "d");
    }

    #[test]
    fn logical_size_queries_resolve_used_axes_and_constraints() {
        let mut engine = lumen::Engine::new();
        let ctx = engine.ctx();
        let doc=html::parse("<main style='width:300px'><div style='width:50%;writing-mode:vertical-rl;inline-size:12px;max-inline-size:8px'></div></main>");
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        install_host_state(ctx, state);
        install_browser_environment(ctx, "https://example.test/").unwrap();
        let out = eval_source(
            ctx,
            r#"
            const cs=getComputedStyle(document.querySelector('div'));
            [cs.width,cs.blockSize,cs.height,cs.inlineSize].join('|')
        "#,
            "<test>",
        );
        assert_eq!(out.value.as_deref(), Some("150px|150px|8px|8px"));
    }

    #[test]
    fn explicit_size_and_margin_reads_do_not_flush_layout() {
        let mut engine = lumen::Engine::new();
        let ctx = engine.ctx();
        let doc=html::parse(&format!("<main style='width:300px'><div style='width:90px;height:20px;margin-left:4px'></div>{}</main>","<span></span>".repeat(1100)));
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        install_host_state(ctx, state.clone());
        install_browser_environment(ctx, "https://example.test/").unwrap();
        let out = eval_source(
            ctx,
            r#"
            const box=document.querySelector('div'), cs=getComputedStyle(box);
            [cs.width,cs.height,cs.marginLeft].join('|')
        "#,
            "<test>",
        );
        assert_eq!(out.value.as_deref(), Some("90px|20px|4px"));
        assert_ne!(state.rects_dom_version.get(), state.dom_version.get());
        assert!(state.computed_cache.borrow().as_ref().unwrap().styles.len() < 10);
        let out = eval_source(
            ctx,
            r#"
            box.style.width='50%';
            box.style.marginLeft='10%';
            [cs.width,cs.marginLeft].join('|')
        "#,
            "<test>",
        );
        assert_eq!(out.value.as_deref(), Some("150px|30px"));
        assert_eq!(state.rects_dom_version.get(), state.dom_version.get());
    }

    #[test]
    fn isolated_style_reads_skip_unrelated_subtrees_and_refresh_after_edits() {
        let doc = html::parse(&format!(
            "<html><head><style>html, body {{ font-size: 20px }}
             .outer {{ --size: 2rem }}
             .outer > ol {{ font-size: var(--size) }}</style></head>
             <body><div class='outer'><ol></ol></div>{}</body></html>",
            "<p>unrelated</p>".repeat(2048)
        ));
        let list = (0..doc.len())
            .map(dom::NodeId)
            .find(|&id| matches!(&doc.get(id).data, dom::NodeData::Element(e) if e.tag == "ol"))
            .unwrap();
        let sibling = (0..doc.len())
            .map(dom::NodeId)
            .find(|&id| matches!(&doc.get(id).data, dom::NodeData::Element(e) if e.tag == "p"))
            .unwrap();
        let parent = doc.get(list).parent.unwrap();
        let state = HostState::new(Rc::new(RefCell::new(doc)));
        let read = || with_computed_style(&state, list, |cs| cs.unwrap().font_size);
        assert_eq!(read(), 40.);
        assert!(state.computed_cache.borrow().as_ref().unwrap().styles.len() < 10);
        with_computed_style(&state, sibling, |cs| assert_eq!(cs.unwrap().font_size, 20.));
        {
            let cache = state.computed_cache.borrow();
            let styles = &cache.as_ref().unwrap().styles;
            assert!(styles.len() < 10);
            assert_eq!(styles[&list].font_size, 40.);
            assert_eq!(styles[&sibling].font_size, 20.);
        }
        if let dom::NodeData::Element(e) = &mut state.doc.borrow_mut().get_mut(parent).data {
            e.attrs.shift_remove("class");
        }
        state.bump_dom_version();
        assert_eq!(read(), 20.);
        with_cascade_map(&state, |_, map| {
            assert!(map.len() >= 2048);
            assert_eq!(map[&list].font_size, 20.);
        });
    }
}
