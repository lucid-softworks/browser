use crate::*;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

thread_local! {
    pub(crate) static PAINT_VISITED: std::cell::Cell<Option<dom::NodeId>> = const { std::cell::Cell::new(None) };
}

/// Restrict the alternate cascade to foreground RGB for links to documents
/// embedded by this page. Never query global history, expose the alternate
/// style to scripts, or use visited declarations to change layout or opacity.
pub fn apply_embedded_link_colors(
    doc: &dom::Document,
    sheets: &[css::Stylesheet],
    styles: &mut HashMap<dom::NodeId, ComputedStyle>,
) {
    if doc.embedded_documents.is_empty() || forced_colors_active() {
        return;
    }
    let targets: std::collections::HashSet<_> =
        doc.embedded_documents.values().map(|s| s.trim()).collect();
    for (&id, style) in styles.iter_mut() {
        let dom::NodeData::Element(e) = &doc.get(id).data else {
            continue;
        };
        if e.tag != "a"
            || !e
                .attrs
                .get("href")
                .is_some_and(|h| targets.contains(h.trim()))
        {
            continue;
        }
        struct Restore(Option<dom::NodeId>);
        impl Drop for Restore {
            fn drop(&mut self) {
                PAINT_VISITED.set(self.0);
            }
        }
        let _restore = Restore(PAINT_VISITED.replace(Some(id)));
        if let Some(link) = cascade_ancestors(doc, sheets, id).and_then(|mut path| path.remove(&id))
        {
            if link.color_alpha != 0 {
                style.color = link.color;
            }
        }
    }
}

/// Compute a [`ComputedStyle`] for every element node in `doc`, using the built-in UA
/// stylesheet first, then the supplied author `sheets` (in document order), then each
/// element's inline `style="…"` attribute (highest precedence within an element).
pub fn cascade(
    doc: &dom::Document,
    sheets: &[css::Stylesheet],
) -> HashMap<dom::NodeId, ComputedStyle> {
    cascade_document(doc, sheets, None, None, HashMap::new()).0
}

/// Like [`cascade`], but `os_dark` is the OS appearance for this document (true = Dark), applied
/// to `@media (prefers-color-scheme)` and the `color-scheme` resolution on the calling thread.
/// Also returns the root's resolved *used* color scheme (true = dark), which the engine stores
/// alongside its cached layout for later canvas painting.
pub fn cascade_with_root_scheme(
    doc: &dom::Document,
    sheets: &[css::Stylesheet],
    os_dark: bool,
) -> (HashMap<dom::NodeId, ComputedStyle>, bool) {
    cascade_document(doc, sheets, Some(os_dark), None, HashMap::new())
}

/// Compute styles and the class tests used to match this document. Keep
/// these together so a later stylesheet change cannot reuse old dependencies.
pub fn cascade_with_class_dependencies(
    doc: &dom::Document,
    sheets: &[css::Stylesheet],
) -> (HashMap<dom::NodeId, ComputedStyle>, Arc<ClassDependencies>) {
    let mut classes = Arc::default();
    let styles = cascade_document(doc, sheets, None, Some(&mut classes), HashMap::new()).0;
    (styles, classes)
}

pub fn has_container_queries(sheets: &[css::Stylesheet]) -> bool {
    sheets
        .iter()
        .any(|sheet| sheet.rules.iter().any(|rule| rule.container.is_some()))
}

pub fn is_size_container(s: &ComputedStyle) -> bool {
    s.extra_properties
        .get("container-type")
        .is_some_and(|t| matches!(t.as_str(), "inline-size" | "size"))
}

/// A size query may depend on a percentage, a stretched grid area or
/// another layout-dependent dimension. Measure the query containers and
/// cascade their descendants again. Each nesting level can depend on
/// the preceding one, while size containment isolates the reverse path.
pub fn resolve_size_queries(
    doc: &dom::Document,
    sheets: &[css::Stylesheet],
    styles: &mut HashMap<dom::NodeId, ComputedStyle>,
    mut measure: impl FnMut(
        &HashMap<dom::NodeId, ComputedStyle>,
    ) -> (usize, HashMap<dom::NodeId, (f32, f32)>),
) {
    if !has_container_queries(sheets) {
        return;
    }
    if !styles.values().any(is_size_container) {
        return;
    }
    let mut previous = HashMap::new();
    let mut depth = 1;
    let mut pass = 0;
    while pass < depth {
        let (levels, sizes) = measure(styles);
        depth = depth.max(levels);
        if sizes == previous {
            break;
        }
        previous = sizes.clone();
        *styles = cascade_document(doc, sheets, None, None, sizes).0;
        pass += 1;
    }
}

/// The shared cascade body. When `os_dark` is `Some`, update this thread's appearance first;
/// otherwise use its existing appearance. Returns styles and the root's used color scheme.
pub(crate) fn cascade_document(
    doc: &dom::Document,
    sheets: &[css::Stylesheet],
    os_dark: Option<bool>,
    classes: Option<&mut Arc<ClassDependencies>>,
    sizes: HashMap<dom::NodeId, (f32, f32)>,
) -> (HashMap<dom::NodeId, ComputedStyle>, bool) {
    if let Some(dark) = os_dark {
        set_color_scheme_dark(dark);
    }
    let mut index = prepare_document(doc, sheets);
    index.query_sizes = sizes;
    // Each map entry holds a full computed style. Avoid moving these large
    // values during table growth even in small frames. Count only the
    // reachable elements that cascade_node visits, excluding detached trees.
    let mut out = HashMap::new();
    if doc.len() > 7 {
        let mut pending = vec![doc.root()];
        let mut elements = 0;
        while let Some(id) = pending.pop() {
            let node = doc.get(id);
            elements += usize::from(matches!(node.data, dom::NodeData::Element(_)));
            pending.extend(node.children.iter().copied().filter(|id| id.0 < doc.len()));
        }
        out.reserve(elements);
    }
    if let Some(classes) = classes {
        *classes = index.class_dependencies();
    }
    // The root inherits from a fresh default style (now themed by the resolved scheme above).
    let initial = ComputedStyle::default();
    // Custom properties (`--name`) inherit; the root starts with an empty environment.
    let initial_vars: Arc<HashMap<String, String>> = Arc::new(HashMap::new());
    cascade_node(
        doc,
        doc.root(),
        PathFilter::default(),
        &initial,
        &initial_vars,
        false,
        &index,
        &mut out,
    );
    // Group membership depends on the computed scroll-target-group value.
    if let Some(snapshot) = crate::overflow::with_link_states(doc, &out) {
        out.clear();
        cascade_node(
            &snapshot,
            snapshot.root(),
            PathFilter::default(),
            &initial,
            &initial_vars,
            false,
            &index,
            &mut out,
        );
    }
    if forced_colors_active() {
        apply_forced_colors(doc, doc.root(), false, (0, 0, 0), false, &mut out);
    }
    crate::counters::resolve(doc, &mut out);
    (out, root_used_scheme_dark())
}

/// Patch a complete cascade for small edits under identical sheets, viewport
/// and interaction state. Some(true) requests geometry, Some(false) preserves
/// it, and None leaves the map untouched for the normal full cascade.
pub fn restyle_edits(
    doc: &dom::Document,
    old: &dom::Document,
    sheets: &[css::Stylesheet],
    styles: &mut HashMap<dom::NodeId, ComputedStyle>,
) -> Option<bool> {
    let changed = doc.connected_changes(old, 64)?;
    if changed.is_empty() {
        return Some(false);
    }
    if forced_colors_active() {
        return None;
    }
    let mut removed = Vec::new();
    let mut structural = false;
    let mut roots = Vec::new();
    let mut reflow = false;
    for id in changed {
        let before = old.get(id);
        let after = doc.get(id);
        // A connected parent with a changed child list owns the entire
        // update for an attached or detached branch. A move between live
        // parents can change inherited state on both sides.
        if before.parent != after.parent {
            if old.in_document(id) && doc.in_document(id) {
                return None;
            }
            continue;
        }
        // The edited live ancestor covers descendants whose connection changed.
        if !doc.in_document(id) || !old.in_document(id) {
            continue;
        }
        if let (dom::NodeData::Text(a), dom::NodeData::Text(b)) = (&before.data, &after.data) {
            if a.trim().is_empty() != b.trim().is_empty() {
                return None;
            }
            reflow = true;
            continue;
        }
        let (dom::NodeData::Element(a), dom::NodeData::Element(b)) = (&before.data, &after.data)
        else {
            return None;
        };
        if before.parent == Some(doc.root())
            || !styles.contains_key(&id)
            || a.tag != b.tag
            || a.namespace != b.namespace
            || a.value != b.value
        {
            return None;
        }
        if before.children != after.children {
            // Recompute siblings as well as the inserted content. Their
            // position, adjacency and structural pseudo-classes may change.
            // Only evict branches actually removed from this parent.
            if !after.children.starts_with(&before.children) {
                let retained: std::collections::HashSet<_> =
                    after.children.iter().copied().collect();
                removed.extend(
                    before
                        .children
                        .iter()
                        .copied()
                        .filter(|n| !retained.contains(n)),
                );
            }
            // Group state and :checked can change outside an edited option.
            if matches!(b.tag.as_str(), "select" | "optgroup") {
                return None;
            }
            structural = true;
            reflow = true;
        }
        let mut check = before.clone();
        check.data = after.data.clone();
        check.children.clone_from(&after.children);
        if &check != after {
            return None;
        }
        for name in a
            .attrs
            .keys()
            .chain(b.attrs.keys().filter(|k| !a.attrs.contains_key(*k)))
        {
            if a.attrs.get(name) == b.attrs.get(name) {
                continue;
            }
            if b.tag == "img" && matches!(name.as_str(), "height" | "width" | "src") {
                reflow = true;
            } else {
                let local = matches!(
                    name.as_str(),
                    "style" | "hidden" | "class" | "tabindex" | "role"
                ) || name.starts_with("aria-")
                    || (name.starts_with("data-")
                        && !matches!(name.as_str(), "data-base-url" | "data-frame-host"))
                    || (b.tag.contains('-')
                        && b.namespace.is_none()
                        && !name.starts_with("data-")
                        && !matches!(
                            name.as_str(),
                            "id" | "lang" | "dir" | "is" | "slot" | "xml:lang"
                        ));
                if !local {
                    return None;
                }
            }
        }
        roots.push(id);
    }
    if structural {
        // A detached hovered or focused descendant can affect ancestors
        // outside the edited branch through :hover or :focus-within.
        for id in [interaction_hovered(), interaction_focused()]
            .into_iter()
            .flatten()
            .map(dom::NodeId)
        {
            if id.0 >= old.len() || old.in_document(id) != doc.in_document(id) {
                return None;
            }
        }
    }
    if roots.is_empty() {
        return Some(reflow);
    }
    let index = prepare_document(doc, sheets);
    let nonlocal = index.nonlocal.get_or_init(|| {
        let mut tests = NonlocalSelectors::default();
        for entry in index
            .by_class
            .values()
            .chain(index.by_id.values())
            .chain(index.by_type.values())
            .chain(index.by_attr.values())
            .chain(index.by_part.values())
            .flatten()
            .chain(&index.universal)
        {
            tests.record(&entry.compiled.selector, false);
        }
        for (entry, argument) in &index.slotted {
            tests.record(&entry.compiled.selector, false);
            tests.record(argument, false);
        }
        tests
    });
    if nonlocal.affected(old, doc, &roots, structural) {
        return None;
    }
    let mut updated = HashMap::new();
    for &id in &roots {
        // A changed slot or its ancestors may affect light-DOM children
        // outside the dirty subtree. Recompute those together.
        if doc.containing_shadow_root(id).is_some() {
            return None;
        }
        let parent_id = inheritance_parent(doc, id)?;
        let parent = styles.get(&parent_id)?;
        let mut cur = Some(parent_id);
        let mut hidden = false;
        let mut covered = false;
        while let Some(node) = cur {
            if roots.contains(&node) {
                covered = true;
                break;
            }
            hidden |= styles.get(&node).is_some_and(|s| s.display_none);
            cur = doc.get(node).parent;
        }
        if !covered {
            cascade_node(
                doc,
                id,
                PathFilter::for_node(doc, id),
                parent,
                &parent.custom_props,
                hidden,
                &index,
                &mut updated,
            );
        }
    }
    // All validation is complete. Evict the old descendants before
    // installing replacements, including nodes reinserted in this turn.
    while let Some(id) = removed.pop() {
        styles.remove(&id);
        removed.extend(old.get(id).children.iter().copied());
    }
    for (id, next) in updated {
        if styles.get(&id) != Some(&next) {
            styles.insert(id, next);
            reflow = true;
        }
    }
    if reflow {
        crate::counters::resolve(doc, styles);
    }
    Some(reflow)
}

fn prepare_document<'a>(doc: &dom::Document, sheets: &'a [css::Stylesheet]) -> SelectorIndex<'a> {
    // Collect `@property` registrations from all author sheets (later sheets / later rules win on
    // duplicate names, matching the cascade-order "last registration wins" behaviour).
    {
        let mut reg: Vec<css::PropertyRule> = Vec::new();
        for sheet in sheets.iter().filter(|s| sheet_applies(s)) {
            for pr in sheet
                .property_rules
                .iter()
                .filter_map(computed_registration)
            {
                reg.retain(|r| r.name != pr.name);
                reg.push(pr);
            }
        }
        for rule in doc.registered_properties.iter() {
            reg.retain(|r| r.name != rule.name);
            reg.push(rule.clone());
        }
        REGISTERED_PROPERTIES.with(|c| *c.borrow_mut() = reg);
    }
    // Collect `@namespace` bindings from all author sheets (later declarations win on duplicate
    // prefix / default).
    {
        let mut env = NamespaceEnv::default();
        for sheet in sheets.iter().filter(|s| sheet_applies(s)) {
            for ns in &sheet.namespace_rules {
                if ns.prefix.is_empty() {
                    env.default_ns = Some(ns.uri.clone());
                } else {
                    env.prefixes.retain(|(p, _)| p != &ns.prefix);
                    env.prefixes.push((ns.prefix.clone(), ns.uri.clone()));
                }
            }
        }
        NAMESPACE_BINDINGS.with(|c| *c.borrow_mut() = env);
    }
    // The UA rules depend only on the used theme. Share those immutable
    // sheets, but never carry selector matches across document mutations.
    static LIGHT: std::sync::OnceLock<css::Stylesheet> = std::sync::OnceLock::new();
    static DARK: std::sync::OnceLock<css::Stylesheet> = std::sync::OnceLock::new();
    set_root_used_scheme_dark(false);
    let mut ua = LIGHT.get_or_init(user_agent_stylesheet);
    let mut index = SelectorIndex::build(ua, sheets);
    let dark = resolve_root_color_scheme(doc, &index);
    set_root_used_scheme_dark(dark);
    if dark {
        ua = DARK.get_or_init(user_agent_stylesheet);
    }

    // Rule inclusion can depend on the rem basis through math expressions
    // in media/container queries. Rebuild only when an input has changed.
    // Only math expressions in query conditions consult the document's
    // rem basis. Declarations are resolved later against the live basis.
    let font_sensitive = std::cell::LazyCell::new(|| {
        std::iter::once(ua).chain(sheets).any(|sheet| {
            sheet.owner_media.as_deref().is_some_and(has_math_func)
                || sheet.import_media.iter().any(|q| has_math_func(q))
                || sheet.rules.iter().any(|r| {
                    r.media.as_deref().is_some_and(has_math_func)
                        || r.container.as_deref().is_some_and(has_math_func)
                })
        })
    });
    let previous_em = root_em();
    set_root_em(16.0);
    if dark || (previous_em != root_em() && *font_sensitive) {
        index = SelectorIndex::build(ua, sheets);
    }
    set_root_em(resolve_root_font_size(doc, &index));
    if root_em() != 16.0 && *font_sensitive {
        index = SelectorIndex::build(ua, sheets);
    }
    index
}

/// Resolve just the inheritance chain for a single computed-style read.
/// Selector matching still sees the whole document. Detached nodes and
/// forced-color backplates require the caller's normal document cascade.
pub fn cascade_ancestors(
    doc: &dom::Document,
    sheets: &[css::Stylesheet],
    id: dom::NodeId,
) -> Option<HashMap<dom::NodeId, ComputedStyle>> {
    cascade_path(doc, sheets, id, false, None)
}

/// Resolve a path and retain the active selector tests for later changes
/// to the classes of nodes outside that path.
pub fn cascade_ancestors_with_classes(
    doc: &dom::Document,
    sheets: &[css::Stylesheet],
    id: dom::NodeId,
    classes: &mut Option<Arc<ClassDependencies>>,
) -> Option<HashMap<dom::NodeId, ComputedStyle>> {
    cascade_path(doc, sheets, id, false, Some(classes))
}

/// Resolve the target's inheritance chain and all descendants for rendered text.
/// Unlike a standalone subtree, this preserves document custom properties and
/// ancestor visibility. The caller must fall back to a full cascade on None.
pub fn cascade_branch(
    doc: &dom::Document,
    sheets: &[css::Stylesheet],
    id: dom::NodeId,
) -> Option<HashMap<dom::NodeId, ComputedStyle>> {
    cascade_path(doc, sheets, id, true, None)
}

// Inheritance follows the flattened tree. Selector matching continues to
// use DOM parents, so a slot does not become a selector ancestor.
fn inheritance_parent(doc: &dom::Document, id: dom::NodeId) -> Option<dom::NodeId> {
    let parent = doc.get(id).parent?;
    if !doc.get(id).is_shadow_root {
        if let Some(root) = shadow_child(doc, parent) {
            let mut slots = HashMap::new();
            doc.assign_slots(root, &mut slots);
            for (slot, children) in slots {
                if children.contains(&id) {
                    return Some(slot);
                }
            }
        }
    }
    Some(parent)
}

fn shadow_child(doc: &dom::Document, id: dom::NodeId) -> Option<dom::NodeId> {
    doc.get(id)
        .children
        .iter()
        .copied()
        .find(|n| n.0 < doc.len() && doc.get(*n).is_shadow_root)
}

fn cascade_path(
    doc: &dom::Document,
    sheets: &[css::Stylesheet],
    id: dom::NodeId,
    descendants: bool,
    classes: Option<&mut Option<Arc<ClassDependencies>>>,
) -> Option<HashMap<dom::NodeId, ComputedStyle>> {
    if forced_colors_active()
        || id.0 >= doc.len()
        || !matches!(doc.get(id).data, dom::NodeData::Element(_))
    {
        return None;
    }
    let mut path = Vec::new();
    let mut current = id;
    while current != doc.root() {
        if current.0 >= doc.len() || path.len() >= doc.len() {
            return None;
        }
        path.push(current);
        current = inheritance_parent(doc, current)?;
    }
    let index = prepare_document(doc, sheets);
    if let Some(classes) = classes {
        *classes = Some(index.class_dependencies());
    }
    let mut out = HashMap::with_capacity(path.len());
    let mut parent = ComputedStyle::default();
    let mut parent_id = None;
    let mut vars = Arc::new(HashMap::new());
    let mut hidden = false;
    let mut ancestors = PathFilter::default();
    for node in path.into_iter().rev() {
        // The fragment backing a shadow root has no computed style of its own.
        if doc.get(node).is_shadow_root {
            continue;
        }
        if descendants && node == id {
            cascade_node(
                doc, node, ancestors, &parent, &vars, hidden, &index, &mut out,
            );
            break;
        }
        if let dom::NodeData::Element(el) = &doc.get(node).data {
            let (computed, inherited) = compute_element_style(
                doc,
                node,
                el,
                &parent,
                &vars,
                hidden,
                &index,
                &mut ancestors,
            );
            hidden |= computed.display_none;
            vars = inherited;
            // Once the child inherits from its parent, move that parent
            // into the cache without cloning its owned style data.
            if let Some(previous) = parent_id.replace(node) {
                out.insert(previous, parent);
            }
            parent = computed;
        }
    }
    if let Some(previous) = parent_id {
        out.insert(previous, parent);
    }
    Some(out)
}

/// Map one style's colors to system colors. `text_color` is the forced text color (LinkText for
/// links, else CanvasText); `paint_bg` requests a Canvas background (a painted box, or a text
/// backplate). Border → CanvasText; a transparent box stays transparent; box shadows are dropped;
/// background images/gradients are preserved (text reads over them).
fn force_style_colors(
    s: &mut ComputedStyle,
    text_color: (u8, u8, u8),
    paint_bg: bool,
    drop_img: bool,
) {
    // Capture the author colors so `computedStyleMap` can still report the computed value (forced
    // colors are a used-value transform, not a computed-value one).
    s.pre_forced = Some((s.color, s.background_color, s.border_color));
    // Author-specified system colors are preserved (not re-mapped).
    if !s.color_is_system {
        s.color = text_color;
    }
    if !s.border_is_system {
        s.border_colors = None;
        s.border_color = (0, 0, 0); // CanvasText
    }
    if (s.background_color.is_some() || paint_bg) && !s.bg_is_system {
        s.background_color = Some((255, 255, 255)); // Canvas
    }
    // On regular elements (not the root/body, whose image propagates to the viewport): a
    // non-url() background image — a gradient — is always dropped; a url() image is dropped only
    // when the backplate covers it (i.e. the box has text). A url() image on a box with no text
    // stays visible.
    if drop_img {
        s.background_gradient = None;
        s.extra_properties.remove("background-image");
        if paint_bg {
            s.background_image_url = None;
        }
    }
    s.box_shadows.clear();
    s.outline = None;
    s.outline_offset = 0.;
    s.text_shadows = None;
    // Forced colors resolves `color-scheme` to `light dark` (the UA controls the actual colors).
    s.color_scheme = ColorScheme::LightDark;
}

/// In forced colors mode, replace author text/background/border colors with system colors
/// (CanvasText / Canvas), skipping any element (or descendant of an element) with
/// `forced-color-adjust: none`. `forced-color-adjust` inherits, hence the `ancestor_off` flag.
pub(crate) fn apply_forced_colors(
    doc: &dom::Document,
    id: dom::NodeId,
    ancestor_off: bool,
    parent_color: (u8, u8, u8),
    visited_ancestor: bool,
    out: &mut HashMap<dom::NodeId, ComputedStyle>,
) {
    let off = ancestor_off || out.get(&id).is_some_and(|s| s.forced_color_adjust_off);
    // A descendant of a visited link is itself "visited" for the painter's VisitedText mapping.
    let this_visited = visited_ancestor
        || matches!(&doc.get(id).data,
            dom::NodeData::Element(e) if e.tag == "a"
                && e.attrs.get("href").is_some_and(|h| { let h = h.trim(); h.is_empty() || h.starts_with('#') }));
    // The forced color this element contributes to `currentColor`/inheritance for its descendants.
    let mut my_color = parent_color;
    if off {
        // forced-color-adjust:none/preserve: keep author colors, BUT an inherited `color` (or
        // `currentColor`/`inherit`) still follows the forced ancestor — so currentColor resolves to
        // the forced color even inside a `none` subtree.
        if let Some(s) = out.get_mut(&id) {
            if !s.color_explicit {
                s.color = parent_color;
            }
            // `background: currentColor` follows the (now forced) color.
            if s.bg_is_currentcolor {
                s.background_color = Some(s.color);
            }
            my_color = s.color;
        }
    }
    if !off {
        // A hyperlink's text takes LinkText, or VisitedText when the link is visited; everything
        // else takes CanvasText. A link whose href is empty or a pure fragment targets the current
        // page, which is in history — i.e. visited.
        let link_kind = match &doc.get(id).data {
            dom::NodeData::Element(e) if e.tag == "a" => e.attrs.get("href").map(|h| {
                let h = h.trim();
                h.is_empty() || h.starts_with('#') // visited (current page) vs unvisited
            }),
            _ => None,
        };
        let is_link = link_kind.is_some();
        // The *computed* link color is always LinkText, even for visited links — getComputedStyle
        // must not leak visited state. The painter maps a flagged visited link's LinkText to
        // VisitedText at paint time (see `this_visited`).
        // A link's text takes LinkText. Otherwise the forced color INHERITS: an element with its own
        // explicit color is forced to CanvasText, but one that inherits its color follows the forced
        // ancestor (e.g. an SVG shape inside a link uses the link's color via currentColor).
        let text_color = if is_link {
            (0, 0, 238) // LinkText
        } else if out.get(&id).is_some_and(|s| !s.color_explicit) {
            parent_color
        } else {
            (0, 0, 0) // CanvasText
        };
        // The backplate: an element directly containing *visible* non-whitespace text paints a
        // Canvas block behind it so the text stays readable over images. We approximate the per-line
        // backplate with a Canvas background on the text box — exactly how the WPT refs simulate it.
        // No backplate for visibility:hidden/collapse text (it isn't painted).
        let visible = out
            .get(&id)
            .is_none_or(|s| matches!(s.visibility, Visibility::Visible));
        let has_text = visible
            && doc.get(id).children.iter().any(
                |&c| matches!(&doc.get(c).data, dom::NodeData::Text(t) if !t.trim().is_empty()),
            );
        // Keep the background image on the root/body (it propagates to the viewport); drop it
        // elsewhere.
        let is_root_or_body = matches!(&doc.get(id).data,
            dom::NodeData::Element(e) if e.tag == "html" || e.tag == "body");
        // `<mark>` is a highlight: forced colors maps it to the Mark/MarkText system colors (its
        // default highlight), not Canvas/CanvasText.
        let is_mark = matches!(&doc.get(id).data, dom::NodeData::Element(e) if e.tag == "mark");
        if let Some(s) = out.get_mut(&id) {
            force_style_colors(s, text_color, has_text, !is_root_or_body);
            if is_mark {
                s.background_color = Some((255, 255, 0)); // Mark
            }
            if s.bg_is_currentcolor && !s.bg_is_system {
                s.background_color = Some(s.color);
            }
            // A link's border takes its link color (LinkText/VisitedText), not CanvasText. Its
            // outline-color and caret-color resolve to `color`, so they follow automatically.
            if is_link && !s.border_is_system {
                s.border_color = text_color;
            }
            s.visited_link = this_visited;
            // ::before / ::after generated boxes are forced too (a pseudo with `content` is text).
            if let Some(letter) = s.first_letter.as_mut() {
                force_style_colors(letter, (0, 0, 0), true, true);
            }
            if let Some(b) = s.before.as_mut() {
                let txt = b.content.is_some();
                force_style_colors(b, (0, 0, 0), txt, true);
            }
            if let Some(a) = s.after.as_mut() {
                let txt = a.content.is_some();
                force_style_colors(a, (0, 0, 0), txt, true);
            }
        }
        // This element's forced color (LinkText/VisitedText/CanvasText, or a preserved system color)
        // is what its descendants inherit for `currentColor`.
        my_color = out.get(&id).map_or(text_color, |s| s.color);
    }
    for child in doc.get(id).children.clone() {
        apply_forced_colors(doc, child, off, my_color, this_visited, out);
    }
}

/// Cascade only the subtree rooted at `root_id` (e.g. an `<iframe>` facade document's body),
/// returning computed styles for it and its descendants. Author `sheets` apply; `@media` queries
/// evaluate against the CURRENT viewport (callers set [`set_viewport_metrics`] to the iframe's own
/// size first, so the iframe gets its own media context). The subtree root inherits initial values.
pub fn cascade_subtree(
    doc: &dom::Document,
    root_id: dom::NodeId,
    sheets: &[css::Stylesheet],
) -> HashMap<dom::NodeId, ComputedStyle> {
    // @property registrations from this document's sheets (last wins on duplicate names).
    {
        let mut reg: Vec<css::PropertyRule> = Vec::new();
        for sheet in sheets.iter().filter(|s| sheet_applies(s)) {
            for pr in sheet
                .property_rules
                .iter()
                .filter_map(computed_registration)
            {
                reg.retain(|r| r.name != pr.name);
                reg.push(pr);
            }
        }
        REGISTERED_PROPERTIES.with(|c| *c.borrow_mut() = reg);
    }
    // @namespace bindings from this document's sheets.
    {
        let mut env = NamespaceEnv::default();
        for sheet in sheets.iter().filter(|s| sheet_applies(s)) {
            for ns in &sheet.namespace_rules {
                if ns.prefix.is_empty() {
                    env.default_ns = Some(ns.uri.clone());
                } else {
                    env.prefixes.push((ns.prefix.clone(), ns.uri.clone()));
                }
            }
        }
        NAMESPACE_BINDINGS.with(|c| *c.borrow_mut() = env);
    }
    let ua = user_agent_stylesheet();
    let index = SelectorIndex::build(&ua, sheets);
    let initial = ComputedStyle::default();
    let initial_vars: Arc<HashMap<String, String>> = Arc::new(HashMap::new());
    let mut out = HashMap::new();
    cascade_node(
        doc,
        root_id,
        PathFilter::for_node(doc, root_id),
        &initial,
        &initial_vars,
        false,
        &index,
        &mut out,
    );
    out
}

/// The current viewport metrics `(width, height, device_pixel_ratio)` in CSS px — what `@media`
/// queries are evaluated against on the calling thread. Lets callers save/restore an override (e.g. an
/// iframe's own size for a subtree cascade).
pub fn viewport_metrics() -> (f32, f32, f32) {
    (
        f32::from_bits(VIEWPORT_W_BITS.get()),
        f32::from_bits(VIEWPORT_H_BITS.get()),
        f32::from_bits(VIEWPORT_DPR_BITS.get()),
    )
}

/// Resolve the root element's used `font-size` (px) — the `rem` basis. Computed with `rem` = the
/// 16px initial (per spec, `rem` on the root refers to the initial value), so the result can't
/// depend on itself. Falls back to 16 when there's no `<html>` element.
fn resolve_root_font_size(doc: &dom::Document, index: &SelectorIndex<'_>) -> f32 {
    let initial = ComputedStyle::default();
    let initial_vars: Arc<HashMap<String, String>> = Arc::new(HashMap::new());
    if let Some(html) = find_element(doc, "html") {
        if let dom::NodeData::Element(el) = &doc.get(html).data {
            let (s, _) = compute_element_style(
                doc,
                html,
                el,
                &initial,
                &initial_vars,
                false,
                index,
                &mut PathFilter::for_node(doc, html),
            );
            return s.font_size;
        }
    }
    16.0
}

/// Resolve the root's *used* color scheme (true = dark) for one cascade. Reads the page's
/// `color-scheme` opt-in (which determines whether the UA renders a dark canvas + light text) and
/// combines it with the OS appearance:
///
/// 1. Cascade `<html>` for real (so a `color-scheme` set under `@media (prefers-color-scheme:dark)`
///    or via `:root{…}` is picked up), then fall back to `<body>` if `<html>` left it `Normal`.
/// 2. If still `Normal`, honor a `<meta name="color-scheme" content="…">` in `<head>`, mapped like
///    the property.
/// 3. Apply [`ColorScheme::resolves_dark`] against the OS flag: only-dark → dark; only-light/normal
///    → light; `light dark` (both) → follow the OS.
///
/// Runs the pre-pass with the dark UA defaults *disabled* (`set_root_used_scheme_dark(false)`) so
/// the property read doesn't depend on its own result. The caller stores the returned value.
fn resolve_root_color_scheme(doc: &dom::Document, index: &SelectorIndex<'_>) -> bool {
    let initial = ComputedStyle::default();
    let initial_vars: Arc<HashMap<String, String>> = Arc::new(HashMap::new());

    let mut scheme = ColorScheme::Normal;
    if let Some(html) = find_element(doc, "html") {
        if let dom::NodeData::Element(el) = &doc.get(html).data {
            let (s, _) = compute_element_style(
                doc,
                html,
                el,
                &initial,
                &initial_vars,
                false,
                index,
                &mut PathFilter::for_node(doc, html),
            );
            scheme = s.color_scheme;
        }
    }
    if scheme == ColorScheme::Normal {
        if let Some(body) = find_element(doc, "body") {
            if let dom::NodeData::Element(el) = &doc.get(body).data {
                let (s, _) = compute_element_style(
                    doc,
                    body,
                    el,
                    &initial,
                    &initial_vars,
                    false,
                    index,
                    &mut PathFilter::for_node(doc, body),
                );
                scheme = s.color_scheme;
            }
        }
    }
    if scheme == ColorScheme::Normal {
        if let Some(meta) = meta_color_scheme(doc) {
            scheme = meta;
        }
    }
    scheme.resolves_dark(color_scheme_dark())
}

/// Depth-first search for the first element with the given (lowercase) tag name.
pub(crate) fn find_element(doc: &dom::Document, tag: &str) -> Option<dom::NodeId> {
    fn walk(doc: &dom::Document, id: dom::NodeId, tag: &str) -> Option<dom::NodeId> {
        if id.0 >= doc.len() {
            return None;
        }
        if let dom::NodeData::Element(el) = &doc.get(id).data {
            if el.tag.eq_ignore_ascii_case(tag) {
                return Some(id);
            }
        }
        for &c in &doc.get(id).children {
            if let Some(found) = walk(doc, c, tag) {
                return Some(found);
            }
        }
        None
    }
    walk(doc, doc.root(), tag)
}

/// Read a `<meta name="color-scheme" content="…">` (the HTML opt-in equivalent of the CSS
/// property) and map its `content` like `color-scheme`. Returns the first such meta's value.
pub(crate) fn meta_color_scheme(doc: &dom::Document) -> Option<ColorScheme> {
    fn walk(doc: &dom::Document, id: dom::NodeId) -> Option<ColorScheme> {
        if id.0 >= doc.len() {
            return None;
        }
        if let dom::NodeData::Element(el) = &doc.get(id).data {
            if el.tag.eq_ignore_ascii_case("meta")
                && el
                    .attrs
                    .get("name")
                    .is_some_and(|n| n.eq_ignore_ascii_case("color-scheme"))
            {
                if let Some(content) = el.attrs.get("content") {
                    if let Some(cs) = parse_color_scheme(&content.to_ascii_lowercase()) {
                        return Some(cs);
                    }
                }
            }
        }
        for &c in &doc.get(id).children {
            if let Some(found) = walk(doc, c) {
                return Some(found);
            }
        }
        None
    }
    walk(doc, doc.root())
}

/// One indexed selector. Identifies the rule by its global slot and carries everything needed
/// to confirm a full compound match and slot the result into the cascade ordering.
pub(crate) struct Entry {
    /// 0 = UA origin, 1 = author origin (matches `MatchEntry.origin`).
    pub(crate) origin: u8,
    /// Global source order, incremented across UA rules then author rules in sheet/rule order
    /// — identical to the `order` the brute-force scan assigns.
    pub(crate) order: usize,
    /// Keep the filter inline so rejected candidates never dereference the compiled selector.
    required: [u16; 3],
    pub(crate) compiled: Arc<Compiled>,
}

/// An index over all UA + author selectors, bucketed most-selective-key-first so a given
/// element only has to test the handful of rules that could plausibly match it (those keyed
/// by id, class, tag, attribute name, or the universal/`:root` catch-all) instead of
/// every rule in every sheet.
///
/// Filter media conditions once per cascade. Size queries are evaluated
/// later because matching elements can have different containers.
pub(crate) struct SelectorIndex<'a> {
    query_sizes: HashMap<dom::NodeId, (f32, f32)>,
    // Keep live scope separate from reusable selector buckets.
    scopes: Vec<Option<usize>>,
    scope_runs: HashMap<Option<usize>, Vec<std::ops::Range<usize>>>,
    slot_rules: HashMap<dom::NodeId, Vec<usize>>,
    assignments: std::cell::OnceCell<HashMap<dom::NodeId, dom::NodeId>>,
    layers: HashMap<&'a str, usize>,
    functions: HashMap<&'a str, &'a css::CustomFunction>,
    has_cache: HasCache,
    keyframes: HashMap<&'a str, &'a [css::Rule]>,
    position_tries: HashMap<&'a str, &'a css::PositionTryRule>,
    pub(crate) rules: Vec<&'a css::Rule>,
    buckets: Arc<SelectorBuckets>,
}

impl std::ops::Deref for SelectorIndex<'_> {
    type Target = SelectorBuckets;
    fn deref(&self) -> &Self::Target {
        &self.buckets
    }
}

// Only immutable syntax and its global rule slots may survive a cascade.
// Resolve declarations and URLs through the current sheets, and keep the
// :has match cache local to this document traversal.
#[derive(Default)]
pub(crate) struct SelectorBuckets {
    nonlocal: OnceLock<NonlocalSelectors>,
    classes: OnceLock<Arc<ClassDependencies>>,
    pub(crate) by_id: HashMap<String, Vec<Entry>>,
    pub(crate) by_class: HashMap<String, Vec<Entry>>,
    pub(crate) by_type: HashMap<String, Vec<Entry>>,
    by_attr: HashMap<String, Vec<Entry>>,
    by_part: HashMap<String, Vec<Entry>>,
    slotted: Vec<(Entry, ComplexSelector)>,
    pub(crate) universal: Vec<Entry>,
}

impl SelectorBuckets {
    // Attribute matching folds ASCII case, including on foreign elements.
    // Visit each bucket once even if two DOM names differ only in case.
    pub(crate) fn attribute_entries<'a>(
        &'a self,
        el: &'a dom::ElementData,
    ) -> impl Iterator<Item = &'a Entry> {
        el.attrs
            .keys()
            .enumerate()
            .filter_map(move |(i, name)| {
                if self.by_attr.is_empty() {
                    return None;
                }
                let lower;
                let key = if name.bytes().any(|b| b.is_ascii_uppercase()) {
                    lower = name.to_ascii_lowercase();
                    lower.as_str()
                } else {
                    name.as_str()
                };
                let bucket = self.by_attr.get(key)?;
                (!el.attrs.keys().take(i).any(|k| k.eq_ignore_ascii_case(key))).then_some(bucket)
            })
            .flatten()
    }

    fn class_dependencies(&self) -> Arc<ClassDependencies> {
        self.classes
            .get_or_init(|| {
                let mut deps = ClassDependencies::default();
                for entry in self
                    .by_class
                    .values()
                    .chain(self.by_id.values())
                    .chain(self.by_type.values())
                    .chain(self.by_attr.values())
                    .chain(self.by_part.values())
                    .flatten()
                    .chain(&self.universal)
                {
                    deps.record(&entry.compiled.selector);
                }
                for (entry, argument) in &self.slotted {
                    deps.record(&entry.compiled.selector);
                    deps.record(argument);
                }
                Arc::new(deps)
            })
            .clone()
    }
}

// The theme and root font prepasses and subsequent DOM queries usually see
// the same selectors in the same order. Keep syntax for the preview, parsed page and scripted page.
// Declarations, media conditions and matching still use the current document.
#[derive(Default)]
struct SelectorCache {
    entries: Vec<(Arc<str>, Option<Arc<Compiled>>)>,
    buckets: Option<Arc<SelectorBuckets>>,
    counts: Vec<usize>,
    ua_len: usize,
    next: usize,
    bytes: usize,
}

impl SelectorCache {
    fn compile(&mut self, source: &str) -> Option<Arc<Compiled>> {
        if self.next >= 32_768 || source.len() > 2 * 1024 * 1024 - self.bytes {
            return compile_selector(source).map(Arc::new);
        }
        self.bytes += source.len();
        let i = self.next;
        self.next += 1;
        if let Some((old, parsed)) = self.entries.get(i) {
            if old.as_ref() == source {
                return parsed.clone();
            }
        }
        let parsed = compile_selector(source).map(Arc::new);
        let entry = (source.into(), parsed.clone());
        if i == self.entries.len() {
            self.entries.push(entry);
        } else {
            self.entries[i] = entry;
        }
        parsed
    }
}

thread_local! {
    #[cfg(test)]
    static INDEX_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PREVIOUS_SELECTORS: std::cell::RefCell<Vec<Arc<SelectorCache>>> = const { std::cell::RefCell::new(Vec::new()) };
    static LAST_SELECTORS: std::cell::RefCell<Arc<SelectorCache>> = std::cell::RefCell::default();
}

/// Immutable selector syntax from a layout pass. The receiving thread still
/// validates rule order, origin, active media and selector text on every lookup.
pub struct SelectorSnapshot(Arc<SelectorCache>);

impl SelectorSnapshot {
    pub fn capture() -> Option<Self> {
        LAST_SELECTORS.with_borrow(|cache| cache.buckets.as_ref().map(|_| Self(cache.clone())))
    }

    pub fn install(self) {
        LAST_SELECTORS.set(self.0);
    }
}

#[cfg(test)]
mod selector_cache_tests {
    use super::*;

    #[test]
    fn partial_cascades_retain_ancestors_and_inherited_variables() {
        let doc =
            html::parse("<main><section><p><span>text</span></p></section><aside></aside></main>");
        let sheets = [css::parse(
            "main { --size: 12px } section { --size: 23px } * { font-size: var(--size) }",
        )];
        let main = find_element(&doc, "main").unwrap();
        let section = find_element(&doc, "section").unwrap();
        let p = find_element(&doc, "p").unwrap();
        let span = find_element(&doc, "span").unwrap();
        let aside = find_element(&doc, "aside").unwrap();
        for styles in [
            cascade_ancestors(&doc, &sheets, span).unwrap(),
            cascade_branch(&doc, &sheets, p).unwrap(),
        ] {
            assert_eq!(styles[&main].font_size, 12.);
            for id in [section, p, span] {
                assert_eq!(styles[&id].font_size, 23.);
            }
            assert!(!styles.contains_key(&aside));
        }
    }

    #[test]
    fn attribute_buckets_skip_unrelated_rules_and_fold_names_once() {
        let mut doc = html::parse("<p data-id='a'></p>");
        let p = find_element(&doc, "p").unwrap();
        let dom::NodeData::Element(el) = &mut doc.get_mut(p).data else {
            unreachable!()
        };
        el.attrs.insert("DATA-ID".into(), "b".into());
        el.attrs.insert("viewBox".into(), "0 0 1 1".into());
        let ua = css::parse("");
        let sheets = [css::parse(
            "[missing] { color: red } [data-ID]::before { content: 'x' } [viewbox] { width: 3px }",
        )];
        let index = SelectorIndex::build(&ua, &sheets);
        assert!(index.universal.is_empty());
        let mut slots: Vec<_> = candidate_entries(&index, el)
            .iter()
            .map(|entry| entry.order)
            .collect();
        slots.sort_unstable();
        assert_eq!(slots, [1, 2]);
    }

    #[test]
    fn ancestor_filter_rejects_absent_classes_but_keeps_sibling_and_alternative_matches() {
        let doc = html::parse(
            "<main id='page' class='news uk' data-theme='day'><aside class='promo'></aside><section class='story'><p class='lead' title='headline'></p></section></main>",
        );
        let p = find_element(&doc, "p").unwrap();
        let section = find_element(&doc, "section").unwrap();
        let ancestors = PathFilter::default();
        let absent = compile_selector(".missing .lead").unwrap();
        assert!(!ancestors.allows(&absent.required));
        let sheets = [css::parse(
            ".news.uk > .promo + .story .lead { width: 30px }
             :is(.other, .news) .story > p { height: 20px }
             #page[DATA-THEME] p[TITLE] { color: red }
             .story > .news .lead { width: 50px }",
        )];
        // The last selector has all the right classes in the wrong order.
        // A positive filter result still needs the full matcher.
        for styles in [
            cascade(&doc, &sheets),
            cascade_branch(&doc, &sheets, section).unwrap(),
            cascade_ancestors(&doc, &sheets, p).unwrap(),
            cascade_subtree(&doc, section, &sheets),
        ] {
            assert_eq!(styles[&p].width, Some(30.));
            assert_eq!(styles[&p].height, Some(20.));
            assert_eq!(styles[&p].color, (255, 0, 0));
        }
    }

    #[test]
    fn document_and_branch_share_index_with_compatible_root_passes() {
        let doc = html::parse("<html><body><p>text</p></body></html>");
        let p = find_element(&doc, "p").unwrap();
        let light = [css::parse("p {width:2rem}")];
        set_root_em(16.);
        INDEX_BUILDS.set(0);
        let styles = cascade(&doc, &light);
        assert_eq!(styles[&p].width, Some(32.));
        assert_eq!(INDEX_BUILDS.get(), 1);
        INDEX_BUILDS.set(0);
        let branch = cascade_branch(&doc, &light, p).unwrap();
        assert_eq!(branch[&p].width, Some(32.));
        assert_eq!(INDEX_BUILDS.get(), 1);

        let resized = [css::parse("html {font-size:10px} p {width:2rem}")];
        INDEX_BUILDS.set(0);
        assert_eq!(cascade(&doc, &resized)[&p].width, Some(20.));
        assert_eq!(INDEX_BUILDS.get(), 1);
        let conditional = [css::parse(
            "html {font-size:12px} @media (min-width:calc(2rem)) { p {width:2rem} }",
        )];
        INDEX_BUILDS.set(0);
        assert_eq!(cascade(&doc, &conditional)[&p].width, Some(24.));
        assert_eq!(INDEX_BUILDS.get(), 3);

        let dark = [css::parse(
            "html {color-scheme:dark; font-size:20px} p {width:2rem}",
        )];
        let styles = cascade(&doc, &dark);
        assert_eq!(styles[&p].width, Some(40.));
        assert_eq!(styles[&p].color, (232, 232, 232));
        let styles = cascade(&doc, &light);
        assert_eq!(styles[&p].width, Some(32.));
        assert_eq!(styles[&p].color, (0, 0, 0));
    }

    #[test]
    fn repeated_index_builds_reuse_syntax_but_refresh_rules() {
        let ua = css::Stylesheet::default();
        let first = [css::parse(".foo { color: red } .bar { width: 2px }")];
        let second = [css::parse(".foo { color: blue } .baz { width: 3px }")];
        let before = SelectorIndex::build(&ua, &first);
        let after = SelectorIndex::build(&ua, &second);
        assert!(Arc::ptr_eq(
            &before.by_class["foo"][0].compiled,
            &after.by_class["foo"][0].compiled
        ));
        assert_eq!(
            after.rules[after.by_class["foo"][0].order].declarations[0].1,
            "blue"
        );
        assert!(!after.by_class.contains_key("bar"));
        assert!(after.by_class.contains_key("baz"));
        let mut disabled = second;
        disabled[0].owner_media = Some("not all".into());
        let empty = SelectorIndex::build(&ua, &disabled);
        assert!(empty.by_class.is_empty());
        LAST_SELECTORS.with_borrow(|cache| assert!(cache.entries.is_empty()));
    }

    #[test]
    fn large_selector_buckets_follow_live_shadow_scopes_and_host_rules() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        let outside = doc.append_element(body, "div");
        let mut sheets = vec![css::parse("div{width:300px}")];
        let mut cards = Vec::new();
        for i in 1..=40 {
            let host = doc.append_element(body, "x-card");
            let root = doc.append_element(host, "shadow-root");
            doc.get_mut(root).is_shadow_root = true;
            let child = doc.append_element(root, "div");
            let mut sheet = css::parse(&format!(":host{{height:{i}px}}div{{width:{i}px}}"));
            sheet.shadow_root = Some(root.0);
            sheets.push(sheet);
            cards.push((host, child));
        }
        for reverse in [false, true] {
            if reverse {
                // Same syntax and declarations, different adopting roots.
                let mut roots: Vec<_> = sheets[1..].iter().map(|s| s.shadow_root).collect();
                for sheet in &mut sheets[1..] {
                    sheet.shadow_root = roots.pop().unwrap();
                }
            }
            let map = cascade(&doc, &sheets);
            assert_eq!(map[&outside].width, Some(300.));
            for (i, &(host, child)) in cards.iter().enumerate() {
                let value = if reverse { 40 - i } else { i + 1 };
                assert_eq!(map[&host].height, Some(value as f32));
                assert_eq!(map[&child].width, Some(value as f32));
                assert_eq!(map[&child].display, Display::Block);
            }
        }
    }

    #[test]
    fn cached_buckets_use_live_declarations_and_preserve_grouping_and_origin() {
        let ua = css::Stylesheet::default();
        let first = [css::parse(".a, .b { width: 1px } .c { width: 2px }")];
        let edited = [css::parse(".a, .b { width: 3px } .c { width: 4px }")];
        let grouped = [css::parse(".a { width: 1px } .b, .c { width: 5px }")];
        let before = SelectorIndex::build(&ua, &first);
        let after = SelectorIndex::build(&ua, &edited);
        assert!(Arc::ptr_eq(&before.buckets, &after.buckets));
        assert_eq!(
            after.rules[after.by_class["b"][0].order].declarations[0].1,
            "3px"
        );
        let moved = SelectorIndex::build(&ua, &grouped);
        assert_eq!(moved.by_class["b"][0].order, 1);
        assert_eq!(moved.by_class["b"][0].origin, 1);
        let as_ua = SelectorIndex::build(&grouped[0], &[]);
        assert_eq!(as_ua.by_class["b"][0].origin, 0);
    }

    #[test]
    fn grouped_media_rules_follow_the_current_viewport_and_container() {
        let ua = css::Stylesheet::default();
        let sheets = [css::parse(
            "@media (max-width: 800px) {
                .small { color: red }
                .also-small { color: green }
                @container (min-width: 500px) { .medium { width: 1px } }
             }
             .always { color: blue }
             @media (min-width: 801px) { .wide { color: black } }",
        )];
        let original = viewport_metrics();
        for width in [1280., 600., 400., 1280.] {
            set_viewport_metrics(width, 800., 1.);
            let index = SelectorIndex::build(&ua, &sheets);
            assert!(index.by_class.contains_key("always"));
            assert_eq!(index.by_class.contains_key("small"), width <= 800.);
            assert_eq!(index.by_class.contains_key("also-small"), width <= 800.);
            assert_eq!(index.by_class.contains_key("medium"), width <= 800.);
            assert_eq!(index.by_class.contains_key("wide"), width > 800.);
        }
        set_viewport_metrics(original.0, original.1, original.2);
    }

    #[test]
    fn worker_reuses_selector_syntax_but_reads_its_own_rules() {
        let ua = css::Stylesheet::default();
        let sheets = [css::parse(".shared { width: 12px }")];
        let original = SelectorIndex::build(&ua, &sheets);
        let snapshot = SelectorSnapshot::capture().unwrap();
        let buckets = original.buckets.clone();
        std::thread::spawn(move || {
            snapshot.install();
            let ua = css::Stylesheet::default();
            let current = [css::parse(".shared { width: 24px }")];
            let reused = SelectorIndex::build(&ua, &current);
            assert!(Arc::ptr_eq(&buckets, &reused.buckets));
            assert_eq!(reused.rules[0].declarations[0].1, "24px");
            let changed = [css::parse(".different { width: 24px }")];
            let rebuilt = SelectorIndex::build(&ua, &changed);
            assert!(!Arc::ptr_eq(&buckets, &rebuilt.buckets));
            assert!(!rebuilt.by_class.contains_key("shared"));
        })
        .join()
        .unwrap();
        assert_eq!(original.rules[0].declarations[0].1, "12px");
    }

    #[test]
    fn revisiting_a_prefix_reuses_its_index_with_live_rules() {
        let ua = css::Stylesheet::default();
        let prefix = [css::parse(".lead { color: red }")];
        let full = [css::parse(".lead { color: red } .footer { color: blue }")];
        let dynamic = [css::parse(
            ".banner { display: none } .lead { color: green }",
        )];
        let first = SelectorIndex::build(&ua, &prefix);
        SelectorIndex::build(&ua, &full);
        SelectorIndex::build(&ua, &dynamic);
        let edited = [css::parse(".lead { color: purple }")];
        let again = SelectorIndex::build(&ua, &edited);
        assert!(Arc::ptr_eq(&first.buckets, &again.buckets));
        assert_eq!(again.rules[0].declarations[0].1, "purple");
        assert!(!again.by_class.contains_key("footer"));
    }

    #[test]
    fn over_budget_selectors_still_compile_without_retaining_more_syntax() {
        let mut cache = SelectorCache {
            bytes: 2 * 1024 * 1024,
            ..Default::default()
        };
        assert!(cache.compile("article").is_some());
        assert!(cache.entries.is_empty());
    }
}

fn scope_root(
    doc: &dom::Document,
    id: dom::NodeId,
    selector: &str,
) -> Option<(dom::NodeId, usize)> {
    let mut node = Some(id);
    let mut hops = 0;
    while let Some(n) = node {
        if el_of(doc, n).is_some() && element_matches(doc, n, selector) == Some(true) {
            return Some((n, hops));
        }
        node = doc.get(n).parent;
        hops += 1;
    }
    None
}

impl<'a> SelectorIndex<'a> {
    pub(crate) fn matches(&self, doc: &dom::Document, id: dom::NodeId, entry: &Entry) -> bool {
        if entry.origin != 0
            && !self.scopes.is_empty()
            && self.scopes[entry.order] != doc.containing_shadow_root(id).map(|n| n.0)
            // A constructed :host rule targets the element just outside
            // its own tree. Other selectors remain confined to that tree.
            && !self.scopes[entry.order].is_some_and(|root| {
                entry.compiled.targets_adopting_host()
                    && root < doc.len()
                    && doc.get(dom::NodeId(root)).parent == Some(id)
            })
        {
            return false;
        }
        if let Some(scope) = self.rules[entry.order].scope.as_deref() {
            let Some((root, _)) = scope_root(doc, id, scope) else {
                return false;
            };
            let mut selector = entry.compiled.selector.clone();
            return crate::selector::prepare_query(&mut selector, None, Some(root))
                && match_selector(doc, id, &selector, Some(&self.has_cache));
        }
        let host = self
            .scopes
            .get(entry.order)
            .copied()
            .flatten()
            .filter(|&root| root < doc.len())
            .and_then(|root| doc.get(dom::NodeId(root)).parent);
        entry.compiled.in_adopted_scope(doc, id)
            && match_scoped_selector(
                doc,
                id,
                &entry.compiled.selector,
                Some(&self.has_cache),
                host,
            )
    }

    pub(crate) fn build(
        ua: &'a css::Stylesheet,
        author: &'a [css::Stylesheet],
    ) -> SelectorIndex<'a> {
        #[cfg(test)]
        INDEX_BUILDS.set(INDEX_BUILDS.get() + 1);
        let mut keyframes = HashMap::new();
        let mut position_tries = HashMap::new();
        let mut rules = Vec::with_capacity(
            ua.rules.len() + author.iter().map(|s| s.rules.len()).sum::<usize>(),
        );
        let mut scopes = Vec::new();
        let mut layers = HashMap::new();
        let mut functions = HashMap::new();
        let scoped = author.iter().any(|s| s.shadow_root.is_some());
        let mut counts = Vec::with_capacity(rules.capacity());
        // A single @media block expands to many rules with identical query
        // text. Keep only the last answer for this build so a viewport,
        // theme or root font change always gets a fresh evaluation.
        let mut last_media = None;
        let mut matches_media = |query: &'a str| {
            if let Some((previous, result)) = last_media {
                if previous == query {
                    return result;
                }
            }
            let result = media_applies(Some(query));
            last_media = Some((query, result));
            result
        };
        for (i, sheet) in std::iter::once(ua).chain(author).enumerate() {
            let enabled = i == 0 || sheet_applies(sheet);
            if enabled && i != 0 {
                for layer in &sheet.layers {
                    let order = layers.len();
                    layers.entry(layer.as_str()).or_insert(order);
                }
                for f in &sheet.functions {
                    functions.insert(f.name.as_str(), f);
                }
                for (name, frames) in &sheet.keyframes {
                    keyframes.insert(name.as_str(), frames.as_slice());
                }
                for rule in &sheet.position_try_rules {
                    position_tries.insert(rule.name.as_str(), rule);
                }
            }
            for rule in sheet.rules.iter() {
                if let Some(name) = rule.layer.as_deref() {
                    let order = layers.len();
                    layers.entry(name).or_insert(order);
                }
                rules.push(rule);
                if scoped {
                    scopes.push(sheet.shadow_root);
                }
                let active = enabled && rule.media.as_deref().is_none_or(&mut matches_media);
                counts.push(if active { rule.selectors.len() } else { 0 });
            }
        }
        // A layer's own declarations follow all its sublayers.
        let mut names: Vec<_> = layers.keys().copied().collect();
        names.sort_by_cached_key(|name| {
            let mut key: Vec<_> = name
                .match_indices('.')
                .map(|(end, _)| layers.get(&name[..end]).copied().unwrap_or(layers[name]))
                .collect();
            key.extend([layers[name], usize::MAX]);
            key
        });
        for (order, name) in names.into_iter().enumerate() {
            layers.insert(name, order);
        }
        let mut cache = LAST_SELECTORS.take();
        // Exact text, grouping, origin and active rule positions must all
        // match. A media change or moving a selector can change precedence.
        let matches = |cache: &SelectorCache| {
            cache.buckets.is_some()
                && cache.ua_len == ua.rules.len()
                && cache.counts == counts
                && rules
                    .iter()
                    .zip(&counts)
                    .flat_map(|(rule, &n)| rule.selectors[..n].iter().map(String::as_str))
                    .eq(cache.entries.iter().map(|(text, _)| text.as_ref()))
        };
        // A navigation repeatedly alternates between distinct sheet lists.
        // Keep two previous indexes, sharing unchanged selector strings and
        // compiled syntax. Never cache declarations or DOM match results.
        if !matches(&cache) {
            PREVIOUS_SELECTORS.with_borrow_mut(|recent| {
                let next = if let Some(i) = recent.iter().position(|entry| matches(entry)) {
                    recent.remove(i)
                } else {
                    Arc::new(SelectorCache {
                        entries: cache.entries.clone(),
                        ..Default::default()
                    })
                };
                if cache.buckets.is_some() {
                    if recent.len() == 2 {
                        recent.remove(0);
                    }
                    recent.push(std::mem::take(&mut cache));
                }
                cache = next;
            });
        }
        let buckets = if let Some(previous) = &cache.buckets {
            Arc::clone(previous)
        } else {
            // A miss always creates a private cache before compiling.
            let cache = Arc::get_mut(&mut cache).expect("new selector cache");
            cache.next = 0;
            cache.bytes = 0;
            let mut built = SelectorBuckets::default();
            for (order, (rule, &n)) in rules.iter().zip(&counts).enumerate() {
                if n > 0 {
                    built.add_rule(rule, u8::from(order >= ua.rules.len()), order, cache);
                }
            }
            cache.entries.truncate(cache.next);
            let built = Arc::new(built);
            cache.buckets = (counts.len() <= 65536 && counts.iter().sum::<usize>() == cache.next)
                .then(|| Arc::clone(&built));
            cache.counts = if cache.buckets.is_some() {
                counts
            } else {
                Vec::new()
            };
            cache.ua_len = ua.rules.len();
            built
        };
        LAST_SELECTORS.set(cache);
        // Keep live roots out of the reusable selector cache. Large feeds
        // often repeat the same selector in hundreds of independent trees.
        let mut slot_rules = HashMap::<_, Vec<usize>>::new();
        for (i, (entry, _)) in buckets.slotted.iter().enumerate() {
            if let Some(Some(root)) = scopes.get(entry.order) {
                slot_rules.entry(dom::NodeId(*root)).or_default().push(i);
            }
        }
        // Buckets are sorted by global rule order. A sheet adopted by
        // hundreds of components can contribute hundreds of copies of
        // the same selector. Index contiguous runs in the *live* sheets,
        // since the cached selector syntax knows nothing about the DOM.
        let mut scope_runs = HashMap::<_, Vec<std::ops::Range<usize>>>::new();
        if scoped {
            let mut start = ua.rules.len();
            for run in scopes[start..].chunk_by(|a, b| a == b) {
                scope_runs
                    .entry(run[0])
                    .or_default()
                    .push(start..start + run.len());
                start += run.len();
            }
        }
        SelectorIndex {
            query_sizes: HashMap::new(),
            layers,
            functions,
            scopes,
            scope_runs,
            slot_rules,
            assignments: Default::default(),
            has_cache: HasCache::default(),
            position_tries,
            keyframes,
            rules,
            buckets,
        }
    }
}

impl SelectorBuckets {
    fn add_rule(&mut self, rule: &css::Rule, origin: u8, order: usize, cache: &mut SelectorCache) {
        let selectors: Vec<_> = rule
            .selectors
            .iter()
            .filter_map(|s| cache.compile(s))
            .collect();
        // A non-forgiving selector list is invalid as a whole. Compile every
        // entry first so cached selector positions remain stable.
        if selectors.len() != rule.selectors.len()
            || selectors
                .iter()
                .any(|c| !crate::selector::valid_pseudos(&c.selector))
        {
            return;
        }
        for compiled in selectors {
            // The selector subject names the host, but declarations apply
            // to the element exposing this name in its shadow tree.
            if let Some(PseudoElement::Other(key)) = &compiled.pseudo_element {
                if let Some(argument) = key
                    .strip_prefix("slotted(")
                    .and_then(|s| s.strip_suffix(')'))
                    .and_then(parse_complex)
                {
                    self.slotted.push((
                        Entry {
                            origin,
                            order,
                            required: compiled.required,
                            compiled,
                        },
                        argument,
                    ));
                    continue;
                }
                if let Some(name) = key.strip_prefix("part(").and_then(|s| s.strip_suffix(')')) {
                    self.by_part
                        .entry(name.to_owned())
                        .or_default()
                        .push(Entry {
                            origin,
                            order,
                            required: compiled.required,
                            compiled,
                        });
                    continue;
                }
            }
            // Bucket under the rightmost (subject) compound's most-selective simple part.
            match compiled.bucket_key().clone() {
                BucketKey::Id(id) => self.by_id.entry(id).or_default(),
                BucketKey::Class(class) => self.by_class.entry(class).or_default(),
                BucketKey::Type(t) => self.by_type.entry(t).or_default(),
                BucketKey::Attribute(name) => self.by_attr.entry(name).or_default(),
                BucketKey::Universal => &mut self.universal,
            }
            .push(Entry {
                origin,
                order,
                required: compiled.required,
                compiled,
            });
        }
    }
}

// Live viewport metrics used to evaluate media queries (`min-width`/`max-width`/resolution),
// `@container` conditions, and viewport units (`vw`/`vh`/`%`) during the cascade. The engine sets
// these via `set_viewport_metrics` before each cascade, so they reflect the real window size and
// backing scale — and because the cascade re-runs on resize, media/container queries and viewport
// units respond to window resizing. Each tab's engine and JS worker install their own context
// on the thread doing the cascade. Stored as f32 bits (0 = unset → fall back below).
thread_local! {
    pub(crate) static VIEWPORT_W_BITS: std::cell::Cell<u32> =
        const { std::cell::Cell::new(0) };
}
thread_local! {
    pub(crate) static VIEWPORT_H_BITS: std::cell::Cell<u32> =
        const { std::cell::Cell::new(0) };
}
thread_local! {
    pub(crate) static VIEWPORT_DPR_BITS: std::cell::Cell<u32> =
        const { std::cell::Cell::new(0) };
}

// Live OS appearance used to evaluate `@media (prefers-color-scheme: dark|light)` during the
// cascade. `true` = Dark. The engine sets this via [`set_color_scheme_dark`] on launch and on
// every Light/Dark toggle; the cascade re-runs (layout cache invalidated) so dark-mode stylesheet
// rules take effect. Mirrors the same flag in the `js` crate (which drives the JS `matchMedia`).
thread_local! {
    pub(crate) static COLOR_SCHEME_DARK: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

// The root element's used `font-size` in CSS px — the basis for `rem` units. Set per cascade by a
// pre-pass that resolves `<html>`'s font-size (so `html { font-size: 62.5% }` makes `1rem` = 10px).
// Stored as f32 bits; 0 = unset → callers fall back to the 16px initial.
thread_local! {
    pub(crate) static ROOT_EM_BITS: std::cell::Cell<u32> =
        const { std::cell::Cell::new(0) };
}

/// The root font-size (px) for resolving `rem`, or the 16px initial when unset.
pub(crate) fn root_em() -> f32 {
    let bits = ROOT_EM_BITS.get();
    if bits == 0 {
        16.0
    } else {
        f32::from_bits(bits)
    }
}

fn set_root_em(px: f32) {
    ROOT_EM_BITS.set(px.max(0.0).to_bits());
}

/// Set the logical viewport size (CSS px) and device pixel ratio used by the cascade for media
/// queries and viewport units on the calling thread. Call before [`cascade`] whenever the viewport changes.
pub fn set_viewport_metrics(width: f32, height: f32, device_pixel_ratio: f32) {
    VIEWPORT_W_BITS.set(width.max(1.0).to_bits());
    VIEWPORT_H_BITS.set(height.max(1.0).to_bits());
    VIEWPORT_DPR_BITS.set(device_pixel_ratio.max(0.1).to_bits());
}

/// Set whether the effective OS appearance is Dark, used to evaluate
/// `@media (prefers-color-scheme: dark|light)` in the cascade. Call before [`cascade`] (the engine
/// does this on launch and on every appearance toggle).
pub fn set_color_scheme_dark(is_dark: bool) {
    COLOR_SCHEME_DARK.set(is_dark);
}

// Whether forced colors mode is active (drives `@media (forced-colors)` and the cascade's
// system-color override). Set by the engine (e.g. from an OS high-contrast setting / test config).
thread_local! {
    pub(crate) static FORCED_COLORS: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
    pub(crate) static REDUCED_MOTION: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
    pub(crate) static PREFERS_CONTRAST: std::cell::Cell<ContrastPreference> =
        const { std::cell::Cell::new(ContrastPreference::NoPreference) };
}

/// User contrast preference for `@media (prefers-contrast)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContrastPreference {
    #[default]
    NoPreference,
    More,
    Less,
    Custom,
}

pub fn set_forced_colors(active: bool) {
    FORCED_COLORS.set(active);
}

/// Whether the `LUCID_FORCED_COLORS` process override is active.
pub fn forced_colors_env_active() -> bool {
    // Honour the LUCID_FORCED_COLORS env var (read once) so a test run can enable forced colors for
    // the whole process without per-call engine plumbing.
    static ENV: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENV.get_or_init(|| std::env::var("LUCID_FORCED_COLORS").is_ok())
}

/// Explicit thread-local forced-colors flag (excluding the process environment override).
pub fn forced_colors_explicit() -> bool {
    FORCED_COLORS.get()
}

pub fn forced_colors_active() -> bool {
    FORCED_COLORS.get() || forced_colors_env_active()
}

pub fn set_prefers_reduced_motion(reduced: bool) {
    REDUCED_MOTION.set(reduced);
}
pub fn prefers_reduced_motion() -> bool {
    REDUCED_MOTION.get()
}

pub fn set_prefers_contrast(contrast: ContrastPreference) {
    PREFERS_CONTRAST.set(contrast);
}

/// Explicit thread-local contrast preference (excluding forced-colors fallback).
pub fn prefers_contrast_explicit() -> ContrastPreference {
    PREFERS_CONTRAST.get()
}

/// Resolves the effective `prefers-contrast` value given an explicit preference and whether
/// forced colors are active.
pub fn effective_prefers_contrast(
    explicit: ContrastPreference,
    forced_colors: bool,
) -> ContrastPreference {
    if explicit != ContrastPreference::NoPreference {
        explicit
    } else if forced_colors {
        ContrastPreference::Custom
    } else {
        ContrastPreference::NoPreference
    }
}

pub fn prefers_contrast() -> ContrastPreference {
    effective_prefers_contrast(PREFERS_CONTRAST.get(), forced_colors_active())
}

/// Current thread-local dark color-scheme preference.
pub fn color_scheme_dark_current() -> bool {
    COLOR_SCHEME_DARK.get()
}

/// Whether the effective OS appearance is currently Dark (drives `prefers-color-scheme`).
pub(crate) fn color_scheme_dark() -> bool {
    COLOR_SCHEME_DARK.get()
}

// The root's *used* color scheme (true = dark), resolved by [`cascade`] from the page's
// `color-scheme` (off `<html>`/`<body>`/`<meta>`) combined with the OS appearance. Seeds the dark
// UA defaults: the initial/inherited text color ([`ua_default_text_color`]) and the canvas
// background ([`ua_default_canvas_color`], read by the engine's `page_background`). Defaults to
// light (false). Re-resolved every cascade, so an OS Light/Dark toggle (which re-runs the cascade)
// flips both the `@media` gating the page's `color-scheme` AND this used scheme.
thread_local! {
    pub(crate) static ROOT_USED_SCHEME_DARK: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

thread_local! {
    /// Registered custom properties (`@property`) in effect for the current cascade. Set at the
    /// start of [`cascade_document`] from the author sheets; read by `compute_element_style` to seed
    /// each element's registered-property initial values into its `custom_props` environment. Only
    /// populated on the calling thread. Keyed by property name (`--x`).
    pub(crate) static REGISTERED_PROPERTIES: std::cell::RefCell<Vec<css::PropertyRule>> =
        const { std::cell::RefCell::new(Vec::new()) };

    /// `@namespace` prefix bindings in effect for the current cascade: `(prefix -> uri)` plus an
    /// optional default namespace (empty prefix). Set at the start of [`cascade_document`]; read by
    /// `compound_matches` to resolve a selector's namespace component against the element's
    /// namespace. Empty when no `@namespace` rule is present (the common case), in which case
    /// namespace constraints are ignored and matching behaves exactly as before.
    pub(crate) static NAMESPACE_BINDINGS: std::cell::RefCell<NamespaceEnv> =
        const { std::cell::RefCell::new(NamespaceEnv { default_ns: None, prefixes: Vec::new() }) };

    /// The document's base URL, used to resolve relative `url(...)` references in **inline** styles
    /// (a `style="…"` attribute has no stylesheet, so its base is the document base — `<base href>`).
    /// Set via [`set_document_base_url`] before a cascade; stylesheet rules carry their own base.
    pub(crate) static DOCUMENT_BASE_URL: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Set the document base URL used to resolve relative `url(...)` in inline styles. Call before
/// [`cascade`] (mirrors [`set_viewport_metrics`]). `None` clears it (relative urls stay relative).
pub fn set_document_base_url(base: Option<&str>) {
    DOCUMENT_BASE_URL.with(|b| *b.borrow_mut() = base.map(str::to_string));
}

/// The resolved `@namespace` environment for one cascade.
#[derive(Default, Clone)]
pub(crate) struct NamespaceEnv {
    /// The default namespace URI (`@namespace url(...)` with no prefix), if any.
    pub(crate) default_ns: Option<String>,
    /// `(prefix, uri)` bindings from `@namespace prefix url(...)`.
    pub(crate) prefixes: Vec<(String, String)>,
}

impl NamespaceEnv {
    pub(crate) fn lookup(&self, prefix: &str) -> Option<&str> {
        self.prefixes
            .iter()
            .find(|(p, _)| p == prefix)
            .map(|(_, u)| u.as_str())
    }
}

/// Whether the root opted into a dark color scheme for this cascade (UA dark canvas + light text).
pub fn root_used_scheme_dark() -> bool {
    ROOT_USED_SCHEME_DARK.get()
}

pub(crate) fn set_root_used_scheme_dark(dark: bool) {
    ROOT_USED_SCHEME_DARK.set(dark);
}

/// UA initial/default text color: black on a light page, light grey (`#e8e8e8`) when the root used
/// a dark color scheme. Read by `ComputedStyle::default()` (the cascade root's inherited color and
/// the `color: initial`/`unset` reset target), so dark pages get light text without per-element CSS.
pub(crate) fn ua_default_text_color() -> (u8, u8, u8) {
    if root_used_scheme_dark() {
        (0xe8, 0xe8, 0xe8)
    } else {
        (0, 0, 0)
    }
}

/// UA default canvas/page background: white on a light page, dark (`#1e1e1e`) when the root used a
/// dark color scheme. Read by the engine's `page_background` when no html/body `background-color`
/// is set.
pub fn ua_default_canvas_color() -> (u8, u8, u8) {
    if root_used_scheme_dark() {
        (0x1e, 0x1e, 0x1e)
    } else {
        (0xff, 0xff, 0xff)
    }
}

// Live pointer/keyboard interaction state used to evaluate `:hover`/`:focus`/`:active`/
// `:focus-within`/`:focus-visible` during the cascade. The engine sets these via
// `set_interaction_state` before each cascade. We store the hovered/focused node ids (the
// `usize` inside a `dom::NodeId`); `usize::MAX` means "none".
thread_local! {
    pub(crate) static HOVERED_NODE: std::cell::Cell<usize> =
        const { std::cell::Cell::new(usize::MAX) };
}
thread_local! {
    pub(crate) static POINTER_FOCUS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(crate) static FOCUSED_NODE: std::cell::Cell<usize> =
        const { std::cell::Cell::new(usize::MAX) };
}

/// Set the currently hovered and focused node ids (as the raw `usize` of their [`dom::NodeId`]),
/// or `None` for neither. Call before [`cascade`] whenever interaction state changes so
/// `:hover`/`:focus`/… re-evaluate. Mirrors [`set_viewport_metrics`].
pub fn set_interaction_state(hovered: Option<usize>, focused: Option<usize>) {
    set_interaction_modality(hovered, focused, false);
}

pub fn set_interaction_modality(hovered: Option<usize>, focused: Option<usize>, pointer: bool) {
    POINTER_FOCUS.set(pointer);
    HOVERED_NODE.set(hovered.unwrap_or(usize::MAX));
    FOCUSED_NODE.set(focused.unwrap_or(usize::MAX));
}

pub(crate) fn interaction_hovered() -> Option<usize> {
    let v = HOVERED_NODE.get();
    if v == usize::MAX {
        None
    } else {
        Some(v)
    }
}
pub(crate) fn interaction_focused() -> Option<usize> {
    let v = FOCUSED_NODE.get();
    if v == usize::MAX {
        None
    } else {
        Some(v)
    }
}

pub(crate) fn viewport_width() -> f32 {
    let b = VIEWPORT_W_BITS.get();
    if b == 0 {
        1280.0
    } else {
        f32::from_bits(b)
    }
}
pub(crate) fn viewport_height() -> f32 {
    let b = VIEWPORT_H_BITS.get();
    if b == 0 {
        800.0
    } else {
        f32::from_bits(b)
    }
}
pub(crate) fn viewport_dpr() -> f32 {
    let b = VIEWPORT_DPR_BITS.get();
    if b == 0 {
        2.0
    } else {
        f32::from_bits(b)
    }
}

/// Viewport width (px) used for `min-width`/`max-width` media queries — the real window width.
pub(crate) fn assumed_viewport_width() -> f32 {
    viewport_width()
}
/// Viewport height (px) used to resolve `vh` units — the real window height.
pub(crate) fn assumed_viewport_height() -> f32 {
    viewport_height()
}
/// Width (px) used to evaluate `@container` conditions. Correct container sizing needs layout
/// (which runs after the cascade), so we approximate with the viewport width.
pub(crate) fn assumed_container_width() -> f32 {
    viewport_width()
}

/// Recursively compute styles. `parent` is the parent's computed style (the inheritance
/// source); `parent_vars` is the set of custom properties inherited from ancestors;
/// `parent_hidden` is true if any ancestor was `display: none`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn cascade_node(
    doc: &dom::Document,
    id: dom::NodeId,
    mut ancestors: PathFilter,
    parent: &ComputedStyle,
    parent_vars: &Arc<HashMap<String, String>>,
    parent_hidden: bool,
    index: &SelectorIndex,
    out: &mut HashMap<dom::NodeId, ComputedStyle>,
) {
    let node = doc.get(id);
    // Borrow the inherited style through non-elements and move each resolved
    // style into the map only after its children have finished borrowing it.
    let resolved = match &node.data {
        // Direct children of a shadow root inherit from the host, just as
        // they participate in its formatting context during layout.
        dom::NodeData::Element(el) if !node.is_shadow_root => Some(compute_element_style(
            doc,
            id,
            el,
            parent,
            parent_vars,
            parent_hidden,
            index,
            &mut ancestors,
        )),
        _ => None,
    };
    let (computed, vars) = resolved
        .as_ref()
        .map_or((parent, parent_vars), |(s, v)| (s, v));
    let hidden = parent_hidden || computed.display_none;
    if let Some(root) = shadow_child(doc, id) {
        // Resolve the receiving slots first, including any slots forwarded
        // through another host. Borrow each computed style outside the map
        // while inserting its assigned children's styles.
        cascade_node(doc, root, ancestors, computed, vars, hidden, index, out);
        cascade_assigned(doc, root, ancestors, hidden, index, out);
        for &child in &node.children {
            if child.0 < doc.len() && child != root && !out.contains_key(&child) {
                cascade_node(doc, child, ancestors, computed, vars, hidden, index, out);
            }
        }
    } else {
        for &child in &node.children {
            if child.0 < doc.len() {
                cascade_node(doc, child, ancestors, computed, vars, hidden, index, out);
            }
        }
    }
    if let Some((style, _)) = resolved {
        out.insert(id, style);
    }
}

// Keep the temporarily owned slot style out of ordinary recursion frames.
fn cascade_assigned(
    doc: &dom::Document,
    root: dom::NodeId,
    ancestors: PathFilter,
    hidden: bool,
    index: &SelectorIndex,
    out: &mut HashMap<dom::NodeId, ComputedStyle>,
) {
    let mut slots = HashMap::new();
    doc.assign_slots(root, &mut slots);
    for (slot, children) in slots {
        if let Some(style) = out.remove(&slot) {
            for child in children {
                cascade_node(
                    doc,
                    child,
                    ancestors,
                    &style,
                    &style.custom_props,
                    hidden || style.display_none,
                    index,
                    out,
                );
            }
            out.insert(slot, style);
        }
    }
}

/// Resolve one element's computed style: gather matching declarations from all origins in
/// precedence order, apply them, then layer inheritance.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_element_style<'a>(
    doc: &dom::Document,
    node_id: dom::NodeId,
    el: &dom::ElementData,
    parent: &ComputedStyle,
    parent_vars: &Arc<HashMap<String, String>>,
    parent_hidden: bool,
    index: &'a SelectorIndex<'a>,
    ancestors: &mut PathFilter,
) -> (ComputedStyle, Arc<HashMap<String, String>>) {
    // Legacy alignment passes through intervening blocks. A table consumes
    // alignment for its own margins and resets its contents to start alignment.
    // Author declarations can still override both defaults below.
    let centered_table = el.tag == "table" && parent.text_align == TextAlign::LegacyCenter;
    let aligned_table =
        centered_table || (el.tag == "table" && parent.text_align == TextAlign::LegacyRight);
    // Keep the parent's authored dimensions intact for inheritance.
    let query_box = doc
        .get(node_id)
        .parent
        .and_then(|id| index.query_sizes.get(&id))
        .map_or((parent.width, parent.height), |&(w, h)| (Some(w), Some(h)));
    // Start from inherited values; non-inherited properties get reset below.
    let mut style = ComputedStyle {
        clip_rect: None,
        extra_properties: parent.extra_properties.clone(),
        position_tries: None,
        anchored_fallback: None,
        custom_props: empty_vars(),
        direction: parent.direction, // inherited
        text_orientation: parent.text_orientation,
        text_combine_upright: parent.text_combine_upright,
        writing_mode: parent.writing_mode, // inherited
        color: parent.color,
        color_alpha: parent.color_alpha,
        forced_color_adjust_off: parent.forced_color_adjust_off, // inherited
        font_variant_emoji_emoji: parent.font_variant_emoji_emoji, // inherited
        accent_color: parent.accent_color,                       // inherited
        extra_colors: parent.extra_colors.clone(), // fill/stroke etc. inherit; others reset on set
        svg_fill_current: parent.svg_fill_current, // inherited
        svg_stroke_current: parent.svg_stroke_current, // inherited
        pre_forced: None,                          // not inherited; set by the forced-colors pass
        color_explicit: false, // not inherited; set when color is set explicitly
        color_is_system: parent.color_is_system, // tracks `color`, which inherits
        bg_is_system: false,   // not inherited
        border_is_system: false, // not inherited
        background_color: None, // not inherited
        background_alpha: 255, // not inherited
        bg_is_currentcolor: false, // not inherited
        visited_link: false,   // not inherited; set by the forced-colors pass
        font_size: parent.font_size,
        font_size_medium: parent.font_size_medium,
        font_size_keyword: parent.font_size_keyword,
        font_family: parent.font_family.clone(),
        font_weight: parent.font_weight,
        italic: parent.italic,
        text_align: if aligned_table {
            TextAlign::Start
        } else {
            parent.text_align
        },
        display_none: false, // not inherited
        display_block: false,
        static_position_block: false,
        display: Display::Inline,
        display_detail: None,
        box_parent_writing_mode: if parent.display == Display::Contents {
            parent.box_parent_writing_mode
        } else {
            parent.writing_mode
        },
        box_parent_display: if parent.display == Display::Contents {
            parent.box_parent_display
        } else {
            parent.display
        },
        box_sizing: BoxSizing::ContentBox,
        position: Position::Static,
        float: Float::None,
        clear: Clear::None,
        top: None,
        right: None,
        bottom: None,
        left: None,
        top_spec: InsetValue::Auto,
        right_spec: InsetValue::Auto,
        bottom_spec: InsetValue::Auto,
        left_spec: InsetValue::Auto,
        z_index: None,
        // Box properties are not inherited: each element starts from initial values.
        width: None,
        width_pct: None,
        width_pct_offset: 0.,
        width_math: None,
        width_ch: None,
        height_ch: None,
        min_height_ch: None,
        max_height_ch: None,
        max_width_ch: None,
        margin_ch: [0.; 4],
        padding_ch: [0.; 4],
        border_ch: [0.; 4],
        margin_pct: [None; 4],
        margin_math: None,
        aspect_ratio_set: false,
        aspect_ratio: None,
        aspect_ratio_auto: false,
        height_pct: None,
        height_pct_offset: 0.,
        height: None,
        width_authored: false,
        width_min_content: false,
        width_fit_content: false,
        width_max_content: false,
        height_max_content: false,
        height_authored: false,
        contain_intrinsic_width: None,
        contain_intrinsic_height: None,
        contain_width: false,
        query_containers: if parent.extra_properties.contains_key("container-name")
            || parent
                .extra_properties
                .get("container-type")
                .is_some_and(|v| v != "normal")
        {
            Some(Arc::new(QueryContainer {
                anchored: parent
                    .extra_properties
                    .get("container-type")
                    .is_some_and(|s| s == "anchored"),
                fallback: parent.anchored_fallback.clone(),
                names: parent
                    .extra_properties
                    .get("container-name")
                    .cloned()
                    .unwrap_or_default(),
                size: query_box,
                font_size: parent.font_size,
                variables: parent.custom_props.clone(),
                outer: parent.query_containers.clone(),
            }))
        } else {
            parent.query_containers.clone()
        },
        query_size: match parent
            .extra_properties
            .get("container-type")
            .map(String::as_str)
        {
            Some("size") => query_box,
            Some("inline-size") if parent.writing_mode == WritingMode::HorizontalTb => {
                (query_box.0, parent.query_size.1)
            }
            Some("inline-size") => (parent.query_size.0, query_box.1),
            _ => parent.query_size,
        },
        contain_height: false,
        min_width: None,
        max_width: None,
        min_height: None,
        max_height: None,
        margin: Edges::default(),
        quirky_margin_top: false,
        quirky_margin_bottom: false,
        margin_auto: [false, centered_table, false, aligned_table],
        padding: Edges::default(),
        padding_pct: Edges::default(),
        border: Edges::default(),
        specified_border_widths: Edges::all(3.),
        border_styles: [BorderStyle::None; 4],
        border_current: 15,
        border_colors: None,
        border_color: parent.color, // initial border-color is currentColor
        scrollbar_dimensions: [None; 2],
        overflow_scrollport: false, // not inherited; initial overflow is `visible`
        // border-collapse / border-spacing inherit (set on the table, read by cells).
        border_collapse: parent.border_collapse,
        border_spacing: parent.border_spacing,
        border_spacing_y: parent.border_spacing_y,
        flex_direction: FlexDirection::Row,
        flex_wrap: FlexWrap::NoWrap,
        justify_content: JustifyContent::FlexStart,
        justify_content_css: "normal".to_string(),
        align_items: AlignItems::Stretch,
        align_items_css: "normal".to_string(),
        // `justify-items: legacy <position>` is the one form that passes to descendants; all other
        // parent values leave an undeclared child at the initial `normal`.
        justify_items: if parent.justify_items.starts_with("legacy ") {
            parent.justify_items.clone()
        } else {
            "normal".to_string()
        },
        align_content: None,
        align_content_css: "normal".to_string(),
        flex_grow: 0.0,
        flex_shrink: 1.0,
        flex_basis: None,
        flex_basis_pct: None,
        flex_basis_css: "auto".to_string(),
        align_self: AlignSelf::Auto,
        align_self_css: "auto".to_string(),
        justify_self: "auto".to_string(),
        order: 0,
        row_gap_normal: true,
        column_gap_normal: true,
        row_gap: 0.0,
        column_gap: 0.0,
        gap_fractions: [None; 2],
        column_width: None,
        column_count: None,                              // not inherited
        break_before_column: false,                      // not inherited
        break_after_column: false,                       // not inherited
        column_span_all: false,                          // not inherited
        caption_side_bottom: parent.caption_side_bottom, // inherited
        grid_lanes: false,
        fit_tolerance: Some(InsetValue::Auto),
        grid_patterns: Default::default(),
        grid_template_columns: Vec::new(),
        grid_template_rows: Vec::new(),
        grid_auto_columns: Vec::new(),
        grid_auto_rows: Vec::new(),
        grid_areas: None,
        grid_column: None,
        grid_row: None,
        // Typography extras inherit.
        line_height: parent.line_height,
        line_height_ratio: parent.line_height_ratio,
        line_height_ch: parent.line_height_ch,
        line_clamp: None, // not inherited
        text_transform: parent.text_transform,
        letter_spacing: parent.letter_spacing,
        word_spacing: parent.word_spacing,
        text_indent: parent.text_indent,
        white_space: parent.white_space,
        word_break: parent.word_break,
        visibility: parent.visibility,
        list_style_type: parent.list_style_type,
        underline: false,
        propagated_underline: None,
        underline_style: UnderlineStyle {
            offset: parent.underline_style.offset,
            ..Default::default()
        },
        line_through: parent.line_through,
        overline: parent.overline,
        // `vertical-align` is not inherited; each box starts at the baseline.
        vertical_align: VerticalAlign::Baseline,
        // Paint extras: opacity & border-radius are not inherited.
        opacity: 1.0,
        border_radius: 0.0,
        border_radius_pct: None,
        corner_radii: None,
        background_gradient: None,
        background_image_url: None,
        background_size: BgSize::Auto,
        background_repeat: BgRepeat::Repeat,
        background_position: (BgLen::Pct(0.0), BgLen::Pct(0.0)),
        box_shadows: Vec::new(),
        outline: None,
        outline_width: 3.,
        outline_color: None,
        outline_style: "none",
        outline_offset: 0.,
        text_shadows: parent.text_shadows.clone(),
        transform: None,
        transform_percent: [0.; 4],
        translate: None,
        transform_origin: TransformOrigin::default(),
        // `mask-image` is not inherited; each box starts unmasked.
        mask_image: None,
        mask_gradient: None,
        // `content` only applies to generated pseudo-elements; ordinary elements never carry one.
        content: None,
        generated_images: Box::default(),
        placeholder_color: None,
        first_line_height: None,
        first_line_font: None,
        first_line_color: None,
        first_line_background: None,
        first_line_align: VerticalAlign::Baseline,
        first_letter: None,
        modal_backdrop: None,
        fullscreen: false,
        absolute_backdrop: false,
        before: None,
        scroll_buttons: None,
        marker_group: None,
        scroll_marker: None,
        current_marker: None,
        column_snap_align: None,
        column_markers: None,
        after: None,
        // `color-scheme` inherits (initial `Normal`).
        color_scheme: parent.color_scheme,
    };
    // These CSSOM-only entries are non-inherited; `extra_properties` otherwise begins as the
    // inherited text-property set.
    style.extra_properties.retain(|name, _| {
        !crate::grid_lines::AREA_LINES.contains(&name.as_str())
            && !name.starts_with("animation-")
            && !matches!(
                name.as_str(),
                "filter"
                    | "continue"
                    | "max-lines"
                    | "break-inside"
                    | "min-width"
                    | "table-layout"
                    | "counter-reset"
                    | "counter-increment"
                    | "grid-template-columns"
                    | "grid-template-rows"
                    | "height"
                    | "grid-auto-flow"
                    | "grid-auto-rows"
                    | "grid-auto-columns"
                    | "grid-template-areas"
                    | "grid-lanes-direction"
                    | "grid-lanes-pack"
                    | "background-origin"
                    | "scroll-snap-align"
                    | "scrollbar-width"
                    | "backdrop-filter"
                    | "background-clip"
                    | "background-image"
                    | "background-size"
                    | "background-position"
                    | "background-repeat"
                    | "background-attachment"
                    | "background-blend-mode"
                    | "object-fit"
                    | "shape-outside"
                    | "shape-margin"
                    | "outline-offset"
                    | "mask-size"
                    | "clip-path"
                    | "isolation"
                    | "backface-visibility"
                    | "will-change"
                    | "mix-blend-mode"
                    | "perspective"
                    | "transform-origin"
                    | "scroll-snap-type"
                    | "transition-duration"
                    | "transition-behavior"
                    | "border-top-left-radius"
                    | "border-top-right-radius"
                    | "border-bottom-left-radius"
                    | "border-bottom-right-radius"
                    | "object-position"
                    | "scroll-axis-lock"
                    | "scroll-marker-group"
                    | "scroll-target-group"
                    | "overflow-clip-margin"
                    | "scrollbar-gutter"
                    | "text-overflow"
                    | "text-decoration-line"
                    | "unicode-bidi"
                    | "overflow-x"
                    | "overflow-y"
                    | "position-area"
                    | "scroll-padding-top"
                    | "scroll-margin-top"
                    | "scroll-padding-right"
                    | "scroll-margin-right"
                    | "scroll-padding-bottom"
                    | "scroll-margin-bottom"
                    | "scroll-padding-left"
                    | "scroll-margin-left"
                    | "contain"
                    | "container-type"
                    | "container-name"
                    | "content-visibility"
                    | "content"
                    | "background-color"
                    | "contain-intrinsic-size"
                    | "contain-intrinsic-width"
                    | "rotate"
                    | "offset-path"
                    | "offset-distance"
                    | "offset-rotate"
                    | "transition-delay"
                    | "scale"
                    | "contain-intrinsic-height"
                    | "contain-intrinsic-inline-size"
                    | "contain-intrinsic-block-size"
                    | "anchor-name"
                    | "position-anchor"
                    | "position-try-fallbacks"
                    | "left"
                    | "right"
                    | "top"
                    | "bottom"
            )
    });
    // The SVG painter carries presentation paint (including gradients and
    // none) down the subtree. A local attribute replaces inherited CSS paint
    // before author rules and inline declarations are applied to this element.
    if el.namespace.as_deref() == Some("http://www.w3.org/2000/svg") {
        for property in ["fill", "stroke"] {
            let Some(value) = el.attrs.get(property) else {
                continue;
            };
            let value = value.trim();
            if value.is_empty()
                || value.eq_ignore_ascii_case("inherit")
                || value.eq_ignore_ascii_case("unset")
            {
                continue;
            }
            if let Some(colors) = style.extra_colors.as_mut() {
                colors.remove(property);
            }
            if property == "fill" {
                style.extra_properties.remove("fill");
                style.svg_fill_current = false;
            } else {
                style.svg_stroke_current = false;
            }
        }
    }
    // Collect (specificity, source_order, declarations) from every matching rule across all
    // origins. We process origins lowest-precedence-first and rely on a stable sort that puts
    // later, higher-specificity entries last so they win when applied in order.
    #[derive(Clone, Copy)]
    struct MatchEntry<'a> {
        origin: u8, // 0 = UA, 1 = hints, 2 = :host, 3 = ::slotted, 4 = author, 5 = inline, 6+ = ::part
        specificity: u32,
        order: usize,
        decls: &'a [(String, String)],
        /// The owning sheet's base URL, for resolving relative `url(...)` values.
        base: Option<&'a str>,
    }
    let mut matches: Vec<MatchEntry> = Vec::new();

    // Gather only the rules that could match this element via the index, instead of scanning
    // every rule in every sheet. We dedup per rule (keyed by its unique global `order`),
    // keeping the MAX specificity across that rule's matching selectors — exactly what the
    // brute-force `rule_specificity` (max over comma selectors) produced.
    //
    // `best_by_order` maps a rule's `order` to its (origin, max-specificity, decls). A rule's
    // origin and decls are constant for a given order, so the only thing we fold is the max
    // specificity.
    let mut best_by_order: HashMap<usize, (u8, u32, &[(String, String)], Option<&'a str>)> =
        HashMap::new();
    // Pseudo-element declarations cascade independently of their originating element.
    let mut before_matches: Vec<(u8, u32, usize, &'a [(String, String)], Option<&'a str>)> =
        Vec::new();
    let mut after_matches: Vec<(u8, u32, usize, &'a [(String, String)], Option<&'a str>)> =
        Vec::new();
    let mut button_matches = Vec::new();
    let mut group_matches = Vec::new();
    let mut marker_matches = Vec::new();
    let mut current_matches = Vec::new();
    let mut column_matches = Vec::new();
    let mut column_markers = Vec::new();
    let mut current_columns = Vec::new();
    let mut backdrop_matches = Vec::new();
    let mut scrollbar_matches = Vec::new();
    let mut placeholder_matches = Vec::new();
    let mut first_line_matches = Vec::new();
    let mut first_letter_matches = Vec::new();
    ancestors.include(el);
    let mut consider = |entry: &Entry| {
        // The compound must match the originating element for every pseudo-element.
        if !ancestors.allows(&entry.required) || !index.matches(doc, node_id, entry) {
            return;
        }
        if let Some(query) = &index.rules[entry.order].container {
            if !container_matches(query, &style, parent) {
                return;
            }
        }
        let rule = (
            entry.origin,
            entry.compiled.specificity,
            entry.order,
            index.rules[entry.order].declarations.as_slice(),
            index.rules[entry.order].base_url.as_deref(),
        );
        match &entry.compiled.pseudo_element {
            Some(PseudoElement::Other(key)) if key.starts_with("scroll-button(") => {
                button_matches.push((key.clone(), rule));
            }
            Some(PseudoElement::Other(key))
                if key.starts_with("scroll-marker-group:")
                    && crate::overflow::control_state(doc, node_id, &style, key) =>
            {
                group_matches.push(rule)
            }
            Some(PseudoElement::Other(key))
                if key.starts_with("scroll-marker:")
                    && crate::overflow::control_state(doc, node_id, &style, key) =>
            {
                marker_matches.push(rule)
            }
            Some(PseudoElement::Other(key)) if key == "scroll-marker-group" => {
                group_matches.push(rule)
            }
            Some(PseudoElement::Other(key)) if key == "column" => column_matches.push(rule),
            Some(PseudoElement::Other(key)) if key == "column::scroll-marker" => {
                column_markers.push(rule)
            }
            Some(PseudoElement::Other(key)) if key == "column::scroll-marker:target-current" => {
                current_columns.push(rule)
            }
            Some(PseudoElement::Other(key)) if key == "scroll-marker" => marker_matches.push(rule),
            Some(PseudoElement::Other(key)) if key == "scroll-marker:target-current" => {
                current_matches.push(rule)
            }
            Some(PseudoElement::Before) => before_matches.push(rule),
            Some(PseudoElement::Other(key)) if key == "backdrop" => backdrop_matches.push(rule),
            Some(PseudoElement::After) => after_matches.push(rule),
            Some(PseudoElement::Other(key)) if key == "-webkit-scrollbar" => {
                scrollbar_matches.push(rule)
            }
            Some(PseudoElement::Other(key)) if key == "placeholder" => {
                placeholder_matches.push(rule)
            }
            Some(PseudoElement::Other(key)) if key == "first-line" => first_line_matches.push(rule),
            Some(PseudoElement::Other(key)) if key == "first-letter" => {
                first_letter_matches.push(rule)
            }
            // Other pseudo-elements (`::marker`, `::highlight(x)`, …) don't generate layout boxes
            // here and don't apply to the originating element; they're resolved on demand by
            // `compute_pseudo_style` for `getComputedStyle`.
            Some(PseudoElement::Other(_)) => {}
            None => {
                best_by_order
                    .entry(entry.order)
                    .and_modify(|(_, spec, _, _)| *spec = (*spec).max(entry.compiled.specificity))
                    .or_insert((
                        if entry.origin == 0 {
                            0
                        } else if entry.compiled.targets_adopting_host() {
                            2
                        } else {
                            4
                        },
                        entry.compiled.specificity,
                        index.rules[entry.order].declarations.as_slice(),
                        index.rules[entry.order].base_url.as_deref(),
                    ));
            }
        }
    };

    let mut ranges = None;
    let mut visit = |bucket: &[Entry]| {
        if index.scope_runs.is_empty() || bucket.len() < 32 {
            bucket.iter().for_each(&mut consider);
            return;
        }
        let (local, hosted) = ranges.get_or_insert_with(|| {
            let root = doc.containing_shadow_root(node_id).map(|id| id.0);
            let local = index.scope_runs.get(&root);
            let hosted =
                shadow_child(doc, node_id).and_then(|id| index.scope_runs.get(&Some(id.0)));
            (local, hosted)
        });
        // UA rules cross shadow boundaries. Only local rules and rules
        // targeting this element as :host can otherwise match. The normal
        // matcher still checks every selector in those ranges.
        let ua_end = bucket.partition_point(|e| e.origin == 0);
        bucket[..ua_end].iter().for_each(&mut consider);
        for run in [*local, *hosted].into_iter().flatten().flatten() {
            let start = bucket.partition_point(|e| e.order < run.start);
            let end = bucket.partition_point(|e| e.order < run.end);
            bucket[start..end].iter().for_each(&mut consider);
        }
    };
    if let Some(id) = el.id() {
        if let Some(bucket) = index.by_id.get(id) {
            visit(bucket);
        }
    }
    for class in el.classes() {
        if let Some(bucket) = index.by_class.get(class) {
            visit(bucket);
        }
    }
    let tag_lower;
    let tag = if el
        .tag
        .bytes()
        .all(|b| b.is_ascii() && !b.is_ascii_uppercase())
    {
        el.tag.as_str()
    } else {
        tag_lower = el.tag.to_lowercase();
        &tag_lower
    };
    if let Some(bucket) = index.by_type.get(tag) {
        visit(bucket);
    }
    visit(&index.universal);
    for e in index.attribute_entries(el) {
        consider(e);
    }

    // The selector before ::slotted() matches the receiving slot in the
    // shadow tree. Its argument matches the distributed light-DOM element.
    // Assigned slots can themselves be forwarded into another shadow tree.
    if !index.slot_rules.is_empty() {
        let assignments = index.assignments.get_or_init(|| {
            let mut slots = HashMap::new();
            for root in (0..doc.len())
                .map(dom::NodeId)
                .filter(|&id| doc.get(id).is_shadow_root)
            {
                doc.assign_slots(root, &mut slots);
            }
            slots
                .into_iter()
                .flat_map(|(slot, children)| children.into_iter().map(move |child| (child, slot)))
                .collect()
        });
        let mut current = node_id;
        while let Some(&slot) = assignments.get(&current) {
            let rules = doc
                .containing_shadow_root(slot)
                .and_then(|root| index.slot_rules.get(&root));
            for &i in rules.into_iter().flatten() {
                let (entry, argument) = &index.slotted[i];
                if index.matches(doc, slot, entry)
                    && match_selector(doc, node_id, argument, Some(&index.has_cache))
                {
                    best_by_order
                        .entry(entry.order)
                        .and_modify(|(_, spec, _, _)| {
                            *spec = (*spec).max(entry.compiled.specificity)
                        })
                        .or_insert((
                            3,
                            entry.compiled.specificity,
                            index.rules[entry.order].declarations.as_slice(),
                            index.rules[entry.order].base_url.as_deref(),
                        ));
                }
            }
            current = slot;
        }
    }
    // At each shadow boundary only explicitly forwarded names remain
    // visible. An alias can expose one inner part under several outer names.
    if let Some(parts) = el.attrs.get("part").filter(|_| !index.by_part.is_empty()) {
        let mut names: std::collections::HashSet<_> = parts.split_ascii_whitespace().collect();
        let mut current = node_id;
        let mut level = 6u8;
        while let Some(host) = doc
            .containing_shadow_root(current)
            .and_then(|r| doc.get(r).parent)
        {
            for entry in names
                .iter()
                .filter_map(|name| index.by_part.get(*name))
                .flatten()
            {
                if index.matches(doc, host, entry) {
                    best_by_order
                        .entry(entry.order)
                        .and_modify(|(_, spec, _, _)| {
                            *spec = (*spec).max(entry.compiled.specificity)
                        })
                        .or_insert((
                            if entry.origin == 0 { 0 } else { level },
                            entry.compiled.specificity,
                            index.rules[entry.order].declarations.as_slice(),
                            index.rules[entry.order].base_url.as_deref(),
                        ));
                }
            }
            let dom::NodeData::Element(element) = &doc.get(host).data else {
                break;
            };
            let Some(export) = element.attrs.get("exportparts") else {
                break;
            };
            names = export
                .split(',')
                .filter_map(|pair| {
                    let (inner, outer) = pair.split_once(':').unwrap_or((pair, pair));
                    let outer = outer.trim();
                    (names.contains(inner.trim())
                        && !outer.is_empty()
                        && !outer.contains(':')
                        && !outer.contains(char::is_whitespace))
                    .then_some(outer)
                })
                .collect();
            if names.is_empty() {
                break;
            }
            current = host;
            level = level.saturating_add(1);
        }
    }

    // Level 1 sits between UA and author rules regardless of specificity.
    // Outer author rules on exposed parts outrank inner inline styles.
    for (order, (origin, specificity, decls, base)) in best_by_order {
        matches.push(MatchEntry {
            origin,
            specificity,
            order,
            decls,
            base,
        });
    }

    // Presentational hints: HTML attributes (`border`, `bgcolor`, `align`, `width`, …) mapped to
    // CSS declarations at origin level 1 — ABOVE the UA stylesheet, BELOW all author CSS. See
    // `presentational_hints`.
    let hint_decls: Vec<(String, String)> = presentational_hints(doc, node_id, el);
    if !hint_decls.is_empty() {
        matches.push(MatchEntry {
            origin: 1,
            specificity: 0,
            order: usize::MAX - 1,
            decls: &hint_decls,
            base: None,
        });
    }

    // Inline style wins over rules within the same tree scope.
    let inline_decls: Vec<(String, String)> = el
        .attrs
        .get("style")
        .map(|s| css::parse_declarations(s))
        .unwrap_or_default();
    // Inline `style=""` url()s resolve against the document base (a `style` attribute has no
    // stylesheet). Held in a local so the borrow lives across the apply loop below.
    let inline_base = DOCUMENT_BASE_URL.with(|b| b.borrow().clone());
    // The legacy body background is an HTML URL, not a CSS token stream.
    // Seed it before applying CSS so author rules can reset or replace it.
    if tag == "body"
        && matches!(
            el.namespace.as_deref(),
            None | Some("http://www.w3.org/1999/xhtml")
        )
    {
        if let Some(url) = el
            .attrs
            .get("background")
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
        {
            style.background_image_url = Some(resolve_css_url(url, inline_base.as_deref()));
        }
    }
    if !inline_decls.is_empty() {
        // Inline is the sole top-level entry; the sort tiebreaks on `order` only within the
        // same origin/specificity, so the exact value is immaterial. Use MAX to keep the
        // "applied last" intent explicit.
        matches.push(MatchEntry {
            origin: 5,
            specificity: 0,
            order: usize::MAX,
            decls: &inline_decls,
            base: inline_base.as_deref(),
        });
    }

    let layer = |order: usize| {
        index
            .rules
            .get(order)
            .and_then(|r| r.layer.as_deref())
            .and_then(|l| index.layers.get(l))
            .copied()
            .unwrap_or(usize::MAX)
    };
    let proximity = |order: usize| {
        index
            .rules
            .get(order)
            .and_then(|r| r.scope.as_deref())
            .and_then(|s| scope_root(doc, node_id, s))
            .map_or(usize::MAX, |(_, h)| h)
    };
    // Later layers win normal declarations. Proximity breaks specificity ties.
    matches.sort_by(|a, b| {
        a.origin
            .cmp(&b.origin)
            .then_with(|| layer(a.order).cmp(&layer(b.order)))
            .then(a.specificity.cmp(&b.specificity))
            .then_with(|| proximity(b.order).cmp(&proximity(a.order)))
            .then(a.order.cmp(&b.order))
    });

    // Encapsulation order reverses for important declarations. Keep
    // specificity and source order intact within each tree scope.
    let important_order = |level: u8| match level {
        6.. => (2, u8::MAX - level), // Outermost exposed parts first.
        3 => (6, 0),                 // Receiving slot
        2 => (7, 0),                 // Inner :host
        _ => (level, 0),
    };
    let important_matches = matches
        .iter()
        .any(|m| matches!(m.origin, 2 | 3 | 6..))
        .then(|| {
            let mut reversed = matches.clone();
            reversed.sort_by_key(|m| important_order(m.origin));
            reversed
        });

    // A winning revert-layer discards preceding values of that property
    // only in its own layer. Later declarations can still override it.
    let mut reverted = HashMap::new();
    for m in &matches {
        for (position, (prop, value)) in m.decls.iter().enumerate() {
            if value.starts_with("revert-layer") {
                let (val, important) = split_importance(value);
                if val == "revert-layer" {
                    reverted.insert(
                        (m.origin, layer(m.order), prop.as_str(), important),
                        (m.specificity, m.order, position),
                    );
                }
            }
        }
    }
    // Build this element's custom-property environment: inherit the ancestors' vars, then
    // override with any `--name: value` declared on this element (in cascade order, so the
    // winning declaration applies last).
    //
    // A single @property registration applies throughout the document. Most
    // descendants already have the required defaults, so copy the inherited
    // map only when a declaration or a reset actually changes an entry.
    let mut vars = Arc::clone(parent_vars);
    let has_registered = REGISTERED_PROPERTIES.with(|c| !c.borrow().is_empty());
    let mut needs_substitution = false;
    let mut declared_here = std::collections::HashSet::new();
    for m in &matches {
        for (position, (prop, val)) in m.decls.iter().enumerate() {
            if prop.starts_with("--") {
                if reverted
                    .get(&(
                        m.origin,
                        layer(m.order),
                        prop.as_str(),
                        split_importance(val).1,
                    ))
                    .is_some_and(|&end| (m.specificity, m.order, position) <= end)
                {
                    continue;
                }
                needs_substitution |= val.contains("if(") || val.contains("var(");
                if has_registered {
                    declared_here.insert(prop.as_str());
                }
                let value = if matches!(val.trim(), "inherit" | "unset") {
                    parent_vars.get(prop)
                } else {
                    (!val.eq_ignore_ascii_case("initial")).then_some(val)
                };
                update_custom_property(&mut vars, prop, value);
            }
        }
    }
    if has_registered {
        REGISTERED_PROPERTIES.with(|c| {
            for pr in c.borrow().iter() {
                // Non-inherited properties reset even when the registration
                // has no initial value. Other missing entries are seeded.
                // A non-universal registration with no initial value must
                // remove an invalid declaration so var() can use its fallback.
                let invalid = declared_here.contains(pr.name.as_str())
                    && vars
                        .get(&pr.name)
                        .is_some_and(|v| !property::specified_value(pr, v));
                if (!pr.inherits && !declared_here.contains(pr.name.as_str()))
                    || invalid
                    || !vars.contains_key(&pr.name)
                {
                    let fallback = if invalid && pr.inherits {
                        parent_vars.get(&pr.name)
                    } else {
                        None
                    };
                    update_custom_property(
                        &mut vars,
                        &pr.name,
                        fallback.or(pr.initial_value.as_ref()),
                    );
                }
            }
        });
    }

    // Now apply the regular declarations, resolving any `var(...)` references against `vars`
    // and supplying the current/inherited color for `currentColor`/`inherit`.
    let inherited_color = parent.color;
    // `font-size` must be resolved before any other declaration, because `em`-based values
    // (insets, line-height, edges…) compute against *this element's* font size regardless of
    // declaration order. Likewise light-dark() needs the final color-scheme.
    for important_pass in [false, true] {
        let rules = if important_pass {
            important_matches.as_ref().unwrap_or(&matches)
        } else {
            &matches
        };
        for m in rules {
            for (prop, val) in m.decls {
                if prop.eq_ignore_ascii_case("color-scheme")
                    || prop.eq_ignore_ascii_case("font-family")
                    || prop.eq_ignore_ascii_case("font-size")
                    || prop.eq_ignore_ascii_case("font")
                {
                    let (val, important) = split_importance(val);
                    if important != important_pass {
                        continue;
                    }
                    let resolved = Environment::element(&vars, parent_vars, el, style.font_size)
                        .declaration(prop, val);
                    // Only carry the size and scheme out: other shorthand longhands participate in their
                    // ordinary cascade below, after the element's final size is known.
                    let mut font = style.clone();
                    let current_color = font.color;
                    apply_declaration(
                        &mut font,
                        prop,
                        &resolved,
                        parent,
                        current_color,
                        inherited_color,
                        m.base,
                    );
                    style.font_size = font.font_size;
                    style.font_size_medium = font.font_size_medium;
                    style.font_size_keyword = font.font_size_keyword;
                    style.font_family = font.font_family;
                    style.color_scheme = font.color_scheme;
                }
            }
        }
    }
    // A generic fixed-width medium is smaller than proportional medium.
    // Resolve it before lengths in em and inherited line-height multipliers.
    if style.font_size_medium {
        style.font_size = if style
            .font_family
            .as_deref()
            .is_some_and(|f| f.eq_ignore_ascii_case("monospace"))
        {
            13.
        } else {
            16.
        };
    }
    // Registered lengths inherit their computed value. Resolve em here, before
    // a descendant with a different font size substitutes the custom property.
    if !declared_here.is_empty() {
        let (vw, vh, _) = viewport_metrics();
        let metrics = crate::math::Metrics {
            fs: style.font_size.into(),
            rfs: root_em().into(),
            vw: vw.into(),
            vh: vh.into(),
            ch: None,
            lh: None,
        };
        REGISTERED_PROPERTIES.with(|c| {
            for rule in c.borrow().iter() {
                if rule.syntax.trim() != "<length>" || !declared_here.contains(rule.name.as_str()) {
                    continue;
                }
                if let Some(px) = vars
                    .get(&rule.name)
                    .and_then(|value| metrics.length(value, None))
                {
                    update_custom_property(&mut vars, &rule.name, Some(&format!("{px}px")));
                }
            }
        });
    }
    if let Some(ratio) = style.line_height_ratio {
        style.line_height = Some(ratio * style.font_size);
    }
    // Compute substitutions against a single cascade snapshot. Inherited
    // values retain the references and fallbacks selected on the parent.
    if needs_substitution {
        let env = Environment::element(&vars, parent_vars, el, style.font_size);
        let changes: Vec<_> = vars
            .iter()
            .filter(|(_, value)| value.contains("if(") || value.contains("var("))
            .map(|(name, value)| (name.clone(), env.custom(name, value)))
            .collect();
        for (name, value) in changes {
            update_custom_property(&mut vars, &name, value.as_ref());
        }
    }
    // Logical properties depend on the final flow, even when writing-mode
    // or direction follows the logical declaration in source order.
    for pass in [false, true] {
        for m in &matches {
            for (prop, val) in m.decls {
                if matches!(prop.as_str(), "direction" | "writing-mode") {
                    let (val, important) = split_importance(val);
                    if pass == important {
                        let color = style.color;
                        apply_declaration(
                            &mut style,
                            prop,
                            val,
                            parent,
                            color,
                            inherited_color,
                            m.base,
                        );
                    }
                }
            }
        }
    }
    // Animation controls must cascade before any var() consumer of
    // a registered property whose value is supplied by a paused animation.
    let mut animated = Vec::new();
    let mut grid_effects = Vec::new();
    if !index.keyframes.is_empty() {
        for pass in [false, true] {
            for m in &matches {
                for (prop, value) in m.decls {
                    if prop != "animation" && !prop.starts_with("animation-") {
                        continue;
                    }
                    let (value, important) = split_importance(value);
                    if pass != important {
                        continue;
                    }
                    let value = Environment::element(&vars, parent_vars, el, style.font_size)
                        .declaration(prop, value);
                    let color = style.color;
                    apply_declaration(
                        &mut style,
                        prop,
                        &value,
                        parent,
                        color,
                        inherited_color,
                        m.base,
                    );
                }
            }
        }
        if let Some(frames) = style
            .extra_properties
            .get("animation-name")
            .and_then(|n| index.keyframes.get(n.as_str()))
        {
            grid_effects = crate::animations::initial_grid_effects(&style, frames);
        }
        let paused = style
            .extra_properties
            .get("animation-play-state")
            .is_some_and(|s| s == "paused");
        if paused || style.extra_properties.contains_key("animation-delay") {
            if let Some(frames) = style
                .extra_properties
                .get("animation-name")
                .and_then(|n| index.keyframes.get(n.as_str()))
            {
                animated = REGISTERED_PROPERTIES.with(|c| {
                    crate::animations::initial_values(&style, frames, &c.borrow(), paused)
                });
                for (prop, value) in &animated {
                    if prop.starts_with("--") {
                        update_custom_property(&mut vars, prop, Some(value));
                    }
                }
            }
        }
    }
    // Apply ordinary declarations immediately. Only retain the important
    // declarations for replay, in cascade order, with their original URL bases.
    let mut important_decls = Vec::new();
    let mut scroll_padding = Vec::new();
    // A size in lh depends on the final line height, including a later font shorthand.
    let mut line_relative_sizes = Vec::new();
    let mut apply = |style: &mut ComputedStyle,
                     prop: &str,
                     val: &str,
                     base: Option<&str>,
                     animated: bool| {
        let sum;
        let val = if animated
            && matches!(
                style
                    .extra_properties
                    .get("animation-composition")
                    .map(String::as_str),
                Some("add" | "accumulate")
            )
            && val.ends_with("px")
            && style.get_property(prop).ends_with("px")
        {
            sum = format!("calc({} + {val})", style.get_property(prop));
            &sum
        } else {
            val
        };
        let mut resolved =
            Environment::element(&vars, parent_vars, el, style.font_size).declaration(prop, val);
        if resolved.starts_with("--") {
            if let Some((name, args)) = resolved.split_once('(') {
                if let (Some(f), Some(args)) = (index.functions.get(name), args.strip_suffix(')')) {
                    let args = crate::selector::split_selector_list(args);
                    if args.len() == f.parameters.len() {
                        let mut locals = (*vars).clone();
                        locals.extend(f.parameters.iter().cloned().zip(args));
                        resolved = crate::variables::resolve_vars(&f.result, &locals).into();
                    }
                }
            }
        }
        if resolved.contains('(') && !resolved.contains(['\'', '"']) {
            let lower = resolved.to_ascii_lowercase();
            if (lower.contains("sibling-index()") || lower.contains("sibling-count()"))
                && !lower.contains("url(")
            {
                let (index, count) = crate::selector::element_index(doc, node_id).unwrap_or((0, 1));
                resolved = lower
                    .replace("sibling-index()", &(index + 1).to_string())
                    .replace("sibling-count()", &count.to_string())
                    .into();
            }
        }
        if !doc.quirks_mode
            && matches!(prop, "width" | "height")
            && resolved.trim().parse::<f32>().is_ok_and(|v| v != 0.)
        {
            return;
        }
        if matches!(
            prop,
            "height" | "width" | "min-height" | "max-height" | "min-width" | "max-width"
        ) {
            line_relative_sizes.retain(|(key, _): &(String, String)| key != prop);
            if resolved.contains("lh")
                && crate::math::compute(&resolved, crate::math::Metrics::current(style.font_size))
                    .is_some()
            {
                line_relative_sizes.push((prop.to_owned(), resolved.into_owned()));
                return;
            }
        }
        if prop.starts_with("scroll-padding") || prop.starts_with("scroll-margin") {
            // Logical edges need the final writing mode and direction.
            scroll_padding.push((prop.to_owned(), resolved.into_owned()));
        } else if prop.eq_ignore_ascii_case("font") {
            crate::declaration::apply_font_shorthand_preserving_size(style, &resolved, parent);
        } else {
            let current_color = style.color;
            apply_declaration(
                style,
                prop,
                &resolved,
                parent,
                current_color,
                inherited_color,
                base,
            );
        }
    };
    for m in &matches {
        for (position, (prop, val)) in m.decls.iter().enumerate() {
            if prop.starts_with("--")
                || prop.eq_ignore_ascii_case("font-size")
                || prop.eq_ignore_ascii_case("color-scheme")
                || matches!(prop.as_str(), "writing-mode" | "direction")
            {
                continue;
            }
            let (val, important) = split_importance(val);
            if !reverted.is_empty()
                && reverted
                    .get(&(m.origin, layer(m.order), prop.as_str(), important))
                    .is_some_and(|&end| (m.specificity, m.order, position) <= end)
            {
                continue;
            }
            if important {
                important_decls.push((
                    (important_order(m.origin), std::cmp::Reverse(layer(m.order))),
                    prop,
                    val,
                    m.base,
                ));
            } else {
                apply(&mut style, prop, val, m.base, false);
            }
        }
    }
    if let Some(frames) = style
        .extra_properties
        .get("animation-name")
        .and_then(|name| index.keyframes.get(name.as_str()))
    {
        if let Some(value) = crate::animations::initial_line_height(&style, parent, frames) {
            apply(&mut style, "line-height", &value, None, true);
        }
    }
    for (prop, value) in &animated {
        if !prop.starts_with("--") {
            apply(&mut style, prop, value, None, true);
        }
    }
    let effects = doc.keyframe_samples.get(&node_id);
    let overrides = (effects.is_some() || !grid_effects.is_empty()).then(|| {
        important_decls
            .iter()
            .map(|(_, prop, _, _)| *prop)
            .collect::<Vec<_>>()
    });
    important_decls.sort_by_key(|d| d.0);
    for (_, prop, val, base) in important_decls {
        apply(&mut style, prop, val, base, false);
    }
    if let Some(samples) = doc.transition_samples.get(&node_id) {
        for (prop, value) in samples {
            apply(&mut style, prop, value, None, false);
        }
    }
    for (prop, value) in line_relative_sizes {
        let metrics = crate::math::Metrics {
            lh: style.line_height.map(f64::from),
            ..crate::math::Metrics::current(style.font_size)
        };
        let Some(length) = crate::math::compute(&value, metrics) else {
            continue;
        };
        let color = style.color;
        apply_declaration(
            &mut style,
            &prop,
            &length,
            parent,
            color,
            inherited_color,
            None,
        );
    }
    for (name, sample) in grid_effects
        .iter()
        .map(|(name, sample)| (name, sample))
        .chain(effects.into_iter().flatten())
    {
        if overrides.as_ref().is_some_and(|keys| keys.contains(&name))
            || doc
                .transition_samples
                .get(&node_id)
                .is_some_and(|m| m.contains_key(name))
        {
            continue;
        }
        let value = crate::animations::sample_grid_effect(name, sample, &style, parent);
        let color = style.color;
        apply_declaration(
            &mut style,
            name,
            &value,
            parent,
            color,
            inherited_color,
            None,
        );
    }
    resolve_percentage_spacing(&mut style);
    resolve_border_colors(&mut style);
    for (name, value) in scroll_padding {
        style.set_scroll_padding(&name, &value, parent);
    }

    if let Some(names) = style.extra_properties.get("position-try-fallbacks") {
        let mut candidates = Vec::new();
        let mut fallback = None;
        let evaluate = style
            .extra_properties
            .get("container-type")
            .is_some_and(|s| s == "anchored")
            && style.position == Position::Absolute
            && parent.position != Position::Static
            && crate::queries::definite_fit(&style, parent) == Some(false);
        for rule in names
            .split(',')
            .filter_map(|name| index.position_tries.get(name.trim()))
        {
            let mut candidate = style.clone();
            for (name, value) in &rule.declarations {
                let (value, important) = split_importance(value);
                if !important {
                    let resolved = resolve_declaration_value(name, value, &vars);
                    apply_declaration(
                        &mut candidate,
                        name,
                        &resolved,
                        parent,
                        style.color,
                        inherited_color,
                        None,
                    );
                }
            }
            if evaluate
                && fallback.is_none()
                && crate::queries::definite_fit(&candidate, parent) == Some(true)
            {
                fallback = Some(Arc::from(rule.name.as_str()));
            }
            candidates.push(candidate);
        }
        style.anchored_fallback = fallback;
        if !candidates.is_empty() {
            style.position_tries = Some(candidates.into());
        }
    }

    // Keep the computed value intact. Only layout knows whether preceding siblings
    // collapse through to the start of a body or table cell. Author declarations opt out even when
    // they specify the same value as the UA rule.
    if doc.quirks_mode
        && style.margin.top > 0.
        && doc.get(node_id).parent.is_some_and(
            |id| matches!(&doc.get(id).data, dom::NodeData::Element(e) if matches!(e.tag.as_str(), "body" | "td" | "th")),
        )
    {
        style.quirky_margin_top = !matches.iter().any(|m| {
            m.origin != 0
                && m.decls.iter().any(|(name, _)| {
                    matches!(
                        name.as_str(),
                        "margin" | "margin-top" | "margin-block" | "margin-block-start" | "all"
                    )
                })
        });
    }

    if doc.quirks_mode && el.tag == "p" && style.margin.bottom > 0. {
        style.quirky_margin_bottom = !matches.iter().any(|m| {
            m.origin != 0
                && m.decls.iter().any(|(name, _)| {
                    matches!(
                        name.as_str(),
                        "margin" | "margin-bottom" | "margin-block" | "margin-block-end" | "all"
                    )
                })
        });
    }

    // The UA stylesheet emits `display: block` for block tags; everything else defaults to
    // inline. If no author/UA rule set a display, fall back to the per-tag default.
    let display_was_set = matches.iter().any(|m| {
        m.decls
            .iter()
            .any(|(p, _)| p.eq_ignore_ascii_case("display"))
    });
    if !display_was_set && style.display == Display::Inline && is_block_tag(&el.tag) {
        style.display = Display::Block;
    }
    // Upright zero advances by one em. Track sizing and inherited line
    // heights can consume these lengths before there is a layout box.
    if matches!(
        style.writing_mode,
        WritingMode::VerticalRl | WritingMode::VerticalLr
    ) && style.text_orientation == TextOrientation::Upright
    {
        if let Some(n) = style.width_ch {
            style.width = Some(n * style.font_size);
        }
        if let Some(n) = style.height_ch {
            style.height = Some(n * style.font_size);
        }
    }
    // Native buttons have a rounded bezel unless author styling replaces it.
    if el.tag == "button"
        && !style
            .extra_properties
            .get("appearance")
            .is_some_and(|v| v == "none")
        && !matches.iter().any(|m| {
            m.origin != 0
                && m.decls.iter().any(|(p, _)| {
                    matches!(
                        p.as_str(),
                        "background" | "background-color" | "background-image" | "border"
                    ) || (p.starts_with("border-")
                        && !matches!(p.as_str(), "border-collapse" | "border-spacing"))
                })
        })
    {
        style.border_radius = 3.;
    }
    // Single-line input controls pan their value internally. Author
    // overflow does not turn their outer box into a scrollbar widget.
    if el.tag == "input" {
        style.overflow_scrollport = false;
    }
    if el.tag == "select" {
        if let Some(rows) = doc.list_box_rows(node_id) {
            let row_height = style.font_size.ceil() + 2.;
            style.line_height = Some(row_height);
            let block_size = row_height * rows as f32;
            if style.writing_mode == WritingMode::HorizontalTb {
                if style.height.is_none() && style.height_pct.is_none() {
                    style.height = Some(if style.contain_height {
                        style.contain_intrinsic_height.unwrap_or(block_size)
                    } else {
                        block_size
                    });
                }
            } else if style.width.is_none() && style.width_pct.is_none() {
                style.width = Some(if style.contain_width {
                    style.contain_intrinsic_width.unwrap_or(block_size)
                } else {
                    block_size
                });
            }
        }
    }
    // Inline outer display types become block-level for flex and grid
    // items. Preserve the inner formatting context (CSS Display §2.7).
    if style.display == Display::Contents {
        if doc.get(node_id).parent == Some(doc.root()) {
            style.display = Display::Block;
        } else if matches!(
            el.tag.as_str(),
            "img"
                | "video"
                | "audio"
                | "canvas"
                | "object"
                | "embed"
                | "iframe"
                | "input"
                | "textarea"
                | "select"
                | "progress"
                | "meter"
                | "br"
                | "wbr"
        ) {
            style.display = Display::None;
        }
    }
    // Legacy clamping only applies to a vertically oriented legacy box.
    let legacy_box = matches!(
        style.display_detail,
        Some("-webkit-box" | "-webkit-inline-box")
    ) && style
        .extra_properties
        .get("-webkit-box-orient")
        .is_some_and(|v| v == "vertical");
    if let Some(mode) = style.extra_properties.get("continue") {
        if matches!(mode.as_str(), "collapse" | "discard")
            || (mode == "-webkit-legacy" && legacy_box)
        {
            style.line_clamp = style
                .extra_properties
                .get("max-lines")
                .and_then(|v| v.split_ascii_whitespace().next()?.parse().ok());
        }
    }
    // Vertical legacy boxes with line clamping use a single inline formatting
    // context. An anonymous flex item would lose the parent's line limit.
    if legacy_box && (style.line_clamp.is_some() || style.auto_line_clamp()) {
        let display = if style.display_detail == Some("-webkit-box") {
            "flow-root"
        } else {
            "inline-block"
        };
        style.set_display(display, parent);
    }
    style.static_position_block = matches!(
        style.display,
        Display::Block | Display::Flex | Display::Grid | Display::Table
    );
    blockify_item(style.box_parent_display, &mut style);
    if style.float != Float::None || matches!(style.position, Position::Absolute | Position::Fixed)
    {
        style.blockify();
    }
    // A change of writing mode establishes an independent formatting
    // context. Keep an in-flow inline atomic in its parent's line box.
    if style.display == Display::Inline && style.writing_mode != style.box_parent_writing_mode {
        style.display = Display::InlineBlock;
        style.display_detail = None;
    }
    // `float` has no effect on absolutely positioned boxes (CSS 2.2 §9.7): `position:absolute`/
    // `fixed` wins and the box is taken out of flow, not floated.
    if matches!(style.position, Position::Absolute | Position::Fixed) {
        style.float = Float::None;
    }
    // HTML's hidden input state has a UA-important display:none rule. Apply it
    // after author declarations, including inline !important and blockification.
    let hidden_input = el.tag.eq_ignore_ascii_case("input")
        && matches!(
            el.namespace.as_deref(),
            None | Some("http://www.w3.org/1999/xhtml")
        )
        && el
            .attrs
            .get("type")
            .is_some_and(|ty| ty.eq_ignore_ascii_case("hidden"));
    if hidden_input {
        style.display = Display::None;
    }

    // Keep the legacy derived flags in sync for existing readers (engine / layout fallbacks).
    // A hidden ancestor suppresses layout without changing the
    // descendant's own computed display. An SVG <use> can instantiate
    // a symbol from a hidden definitions tree in a visible context.
    style.display_none = parent_hidden || style.display == Display::None;
    style.display_block = matches!(
        style.display,
        Display::Block | Display::Flex | Display::Grid | Display::None
    );

    if style.overflow_scrollport || matches!(el.tag.as_str(), "html" | "body") {
        if let Some(bar) = cascade_pseudo(&style, None, &scrollbar_matches, &vars) {
            style.scrollbar_dimensions = if bar.display_none {
                [Some(0.); 2]
            } else {
                [bar.width, bar.height]
            };
        }
    }
    // Decorations cross an inline descendant even when it specifies 'none'.
    // Out-of-flow and atomic inline boxes start a separate decoration context.
    style.propagated_underline = propagated_underline(&style, parent);

    // Resolve pseudo styles after computing their inherited values.
    if matches!(el.tag.as_str(), "input" | "textarea") && el.attrs.contains_key("placeholder") {
        // Resolve only the placeholder foreground. Normal text colors
        // discard alpha, but translucent hints must blend with the field.
        placeholder_matches.sort_by_key(|m| (m.0, m.1, m.2));
        for (_, _, _, decls, _) in placeholder_matches {
            for (prop, val) in decls {
                if prop == "color" {
                    let value = resolve_vars(val, &vars);
                    if let Some(color) = parse_rgba_ctx(&value, style.color, style.color) {
                        style.placeholder_color = Some(color);
                    }
                }
            }
        }
    }
    if style
        .extra_properties
        .get("scroll-marker-group")
        .is_some_and(|v| v != "none")
    {
        static GROUP: std::sync::LazyLock<Vec<(String, String)>> =
            std::sync::LazyLock::new(|| vec![("display".into(), "block".into())]);
        group_matches.push((0, 0, 0, GROUP.as_slice(), None));
        style.marker_group = cascade_pseudo(&style, None, &group_matches, &vars);
        // Scroll marker groups establish independent layout and size
        // containment even when the author sets contain:none.
        if let Some(group) = &mut style.marker_group {
            group.contain_width = true;
            group.contain_height = true;
            group
                .extra_properties
                .insert("contain".into(), "size layout".into());
        }
    }
    static LINK: std::sync::LazyLock<Vec<(String, String)>> = std::sync::LazyLock::new(|| {
        vec![
            ("color".into(), "#0000ee".into()),
            ("text-decoration".into(), "underline".into()),
        ]
    });
    if !marker_matches.is_empty() || !current_matches.is_empty() {
        marker_matches.push((0, 0, 0, LINK.as_slice(), None));
    }
    if !column_matches.is_empty() {
        style.column_snap_align = cascade_pseudo(&style, None, &column_matches, &vars)
            .and_then(|mut cs| cs.extra_properties.remove("scroll-snap-align"))
            .map(Into::into);
    }
    if !column_markers.is_empty() || !current_columns.is_empty() {
        column_markers.push((0, 0, 0, LINK.as_slice(), None));
        let base = cascade_pseudo(&style, Some(el), &column_markers, &vars);
        let active = if current_columns.is_empty() {
            None
        } else {
            current_columns.extend(column_markers);
            cascade_pseudo(&style, Some(el), &current_columns, &vars)
        };
        style.column_markers = Some(Box::new([base, active]));
    }
    style.scroll_marker = cascade_pseudo(&style, Some(el), &marker_matches, &vars);
    if !current_matches.is_empty() {
        current_matches.extend(marker_matches);
        style.current_marker = cascade_pseudo(&style, Some(el), &current_matches, &vars);
    }
    if !button_matches.is_empty() {
        // These are siblings of the scroller in logical tree order. Button
        // defaults enter at UA origin, below any author declarations.
        static DEFAULTS: std::sync::LazyLock<Vec<(String, String)>> =
            std::sync::LazyLock::new(|| {
                [
                    ("display", "inline-block"),
                    ("box-sizing", "border-box"),
                    ("border", "1px solid #767676"),
                    ("padding", "2px 8px"),
                    ("font-size", "13.3333px"),
                    ("font-family", "Arial"),
                    ("line-height", "normal"),
                    ("color", "black"),
                    ("background-color", "#efefef"),
                    ("text-align", "center"),
                ]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect()
            });
        let buttons = crate::overflow::BUTTONS.map(|direction| {
            let mut matches = vec![(0, 0, 0, DEFAULTS.as_slice(), None)];
            for (key, rule) in &button_matches {
                let (selector, state) = key.split_once(':').unwrap_or((key.as_str(), ""));
                if !crate::overflow::same_pseudo(&style, selector, direction) {
                    continue;
                }
                let enabled = doc
                    .scroll_button_enabled
                    .get(&node_id)
                    .and_then(|flags| {
                        crate::overflow::BUTTONS
                            .iter()
                            .position(|&d| d == direction)
                            .map(|i| flags[i])
                    })
                    .unwrap_or_else(|| style.overflow_scrollport && direction.ends_with("-end)"));
                if state.is_empty()
                    || crate::overflow::control_state(doc, node_id, &style, key)
                    || state == if enabled { "enabled" } else { "disabled" }
                {
                    matches.push(*rule);
                }
            }
            if matches.len() == 1 {
                return None;
            }
            let mut button = cascade_pseudo(&style, Some(el), &matches, &vars)?;
            blockify_item(parent.display, &mut button);
            Some(button)
        });
        if buttons.iter().any(Option::is_some) {
            style.scroll_buttons = Some(Box::new(buttons));
        }
    }
    style.before = cascade_pseudo(&style, Some(el), &before_matches, &vars);
    style.after = cascade_pseudo(&style, Some(el), &after_matches, &vars);
    if matches!(
        style.display,
        Display::Block | Display::InlineBlock | Display::TableCell
    ) {
        if let Some(line) = cascade_pseudo(&style, None, &first_line_matches, &vars) {
            style.first_line_height = line.line_height;
            if line.font_size != style.font_size
                || line.font_weight != style.font_weight
                || line.italic != style.italic
                || line.font_family != style.font_family
            {
                style.first_line_font = Some(Arc::new(crate::FirstLineFont {
                    size: line.font_size,
                    weight: line.font_weight,
                    italic: line.italic,
                    height: line.line_height,
                    family: line.font_family.clone(),
                }));
            }
            style.first_line_align = line.vertical_align;
            style.first_line_background = line.background_color.map(|(r, g, b)| Rgba {
                r,
                g,
                b,
                a: line.background_alpha,
            });
            let (r, g, b) = line.color;
            style.first_line_color = Some(Rgba {
                r,
                g,
                b,
                a: line.color_alpha,
            });
        }
        style.first_letter = cascade_pseudo(&style, None, &first_letter_matches, &vars);
    }

    style.fullscreen = doc.fullscreen_element == Some(node_id);
    if style.fullscreen || doc.modal_dialogs.contains(&node_id) {
        let backdrop = cascade_pseudo(&style, None, &backdrop_matches, &vars);
        style.absolute_backdrop = backdrop
            .as_ref()
            .is_some_and(|s| s.position == Position::Absolute);
        let color = backdrop.filter(|s| !s.display_none).and_then(|s| {
            let (r, g, b) = s.background_color?;
            Some(Rgba {
                r,
                g,
                b,
                a: s.background_alpha,
            })
        });
        style.modal_backdrop = Some(color.unwrap_or(Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        }));
    }

    // Expose the resolved custom-property environment for CSSOM reads. Custom props inherit, so
    // this includes ancestor-declared vars (the *computed* value, per spec).
    style.custom_props = vars.clone();

    (style, vars)
}

/// Decoration color belongs to the box that establishes the underline.
/// Descendants may change their own text color without changing that line.
fn propagated_underline(style: &ComputedStyle, parent: &ComputedStyle) -> Option<UnderlineStyle> {
    if matches!(
        style.display,
        Display::InlineBlock | Display::InlineFlex | Display::InlineGrid
    ) || matches!(style.position, Position::Absolute | Position::Fixed)
        || style.float != Float::None
    {
        return None;
    }
    if !parent.underline {
        return parent.propagated_underline;
    }
    let mut line = parent.underline_style;
    line.propagated = true;
    let (r, g, b) = parent.color;
    line.color.get_or_insert(Rgba {
        r,
        g,
        b,
        a: parent.color_alpha,
    });
    Some(line)
}

/// Unlike an em length, percentage spacing inherits as a percentage.
/// Resolve its used advance against this element's final font size.
fn resolve_percentage_spacing(style: &mut ComputedStyle) {
    for (name, advance) in [
        ("letter-spacing", &mut style.letter_spacing),
        ("word-spacing", &mut style.word_spacing),
    ] {
        if let Some(value) = style
            .extra_properties
            .get(name)
            .and_then(|v| parse_percent(v))
        {
            let px = style.font_size * value / 100.;
            if px.is_finite() {
                *advance = px;
            }
        }
    }
}

/// Generated boxes and CSSOM queries inherit the same typography and
/// custom properties, but must not repaint the originating background.
fn initial_pseudo_style(element_style: &ComputedStyle) -> ComputedStyle {
    let mut ps = element_style.clone();
    ps.scroll_buttons = None;
    ps.marker_group = None;
    ps.scroll_marker = None;
    ps.current_marker = None;
    ps.column_snap_align = None;
    ps.column_markers = None;
    ps.extra_properties.remove("scroll-snap-align");
    ps.column_count = None;
    ps.column_width = None;
    ps.column_span_all = false;
    ps.contain_height = false;
    ps.contain_width = false;
    ps.extra_properties.remove("contain");
    ps.extra_properties.remove("scroll-marker-group");
    ps.background_color = None;
    ps.background_alpha = 255;
    ps.bg_is_currentcolor = false;
    ps.bg_is_system = false;
    ps.background_gradient = None;
    ps.background_image_url = None;
    ps.background_size = BgSize::Auto;
    ps.background_position = (BgLen::Pct(0.), BgLen::Pct(0.));
    ps.background_repeat = BgRepeat::Repeat;
    ps.extra_properties
        .retain(|key, _| !key.starts_with("background-") && !key.starts_with("animation-"));
    ps.mask_image = None;
    ps.overflow_scrollport = false;
    ps.scrollbar_dimensions = [None; 2];
    ps.extra_properties.remove("overflow-x");
    ps.extra_properties.remove("overflow-y");
    ps.clip_rect = None;
    ps.box_shadows = Vec::new();
    ps.outline = None;
    ps.outline_width = 3.;
    ps.outline_style = "none";
    ps.outline_color = None;
    ps.outline_offset = 0.;
    ps.transform = None;
    ps.transform_percent = [0.; 4];
    ps.translate = None;
    ps.transform_origin = TransformOrigin::default();
    ps.margin = Edges::default();
    ps.padding = Edges::default();
    ps.padding_pct = Edges::default();
    ps.float = Float::None;
    ps.clear = Clear::None;
    // Anonymous generated children of table parts start on the baseline,
    // independent of alignment on the originating row or cell.
    ps.vertical_align = VerticalAlign::Baseline;
    ps.border = Edges::default();
    ps.specified_border_widths = Edges::all(3.);
    ps.border_styles = [BorderStyle::None; 4];
    ps.border_colors = None;
    ps.border_current = 15;
    ps.border_color = element_style.color;
    ps.underline = false;
    ps.underline_style = UnderlineStyle {
        offset: element_style.underline_style.offset,
        ..Default::default()
    };
    ps.extra_properties.remove("text-decoration-line");
    ps.width = None;
    ps.width_pct = None;
    ps.width_pct_offset = 0.;
    ps.width_math = None;
    ps.width_ch = None;
    ps.height_ch = None;
    ps.min_height_ch = None;
    ps.max_height_ch = None;
    ps.max_width_ch = None;
    ps.margin_ch = [0.; 4];
    ps.padding_ch = [0.; 4];
    ps.margin_pct = [None; 4];
    ps.margin_math = None;
    ps.height = None;
    ps.height_pct = None;
    ps.height_pct_offset = 0.;
    ps.min_width = None;
    ps.max_width = None;
    ps.min_height = None;
    ps.max_height = None;
    ps.position = Position::Static;
    ps.top_spec = InsetValue::Auto;
    ps.right_spec = InsetValue::Auto;
    ps.bottom_spec = InsetValue::Auto;
    ps.left_spec = InsetValue::Auto;
    ps.top = None;
    ps.right = None;
    ps.bottom = None;
    ps.left = None;
    ps.z_index = None;
    ps.opacity = 1.0;
    ps.border_radius = 0.0;
    ps.border_radius_pct = None;
    ps.display = Display::Inline; // generated content is inline by default
    ps.display_detail = None;
    ps.display_block = false;
    ps.content = None;
    ps.extra_properties.remove("content");
    ps.extra_properties.remove("counter-reset");
    ps.extra_properties.remove("counter-increment");
    ps.first_line_height = None;
    ps.first_line_font = None;
    ps.first_line_color = None;
    ps.first_line_background = None;
    ps.first_line_align = VerticalAlign::Baseline;
    ps.first_letter = None;
    ps.before = None;
    ps.after = None;
    ps
}

/// Cascade a pseudo-element against its originating style. Only generated boxes
/// (`::before` and `::after`) require a content value and an element for attr().
fn cascade_pseudo(
    element_style: &ComputedStyle,
    generated: Option<&dom::ElementData>,
    matches: &[(u8, u32, usize, &[(String, String)], Option<&str>)],
    vars: &HashMap<String, String>,
) -> Option<Box<ComputedStyle>> {
    // Resets such as `*, ::before, ::after { box-sizing: border-box }` match every element. Without
    // a `content` declaration there is no box, so do not style one only to discard it.
    let sets_content = |decls: &[(String, String)]| decls.iter().any(|(prop, _)| prop == "content");
    if matches.is_empty() || generated.is_some() && !matches.iter().any(|m| sets_content(m.3)) {
        return None;
    }
    let mut ps = initial_pseudo_style(element_style);

    // Apply matching rules in cascade order (origin, specificity, source order ascending → winner
    // last). The inheritance source for `currentColor`/`inherit` is the originating element.
    let mut sorted: Vec<&(u8, u32, usize, &[(String, String)], Option<&str>)> =
        matches.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let inherited_color = element_style.color;
    // As for element styles, strip the priority marker before parsing
    // values, and let important declarations win over normal ones.
    for important_pass in [false, true] {
        for (_, _, _, decls, base) in &sorted {
            for (prop, val) in *decls {
                if prop.starts_with("--") {
                    continue;
                }
                let (val, important) = split_importance(val);
                if important != important_pass {
                    continue;
                }
                let resolved = resolve_declaration_value(prop, val, vars);
                let current_color = ps.color;
                apply_declaration(
                    &mut ps,
                    prop,
                    &resolved,
                    element_style,
                    current_color,
                    inherited_color,
                    *base,
                );
            }
        }
    }
    if let Some(el) = generated {
        ps.content.as_ref()?;
        crate::counters::resolve_attrs(&mut ps, el);
        ps.static_position_block = matches!(
            ps.display,
            Display::Block | Display::Flex | Display::Grid | Display::Table
        );
        blockify_item(element_style.display, &mut ps);
        if ps.float != Float::None || matches!(ps.position, Position::Absolute | Position::Fixed) {
            ps.blockify();
        }
    } else {
        ps.content = None;
        ps.extra_properties.remove("content");
    }
    ps.propagated_underline = propagated_underline(&ps, element_style);
    resolve_percentage_spacing(&mut ps);
    resolve_border_colors(&mut ps);
    // Keep derived display flags consistent for downstream readers.
    ps.display_none = ps.display == Display::None;
    ps.display_block = matches!(
        ps.display,
        Display::Block | Display::Flex | Display::Grid | Display::None
    );
    Some(Box::new(ps))
}

/// Gather the candidate index entries for `el` (its id/class/type buckets + the universal bucket),
/// the same set `cascade_node` considers. Returned in bucket order; callers filter + sort.
pub(crate) fn candidate_entries<'i, 'a>(
    index: &'i SelectorIndex<'a>,
    el: &'i dom::ElementData,
) -> Vec<&'i Entry> {
    let mut out: Vec<&'i Entry> = Vec::new();
    if let Some(id) = el.id() {
        if let Some(bucket) = index.by_id.get(id) {
            out.extend(bucket.iter());
        }
    }
    for class in el.classes() {
        if let Some(bucket) = index.by_class.get(class) {
            out.extend(bucket.iter());
        }
    }
    let tag_lower = el.tag.to_lowercase();
    if let Some(bucket) = index.by_type.get(&tag_lower) {
        out.extend(bucket.iter());
    }
    out.extend(index.attribute_entries(el));
    out.extend(index.universal.iter());
    out
}

/// Compute the cascaded computed style of a pseudo-element of `node_id`, for `getComputedStyle`.
///
/// `element_style` is the originating element's already-cascaded style (the inheritance source).
/// `pseudo_key` is the canonical key from [`parse_gcs_pseudo`] (`"before"`, `"marker"`,
/// `"highlight(x)"`, …). Returns `None` only if `node_id` isn't an element; otherwise it always
/// returns a (possibly rule-less, but non-empty) pseudo style — matching browsers, which expose a
/// full computed style for any tree-abiding pseudo-element of any element.
///
/// Box / non-inherited properties start at their initial values (the pseudo is a fresh box that
/// merely inherits typography/color from the originating element); matching author + UA rules for
/// that pseudo then cascade on top. `content` is *not* required (unlike layout box generation) —
/// `getComputedStyle(el, "::before")` reports a style even when there's no generated box.
pub fn compute_pseudo_style(
    doc: &dom::Document,
    sheets: &[css::Stylesheet],
    node_id: dom::NodeId,
    element_style: &ComputedStyle,
    pseudo_key: &str,
) -> Option<ComputedStyle> {
    let el = el_of(doc, node_id)?.clone();
    let ua = user_agent_stylesheet();
    let index = SelectorIndex::build(&ua, sheets);

    // Collect every rule whose compound matches the originating element AND whose pseudo-element
    // equals the requested key. Mirror `cascade_node`'s bucketed lookup.
    let mut matches: Vec<(u8, u32, usize, &[(String, String)], Option<&str>)> = Vec::new();
    for entry in candidate_entries(&index, &el) {
        if !matches!(&entry.compiled.pseudo_element, Some(pe) if {
            let key=pe.key();
            crate::overflow::same_pseudo(element_style,&key,pseudo_key) ||
               (crate::overflow::control_state(doc,node_id,element_style,&key) &&
                crate::overflow::same_pseudo(element_style,key.split(':').next().unwrap_or_default(),pseudo_key))
        }) {
            continue;
        }
        if !index.matches(doc, node_id, entry) {
            continue;
        }
        let origin = if entry.origin == 0 { 0 } else { 2 };
        matches.push((
            origin,
            entry.compiled.specificity,
            entry.order,
            index.rules[entry.order].declarations.as_slice(),
            index.rules[entry.order].base_url.as_deref(),
        ));
    }

    let mut ps = initial_pseudo_style(element_style);
    ps.display_none = false;

    // The originating element's custom-property environment is inherited by its pseudos. Rebuild it
    // here from the element's matching declarations (the cascade doesn't expose the stored map).
    let vars = element_vars(doc, node_id, &el, &index);

    matches.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let inherited_color = element_style.color;
    // `parse_length` drops percentage width/height (it has no basis at cascade time). For a
    // pseudo-element the containing block IS the originating element's box, which we know here, so
    // track the winning percentage and resolve it against the element's content extents.
    let mut width_pct: Option<f32> = None;
    let mut height_pct: Option<f32> = None;
    for (_, _, _, decls, base) in &matches {
        for (prop, val) in *decls {
            if prop.starts_with("--") {
                continue;
            }
            let resolved = resolve_declaration_value(prop, val, &vars);
            let current_color = ps.color;
            match prop.as_str() {
                "width" => width_pct = parse_percent(&resolved),
                "height" => height_pct = parse_percent(&resolved),
                _ => {}
            }
            apply_declaration(
                &mut ps,
                prop,
                &resolved,
                element_style,
                current_color,
                inherited_color,
                *base,
            );
        }
    }
    // Resolve a tracked percentage width/height against the originating element's content box. Only
    // when `apply_declaration` left the field as `None` (i.e. it was a percentage it couldn't store).
    if let Some(p) = width_pct {
        if ps.width.is_none() {
            if let Some(basis) = element_style.width {
                ps.width = Some(p / 100.0 * basis);
            }
        }
    }
    if let Some(p) = height_pct {
        if ps.height.is_none() {
            if let Some(basis) = element_style.height {
                ps.height = Some(p / 100.0 * basis);
            }
        }
    }

    crate::counters::resolve_attrs(&mut ps, &el);

    blockify_item(element_style.display, &mut ps);

    ps.propagated_underline = propagated_underline(&ps, element_style);
    resolve_percentage_spacing(&mut ps);
    resolve_border_colors(&mut ps);
    // Keep derived display flags consistent for downstream readers.
    ps.display_none = ps.display == Display::None;
    ps.display_block = matches!(
        ps.display,
        Display::Block | Display::Flex | Display::Grid | Display::None
    );
    Some(ps)
}

fn blockify_item(parent: Display, style: &mut ComputedStyle) {
    if matches!(
        parent,
        Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid
    ) {
        style.blockify();
    }
}
