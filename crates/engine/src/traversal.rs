use crate::*;

/// A [`layout::TextMeasurer`] backed by our [`SystemFont`] plus any loaded `@font-face` web fonts,
/// so layout can size text without knowing about font rasterization. Widths mirror what the painter
/// actually draws. `faces` maps a lowercased family name to its loaded font.
pub(crate) struct FontMeasurer<'a> {
    pub(crate) font: &'a SystemFont,
    pub(crate) faces: &'a std::collections::HashMap<String, SystemFont>,
}

impl Fonts<'_> {
    pub(crate) fn measure_width(
        &self,
        text: &str,
        px: f32,
        weight: f32,
        family: Option<&str>,
        kerning: bool,
    ) -> f32 {
        let font = self.pick(family, weight).with_kerning(kerning);
        // RunFont accounts for both synthetic strokes and real weight axes.
        let mut total = 0.;
        font::emoji::runs(text, |text, emoji| {
            if emoji.is_some() {
                total += px;
                return;
            }
            total += font
                .shape_run(text, px, weight, 0., None)
                .unwrap_or_else(|| {
                    let mut prev = None;
                    let mut width = 0.;
                    for ch in text.chars() {
                        if let Some(left) = prev {
                            width += font.kerning(left, ch, px);
                        }
                        width += font.advance(ch, px);
                        prev = Some(ch);
                    }
                    width
                });
        });
        total
    }
}

impl layout::TextMeasurer for FontMeasurer<'_> {
    fn has_vertical_form(&self, ch: char, weight: f32, family: Option<&str>) -> bool {
        let fonts = Fonts {
            system: self.font,
            faces: self.faces,
        };
        fonts
            .pick(family, weight)
            .web_font()
            .unwrap_or(self.font)
            .has_vertical_form(ch)
    }

    fn text_width(&self, text: &str, px: f32, weight: f32, family: Option<&str>) -> f32 {
        Fonts {
            system: self.font,
            faces: self.faces,
        }
        .measure_width(text, px, weight, family, true)
    }

    fn unkerned_width(&self, text: &str, px: f32, weight: f32, family: Option<&str>) -> f32 {
        Fonts {
            system: self.font,
            faces: self.faces,
        }
        .measure_width(text, px, weight, family, false)
    }

    fn normal_font_extents(
        &self,
        text: &str,
        px: f32,
        weight: f32,
        family: &str,
    ) -> Option<(f32, f32)> {
        Fonts {
            system: self.font,
            faces: self.faces,
        }
        .pick(Some(family), weight)
        .normal_extents(text, px)
    }

    fn line_baseline(&self, px: f32, family: Option<&str>, height: Option<f32>) -> f32 {
        Fonts {
            system: self.font,
            faces: self.faces,
        }
        .pick(family, 400.)
        .line_baseline("", px, height)
    }

    fn normal_descent(&self, px: f32, family: Option<&str>) -> f32 {
        Fonts {
            system: self.font,
            faces: self.faces,
        }
        .family_face(family)
        .unwrap_or(self.font)
        .normal_descent(px)
    }

    fn font_extents(&self, px: f32, family: Option<&str>) -> Option<(f32, f32)> {
        let font = Fonts {
            system: self.font,
            faces: self.faces,
        }
        .family_face(family)
        .unwrap_or(self.font);
        let (ascent, descent) = font.line_extents(px)?;
        Some((ascent.round(), descent.round()))
    }

    fn line_height(&self, px: f32, family: Option<&str>) -> f32 {
        Fonts {
            system: self.font,
            faces: self.faces,
        }
        .family_face(family)
        .unwrap_or(self.font)
        .normal_line_height(px)
    }
}

/// Script-driven layout can repeat within a single frame. Keep measured runs
/// with their page's font set. Replacing that set also drops these widths.
#[derive(Default)]
pub(crate) struct RunWidths {
    entries: std::sync::Mutex<HashMap<RunKey, f32>>,
}

#[derive(Eq, PartialEq, Hash)]
struct RunKey {
    text: Box<str>,
    family: Option<Box<str>>,
    px: u32,
    weight: u32,
}

impl RunWidths {
    fn measure(
        &self,
        text: &str,
        px: f32,
        weight: f32,
        family: Option<&str>,
        compute: impl FnOnce() -> f32,
    ) -> f32 {
        // Bound both the number and the size of retained strings.
        if text.len() > 128 || family.is_some_and(|name| name.len() > 128) {
            return compute();
        }
        let key = RunKey {
            text: text.into(),
            family: family.map(Into::into),
            px: px.to_bits(),
            weight: weight.to_bits(),
        };
        if let Some(&width) = self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
        {
            return width;
        }
        let width = compute();
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if entries.len() >= 4096 {
            entries.clear();
        }
        entries.insert(key, width);
        width
    }
}

#[test]
fn repeated_layout_reuses_only_matching_font_runs() {
    let widths = RunWidths::default();
    let calls = std::cell::Cell::new(0);
    let measure = |text, px, weight, family| {
        widths.measure(text, px, weight, family, || {
            calls.set(calls.get() + 1);
            calls.get() as f32
        })
    };
    for _ in 0..3 {
        assert_eq!(measure("Docs", 16., 400., Some("Inter")), 1.);
    }
    assert_eq!(measure("Docs", 16., 700., Some("Inter")), 2.);
    assert_eq!(measure("Docs", 18., 400., Some("Inter")), 3.);
    assert_eq!(measure("Docs", 16., 400., None), 4.);
    assert_eq!(measure("Blog", 16., 400., Some("Inter")), 5.);
    let long = "x".repeat(129);
    assert_eq!(measure(&long, 16., 400., None), 6.);
    assert_eq!(measure(&long, 16., 400., None), 7.);
}

/// Immutable font handles shared between script-driven and rendering layout.
pub(crate) struct PageMeasurer {
    pub(crate) widths: RunWidths,
    pub(crate) font: SystemFont,
    pub(crate) faces: HashMap<String, SystemFont>,
}

impl layout::TextMeasurer for PageMeasurer {
    fn has_vertical_form(&self, ch: char, weight: f32, family: Option<&str>) -> bool {
        let fonts = Fonts {
            system: &self.font,
            faces: &self.faces,
        };
        fonts
            .pick(family, weight)
            .web_font()
            .unwrap_or(&self.font)
            .has_vertical_form(ch)
    }

    fn text_metrics(
        &self,
        text: &str,
        px: f32,
        weight: f32,
        family: Option<&str>,
    ) -> Option<layout::TextMetrics> {
        let font = Fonts {
            system: &self.font,
            faces: &self.faces,
        }
        .pick(family, weight);
        font.web_font()
            .unwrap_or(&self.font)
            .text_metrics(text, px, weight)
    }

    fn text_width(&self, text: &str, px: f32, weight: f32, family: Option<&str>) -> f32 {
        self.widths.measure(text, px, weight, family, || {
            FontMeasurer {
                font: &self.font,
                faces: &self.faces,
            }
            .text_width(text, px, weight, family)
        })
    }

    fn unkerned_width(&self, text: &str, px: f32, weight: f32, family: Option<&str>) -> f32 {
        FontMeasurer {
            font: &self.font,
            faces: &self.faces,
        }
        .unkerned_width(text, px, weight, family)
    }

    fn normal_font_extents(
        &self,
        text: &str,
        px: f32,
        weight: f32,
        family: &str,
    ) -> Option<(f32, f32)> {
        Fonts {
            system: &self.font,
            faces: &self.faces,
        }
        .pick(Some(family), weight)
        .normal_extents(text, px)
    }

    fn line_baseline(&self, px: f32, family: Option<&str>, height: Option<f32>) -> f32 {
        FontMeasurer {
            font: &self.font,
            faces: &self.faces,
        }
        .line_baseline(px, family, height)
    }

    fn normal_descent(&self, px: f32, family: Option<&str>) -> f32 {
        FontMeasurer {
            font: &self.font,
            faces: &self.faces,
        }
        .normal_descent(px, family)
    }

    fn font_extents(&self, px: f32, family: Option<&str>) -> Option<(f32, f32)> {
        FontMeasurer {
            font: &self.font,
            faces: &self.faces,
        }
        .font_extents(px, family)
    }

    fn line_height(&self, px: f32, family: Option<&str>) -> f32 {
        FontMeasurer {
            font: &self.font,
            faces: &self.faces,
        }
        .line_height(px, family)
    }

    fn x_height(&self, px: f32, weight: f32, family: Option<&str>) -> f32 {
        Fonts {
            system: &self.font,
            faces: &self.faces,
        }
        .x_height(family, weight, &self.font, px)
    }
}

/// Hit-test a layout subtree at layout coordinates `(x, y)`, returning the DOM node of the
/// deepest box whose border box contains the point and that carries a `node`. Children are
/// searched first in reverse paint order so the deepest / topmost box wins; a box's own border box is
/// its hit area.
pub(crate) fn deepest_node_at(b: &layout::LayoutBox, x: f32, y: f32) -> Option<dom::NodeId> {
    deepest_box_at(b, x, y)?.pointer_node()
}

pub(crate) fn deepest_box_at(b: &layout::LayoutBox, x: f32, y: f32) -> Option<&layout::LayoutBox> {
    // Clips and child coordinates are expressed in this box's layout space.
    let (x, y) = if let Some(transform) = crate::painter::Affine::for_box(b) {
        transform.unmap(x, y)?
    } else {
        (x, y)
    };
    if let Some(r) = b.clip_rect() {
        if x < r.x || x >= r.x + r.width || y < r.y || y >= r.y + r.height {
            return None;
        }
    }
    let target = b.pointer_node().map(|_| b);
    // Pointer input follows the same visual clip edge as the painter.
    if b.style.has_overflow_clip() {
        let r = b.overflow_clip_geometry().0;
        let [clip_x, clip_y] = b.style.overflow_clip_axes();
        if (clip_x && (x < r.x || x >= r.x + r.width))
            || (clip_y && (y < r.y || y >= r.y + r.height))
        {
            let own = b.dimensions.border_box();
            return (x >= own.x && x < own.x + own.width && y >= own.y && y < own.y + own.height)
                .then_some(target)
                .flatten();
        }
    }
    // The painter draws later siblings on top. Hit-test that same stack from front to back,
    // matching DOM elementFromPoint and allowing an overlapping button to receive its click.
    for c in b.children.iter().rev() {
        if let Some(n) = deepest_box_at(c, x, y) {
            // Text and images inside a generated control activate that control.
            return Some(
                if matches!(
                    b.origin(),
                    Some(
                        layout::BoxOrigin::ColumnMarker(..)
                            | layout::BoxOrigin::ScrollButton(..)
                            | layout::BoxOrigin::ScrollMarker(..)
                    )
                ) {
                    b
                } else {
                    n
                },
            );
        }
        // The modal backdrop intercepts clicks outside the panel.
        if c.style
            .extras
            .as_ref()
            .is_some_and(|e| e.modal_backdrop.is_some())
        {
            return Some(c);
        }
    }
    let r = b.dimensions.border_box();
    let inside = x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height;
    if inside {
        target
    } else {
        None
    }
}

/// Translate every descendant of the first layout box for `node`, leaving the scroll container's
/// own border/padding/background fixed. Returns whether the container was found.
pub(crate) fn translate_scroll_descendants(
    b: &mut layout::LayoutBox,
    node: dom::NodeId,
    dx: f32,
    dy: f32,
) -> bool {
    if b.node == Some(node)
        || b.style
            .extras
            .as_ref()
            .is_some_and(|e| e.scroll_owner == Some(node))
    {
        if let Some((_, offset)) = b
            .style
            .extras
            .as_deref_mut()
            .and_then(|e| e.horizontal_scroll.as_mut())
        {
            *offset -= dx;
        }
        for child in &mut b.children {
            layout::translate_layout_subtree(child, dx, dy);
        }
        return true;
    }
    // A scrollport can own both block and foreground paint fragments.
    let mut changed = false;
    for child in &mut b.children {
        changed |= translate_scroll_descendants(child, node, dx, dy);
    }
    changed
}

/// Use the same ownership boundaries as the DOM collections and layout.
pub(crate) fn collect_options(doc: &dom::Document, select_id: dom::NodeId) -> Vec<dom::NodeId> {
    doc.select_options(select_id)
}

/// Collapsed text content of an `<option>` (its descendant text nodes, whitespace-collapsed) — the
/// label shown for that option in the dropdown menu.
pub(crate) fn option_text(doc: &dom::Document, opt: dom::NodeId) -> String {
    fn gather(doc: &dom::Document, id: dom::NodeId, s: &mut String) {
        for &child in &doc.get(id).children {
            if child.0 >= doc.len() {
                continue;
            }
            match &doc.get(child).data {
                dom::NodeData::Text(t) => s.push_str(t),
                dom::NodeData::Element(_) => gather(doc, child, s),
                _ => {}
            }
        }
    }
    let mut s = String::new();
    gather(doc, opt, &mut s);
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The 0-based index (into `options`) of the currently-selected `<option>`, using the same priority
/// as the layout crate's `selected_option_text`: an `<option selected>`, else the option whose
/// value matches the select's `value` attr, else the first option (index 0).
pub(crate) fn selected_option_index(
    doc: &dom::Document,
    select_id: dom::NodeId,
    options: &[dom::NodeId],
) -> usize {
    let selected = doc
        .selected_options(select_id)
        .first()
        .and_then(|id| options.iter().position(|o| o == id))
        .unwrap_or(0);
    if options
        .iter()
        .any(|&id| doc.get(id).selectedness.is_some() || doc.option_default_selected(id))
    {
        return selected;
    }
    // 2. The option whose value matches the select's `value`.
    if let dom::NodeData::Element(sel) = &doc.get(select_id).data {
        if let Some(want) = sel.attrs.get("value") {
            for (i, &opt) in options.iter().enumerate() {
                if let dom::NodeData::Element(el) = &doc.get(opt).data {
                    let val = match el.attrs.get("value") {
                        Some(v) => v.clone(),
                        None => option_text(doc, opt),
                    };
                    if &val == want {
                        return i;
                    }
                }
            }
        }
    }
    selected
}

/// Kind of observer a target belongs to.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ObsKind {
    Io,
    Ro,
}

/// One observed IntersectionObserver/ResizeObserver target (parsed from `__observedTargets()`).
pub(crate) struct ObservedTarget {
    pub(crate) kind: ObsKind,
    pub(crate) observer_id: u64,
    pub(crate) node_id: usize,
    pub(crate) margin: [f32; 4],
    pub(crate) thresholds: Vec<f32>,
}

/// Parse the `[{kind,observerId,nodeId}, ...]` JSON produced by `__observedTargets()`. Hand-rolled
/// (no serde dep): scans for the three fields per object. Returns `None` only on a malformed list.
pub(crate) fn parse_observed_targets(json: &str) -> Option<Vec<ObservedTarget>> {
    let mut out = Vec::new();
    let bytes = json.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'{' {
            i += 1;
            continue;
        }
        let end = json[i..].find('}').map(|e| i + e)?;
        let obj = &json[i..=end];
        let kind = if obj.contains("\"kind\":\"io\"") {
            ObsKind::Io
        } else if obj.contains("\"kind\":\"ro\"") {
            ObsKind::Ro
        } else {
            i = end + 1;
            continue;
        };
        let observer_id = json_number_field(obj, "observerId")? as u64;
        let node_id = json_number_field(obj, "nodeId")? as usize;
        let thresholds = obj
            .split_once(r#""thresholds":["#)
            .and_then(|(_, list)| list.split_once(']'))
            .map(|(list, _)| list.split(',').filter_map(|n| n.parse().ok()).collect())
            .unwrap_or_default();
        out.push(ObservedTarget {
            kind,
            observer_id,
            node_id,
            margin: ["mt", "mr", "mb", "ml"]
                .map(|key| json_number_field(obj, key).unwrap_or_default() as f32),
            thresholds,
        });
        i = end + 1;
    }
    Some(out)
}

/// Extract the integer value of `"field":N` from a small JSON object slice.
pub(crate) fn json_number_field(obj: &str, field: &str) -> Option<f64> {
    let needle = format!("\"{field}\":");
    let start = obj.find(&needle)? + needle.len();
    let rest = &obj[start..];
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '-' || c == '.'))
        .unwrap_or(rest.len());
    rest[..end].parse::<f64>().ok()
}

/// Map every laid-out DOM node to its border-box rect (device px). When a node appears as multiple
/// boxes, the first (outermost in document order) wins — that's the element's principal box.
/// One laid-out text run: its absolute (document-space) content rect and the (already
/// whitespace-collapsed / transformed) string the painter draws. The font size used to measure /
/// paint it is carried so advance accumulation matches exactly.
#[derive(Debug, Clone)]
pub(crate) struct TextRun {
    pub(crate) rect: layout::Rect,
    pub(crate) text: String,
    pub(crate) font_size: f32,
    pub(crate) letter_spacing: f32,
    pub(crate) word_spacing: f32,
    pub(crate) kerning: bool,
    pub(crate) font_family: Option<String>,
    pub(crate) font_weight: f32,
    /// The originating element's node id (text boxes carry their element, not the text node), for
    /// mapping a programmatic (`getSelection()`) selection's element boundaries to painted runs.
    pub(crate) node: Option<dom::NodeId>,
}

/// Walk the layout tree depth-first, collecting every `Text` run in reading (paint) order. Each
/// run carries its absolute content rect (document space). This is the ordered list selection
/// resolution and highlight painting both index into.
pub(crate) fn collect_text_runs(root: &layout::LayoutBox) -> Vec<TextRun> {
    let mut out = Vec::new();
    fn walk(b: &layout::LayoutBox, out: &mut Vec<TextRun>) {
        if let layout::BoxContent::Text(s) = &b.content {
            if !s.is_empty() {
                out.push(TextRun {
                    rect: b.dimensions.content,
                    text: s.clone(),
                    font_size: b.style.font_size,
                    letter_spacing: b.style.letter_spacing,
                    word_spacing: b.style.word_spacing,
                    kerning: b.style.kerning,
                    font_family: b.style.font_family.as_deref().map(str::to_owned),
                    font_weight: b.style.font_weight,
                    node: b.node,
                });
            }
        }
        for c in &b.children {
            walk(c, out);
        }
    }
    walk(root, &mut out);
    out
}

/// The boundaries between the characters of a run, from its left edge: one before each character
/// and one after the last. Kerning moves the boundary inside its pair, so the end of one character
/// is always the start of the next. Highlights and hit testing both use these positions.
pub(crate) fn caret_positions(
    font: &dyn GlyphRasterizer,
    text: &str,
    px: f32,
    letter_spacing: f32,
    word_spacing: f32,
) -> Vec<f32> {
    let mut pen = 0.;
    let mut positions = vec![pen];
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        pen += font.advance(ch, px) + letter_spacing;
        let spaced = word_spacing != 0. && matches!(ch, ' ' | '\u{a0}');
        if spaced {
            pen += word_spacing;
        }
        // Painting draws the words on both sides of a widened space separately.
        if let Some(&next) = chars.peek().filter(|_| !spaced) {
            pen += font.kerning(ch, next, px);
        }
        positions.push(pen);
    }
    positions
}

/// The character index within `run` nearest to document x-coordinate `x`. A point in the first half
/// of a character is before it, and one in the second half is after it.
pub(crate) fn char_index_in_run(run: &TextRun, fonts: &Fonts, x: f32) -> usize {
    let font = fonts
        .pick(run.font_family.as_deref(), run.font_weight)
        .with_kerning(run.kerning);
    let positions = caret_positions(
        &font,
        &run.text,
        run.font_size,
        run.letter_spacing,
        run.word_spacing,
    );
    positions
        .windows(2)
        .position(|edges| x - run.rect.x < (edges[0] + edges[1]) * 0.5)
        .unwrap_or(positions.len() - 1)
}

/// Resolve a DOCUMENT-space point to a text position `(run_index, char_index)` — a global linear
/// order (run first, then char). Pick the run whose vertical band (its content rect, extended a
/// little for inter-line slack) contains `p.y`; among candidate runs on that line, the one whose
/// horizontal span contains `p.x`, else the nearest. Falls back to the closest run by vertical
/// distance when the point is above/below all text.
pub(crate) fn resolve_text_position(runs: &[TextRun], fonts: &Fonts, p: Point) -> (usize, usize) {
    if runs.is_empty() {
        return (0, 0);
    }
    // Candidate runs whose vertical extent contains p.y (the "line" the point is on).
    let mut best_on_line: Option<usize> = None;
    let mut best_dx = f32::MAX;
    for (i, r) in runs.iter().enumerate() {
        let top = r.rect.y;
        let bottom = r.rect.y + r.rect.height;
        if p.y >= top && p.y < bottom {
            // Horizontal distance from the point to this run's span (0 if inside).
            let left = r.rect.x;
            let right = r.rect.x + r.rect.width;
            let dx = if p.x < left {
                left - p.x
            } else if p.x > right {
                p.x - right
            } else {
                0.0
            };
            if dx < best_dx {
                best_dx = dx;
                best_on_line = Some(i);
            }
        }
    }
    if let Some(i) = best_on_line {
        return (i, char_index_in_run(&runs[i], fonts, p.x));
    }

    // Point is on no run's line: choose the run with the smallest vertical distance, tie-broken by
    // horizontal distance, so dragging into the margin above/below still selects sensibly.
    let mut best = 0usize;
    let mut best_metric = f32::MAX;
    for (i, r) in runs.iter().enumerate() {
        let cy = r.rect.y + r.rect.height * 0.5;
        let dy = (p.y - cy).abs();
        let left = r.rect.x;
        let right = r.rect.x + r.rect.width;
        let dx = if p.x < left {
            left - p.x
        } else if p.x > right {
            p.x - right
        } else {
            0.0
        };
        let metric = dy * 1000.0 + dx; // vertical dominates; horizontal breaks ties
        if metric < best_metric {
            best_metric = metric;
            best = i;
        }
    }
    (best, char_index_in_run(&runs[best], fonts, p.x))
}

/// Maximum DOM depth serialized by [`Engine::dom_tree_json`]; deeper subtrees are truncated (their
/// children omitted) to guard against pathologically nested documents.
pub(crate) const MAX_DOM_DEPTH: usize = 512;

/// Serialize a single DOM node (and its subtree) into `out` as the JSON object documented on
/// [`Engine::dom_tree_json`]. Returns `false` (and writes nothing) when the node is an empty /
/// all-whitespace text node (or a non-rendered node kind), so callers can skip it.
pub(crate) fn serialize_dom_node(
    doc: &dom::Document,
    id: dom::NodeId,
    depth: usize,
    out: &mut String,
) -> bool {
    if id.0 >= doc.len() {
        return false;
    }
    match &doc.get(id).data {
        dom::NodeData::Text(t) => {
            let collapsed = t.split_whitespace().collect::<Vec<_>>().join(" ");
            if collapsed.is_empty() {
                return false;
            }
            out.push_str(&format!("{{\"id\":{},\"type\":\"text\",\"text\":", id.0));
            out.push_str(&json_str(&collapsed));
            out.push('}');
            true
        }
        dom::NodeData::Element(el) => {
            out.push_str(&format!("{{\"id\":{},\"type\":\"element\",\"tag\":", id.0));
            out.push_str(&json_str(&el.tag));
            out.push_str(",\"attrs\":{");
            // Deterministic attribute order (HashMap iteration is unordered).
            let mut keys: Vec<&String> = el.attrs.keys().collect();
            keys.sort();
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&json_str(k));
                out.push(':');
                out.push_str(&json_str(&el.attrs[*k]));
            }
            out.push_str("},\"children\":[");
            if depth < MAX_DOM_DEPTH {
                let mut first = true;
                for &child in &doc.get(id).children {
                    let mut child_out = String::new();
                    if serialize_dom_node(doc, child, depth + 1, &mut child_out) {
                        if !first {
                            out.push(',');
                        }
                        out.push_str(&child_out);
                        first = false;
                    }
                }
            }
            out.push_str("]}");
            true
        }
        // Document / Comment nodes aren't part of the rendered element tree we expose.
        _ => false,
    }
}

/// Bake the backing scale (device pixel ratio) into a laid-out box tree, converting it from the
/// CSS-px space layout runs in to the device-px space the rest of the engine paints and hit-tests
/// in. Multiply every absolute length — box geometry, the box-model edges, font/line/letter
/// metrics, positioned insets/margins, and the absolute paint extras (corner radius, shadow
/// offsets/blur/spread, `transform` translation) — by `s`. Values already expressed as fractions of
/// the box (gradient stops, `transform-origin`, the transform's linear part) are scale-invariant and
/// left untouched. A `scale` of 1.0 (non-Retina) is a no-op.
pub(crate) fn scale_layout_tree(b: &mut layout::LayoutBox, s: f32) {
    if s == 1.0 {
        return;
    }
    fn scale_edges(e: &mut layout::Edges, s: f32) {
        e.top *= s;
        e.right *= s;
        e.bottom *= s;
        e.left *= s;
    }
    let d = &mut b.dimensions;
    d.content.x *= s;
    d.content.y *= s;
    d.content.width *= s;
    d.content.height *= s;
    scale_edges(&mut d.padding, s);
    scale_edges(&mut d.border, s);
    scale_edges(&mut d.margin, s);

    if let Some((offset, height)) = &mut b.inline_font_box {
        *offset *= s;
        *height *= s;
    }
    b.style.font_size *= s;
    if let Some(height) = &mut b.style.normal_text_height {
        *height *= s;
    }
    b.style.letter_spacing *= s;
    b.style.word_spacing *= s;
    if let style::VerticalAlign::Raise(value) = &mut b.style.vertical_align {
        *value *= s;
    }
    if let Some(offset) = &mut b.style.underline_style.offset {
        *offset *= s;
    }
    if let Some(thickness) = &mut b.style.underline_style.thickness {
        *thickness *= s;
    }
    if let Some(lh) = b.style.line_height.as_mut() {
        *lh *= s;
    }
    if let Some(ext) = b.style.extras.as_deref_mut() {
        if let Some((width, _, offset)) = &mut ext.outline {
            *width *= s;
            *offset *= s;
        }
        ext.border_radius *= s;
        ext.corner_radii = ext.corner_radii.map(|r| r.map(|v| v * s));
        ext.backdrop_blur *= s;
        for sh in &mut ext.box_shadows {
            sh.dx *= s;
            sh.dy *= s;
            sh.blur *= s;
            sh.spread *= s;
        }
        // transform = [a, b, c, d, e, f]; e/f are the px translation (a..d are the unitless
        // linear part — scale/rotation/skew — which must not be touched).
        if let Some(t) = ext.transform.as_mut() {
            t[4] *= s;
            t[5] *= s;
        }
    }
    if let Some(insets) = b.used_insets.as_mut() {
        for v in insets.iter_mut() {
            *v *= s;
        }
    }
    if let Some(margins) = b.used_margins.as_mut() {
        for v in margins.iter_mut() {
            *v *= s;
        }
    }

    for c in &mut b.children {
        scale_layout_tree(c, s);
    }
}

pub(crate) fn collect_node_rects(
    b: &layout::LayoutBox,
    state: &LoadState,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    out: &mut HashMap<usize, layout::Rect>,
) {
    if let LoadState::Loaded { doc: Some(doc), .. } = state {
        out.extend(layout::node_rects(b, doc, styles));
    }
}

/// Collect each positioned box's CSSOM *used* inset values `[top, right, bottom, left]` (device px,
/// as stored by layout). Pushed to the JS Session so `getComputedStyle(el).top` etc. report the used
/// value when the element has a box (`crates/layout` fills `used_insets` during positioned layout).
pub(crate) fn collect_used_insets(b: &layout::LayoutBox, out: &mut HashMap<usize, [f32; 4]>) {
    if let (Some(node), Some(insets)) = (b.node, b.used_insets) {
        out.entry(node.0).or_insert(insets);
    }
    for c in &b.children {
        collect_used_insets(c, out);
    }
}

pub(crate) use layout::collect_used_geometry;

/// Standalone layout pass that produces the per-node rect table (CSS px, document-absolute) for a
/// `doc` + `styles`, WITHOUT touching `Engine` state. Used to seed the JS session's `layout_rects`
/// BEFORE its scripts run, so synchronous layout-dependent reads during page load
/// (`getBoundingClientRect`, `elementFromPoint`, `caretPositionFromPoint`, `caretRangeFromPoint`, …)
/// see real geometry rather than 0/null. The engine recomputes the authoritative layout after
/// scripts/external CSS load and re-pushes; this is the best-effort first frame using whatever
/// stylesheets/images are available at parse time. Returns
/// a snapshot in CSS pixels, or None if the font is unavailable.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_initial_rects(
    doc: &dom::Document,
    styles: &[css::Stylesheet],
    images: &PageImages,
    font: Option<&SystemFont>,
    faces: &HashMap<String, SystemFont>,
    vp_w: u32,
    vp_h: u32,
    scale: f32,
    is_dark: bool,
) -> Option<js::LayoutSnapshot> {
    let font = font?;
    style::set_viewport_metrics(vp_w as f32, vp_h as f32, scale);
    style::set_interaction_state(None, None);
    // Lay out against the LOGICAL (CSS-px) viewport, then bake the backing scale into the tree —
    // identical to the authoritative `ensure_layout` path, so the rects this seeds into the JS
    // session match what the real layout pushes (otherwise HiDPI getBoundingClientRect reads
    // would briefly see half-size boxes before the authoritative push lands).
    let vw = (vp_w as f32).max(1.0);
    let vh = (vp_h as f32).max(1.0);
    let measurer = FontMeasurer { font, faces };
    let mut intrinsic_sizes: HashMap<dom::NodeId, (f32, f32)> = images
        .iter()
        .map(|(&id, img)| (id, (img.w as f32, img.h as f32)))
        .collect();
    collect_canvas_intrinsics(doc, &mut intrinsic_sizes);
    let (mut computed, _root_scheme_dark) = style::cascade_with_root_scheme(doc, styles, is_dark);
    let vector_sizes = vector_image_sizes(images);
    let measure = |map: &HashMap<dom::NodeId, style::ComputedStyle>| {
        layout::layout_document_with_images(
            doc,
            map,
            vw,
            vh,
            &measurer,
            layout::ImageMetrics {
                sizes: &intrinsic_sizes,
                generated: &HashMap::new(),
                vector_sizes: &vector_sizes,
            },
            None,
        )
    };
    style::resolve_size_queries(doc, styles, &mut computed, |map| {
        layout::query_sizes(&measure(map), map)
    });
    let mut root = measure(&computed);
    // CSS px → device px, matching `ensure_layout`. `collect_node_rects` below then yields device px,
    // which the `inv` (1/scale) factor converts back to the CSS px the JS session stores.
    scale_layout_tree(&mut root, scale);
    let content_h = layout::document_scroll_height(&root, &computed);

    let inv = if scale > 0.0 { 1.0 / scale } else { 1.0 };
    let geometry = layout::client_rects(&root, doc, &computed, inv);
    let rect_list: Vec<(usize, f32, f32, f32, f32)> = geometry
        .bounds
        .iter()
        .map(|(&id, r)| (id, r.x, r.y, r.width, r.height))
        .collect();
    let naturals: Vec<(usize, f32, f32)> = images
        .iter()
        .map(|(&id, img)| (id.0, img.w as f32, img.h as f32))
        .collect();
    let mut insets: HashMap<usize, [f32; 4]> = HashMap::new();
    collect_used_insets(&root, &mut insets);
    let inset_list: Vec<(usize, f32, f32, f32, f32)> = insets
        .iter()
        .map(|(&id, v)| (id, v[0] * inv, v[1] * inv, v[2] * inv, v[3] * inv))
        .collect();
    let mut margins: HashMap<usize, [f32; 4]> = HashMap::new();
    let mut grid_tracks = HashMap::new();
    let mut paddings = HashMap::new();
    collect_used_geometry(&root, &mut margins, &mut grid_tracks, &mut paddings, inv);
    let margin_list: Vec<(usize, f32, f32, f32, f32)> = margins
        .iter()
        .map(|(&id, v)| (id, v[0] * inv, v[1] * inv, v[2] * inv, v[3] * inv))
        .collect();
    Some(js::LayoutSnapshot {
        image_readbacks: Default::default(),
        failed_images: Default::default(),
        linked_styles: Vec::new(),
        inline_fragments: geometry.fragments,
        flow_ends: geometry.flow_ends,
        image_requests: Vec::new(),
        rects: rect_list,
        applied_scroll: HashMap::new(),
        naturals,
        vector_sizes,
        generated_sizes: HashMap::new(),
        animation_samples: HashMap::new(),
        insets: inset_list,
        margins: margin_list,
        grid_tracks,
        paddings,
        scroll_x_css: 0.,
        doc_width_css: layout::document_scroll_width(&root, &computed) * inv,
        scroll_y_css: 0.,
        doc_height_css: content_h * inv,
        hit_regions: layout::HitRegions::from_layout(&root, inv),
    })
}

/// Collect every masked box: its node id, border-box rect (device px), and the resolved
/// [`style::MaskImage`]. Used to build per-box mask coverage bitmaps. Only boxes carrying a DOM node
/// and a `mask-image` in their paint extras qualify.
pub(crate) fn collect_mask_targets(
    b: &layout::LayoutBox,
    out: &mut Vec<(layout::BoxOrigin, layout::Rect, style::MaskImage)>,
) {
    if let Some(node) = b.origin() {
        if let Some(mask) = b.style.extras.as_deref().and_then(|e| e.mask_image.clone()) {
            out.push((node, b.dimensions.border_box(), mask));
        }
    }
    for c in &b.children {
        collect_mask_targets(c, out);
    }
}

/// Each box paints its layers together, with the first CSS image on top.
pub(crate) type BackgroundTarget = (layout::BoxOrigin, layout::Dimensions, Vec<style::BgImage>);
pub(crate) fn collect_bg_targets(b: &layout::LayoutBox, out: &mut Vec<BackgroundTarget>) {
    if let Some(node) = b.origin() {
        if let Some(bg) = b
            .style
            .extras
            .as_deref()
            .filter(|e| !e.background_images.is_empty())
        {
            out.push((node, b.dimensions, bg.background_images.clone()));
        }
    }
    for c in &b.children {
        collect_bg_targets(c, out);
    }
}

// A secure page already has an HTTPS endpoint for its own origin. Upgrade
// legacy background URLs before the network cache lookup and redirect handling.
pub(crate) fn background_request_url(base: &str, url: &str) -> Option<String> {
    let abs = resolve_url(base, url)?;
    if let Some(rest) = abs.strip_prefix("http://") {
        let page = wurl::Url::parse(base).ok()?;
        if page.scheme() == "https" {
            let secure = wurl::Url::parse(&format!("https://{rest}")).ok()?;
            if secure.origin() == page.origin() {
                return Some(secure.href());
            }
        }
    }
    Some(abs)
}

#[test]
fn secure_backgrounds_upgrade_only_matching_origins() {
    let page = "https://example.org/docs/";
    for (url, expected) in [
        (
            "http://example.org//tile.png?q=1",
            "https://example.org//tile.png?q=1",
        ),
        (
            "http://example.org:8080/tile.png",
            "http://example.org:8080/tile.png",
        ),
        (
            "http://example.org.other/tile.png",
            "http://example.org.other/tile.png",
        ),
        ("tile.png", "https://example.org/docs/tile.png"),
    ] {
        assert_eq!(background_request_url(page, url).as_deref(), Some(expected));
    }
    assert_eq!(
        background_request_url("http://example.org/", "tile.png").as_deref(),
        Some("http://example.org/tile.png")
    );
}

/// Generated content needs its natural size before line breaking. Keep each
/// pseudo and marker distinct from the element's own replaced image.
pub(crate) fn load_generated_images(
    doc: &dom::Document,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    base: &str,
    font: Option<&SystemFont>,
    cache: &RasterCache,
    sources: &mut HashMap<String, ImageSource>,
) -> GeneratedImages {
    use layout::BoxOrigin;
    let mut requests = HashMap::<String, Vec<BoxOrigin>>::new();
    for (&id, cs) in styles {
        if cs.display_none {
            continue;
        }
        let replacement = cs.content_image_url();
        let before = cs.before.as_deref().filter(|s| !s.display_none);
        let after = cs.after.as_deref().filter(|s| !s.display_none);
        let marker = if cs.is_list_item() {
            cs.list_style_image_url()
        } else {
            None
        };
        if replacement.is_none() && before.is_none() && after.is_none() && marker.is_none() {
            continue;
        }
        let mut parent = doc.get(id).parent;
        while let Some(p) = parent {
            if styles.get(&p).is_some_and(|s| s.display_none) {
                break;
            }
            parent = doc.get(p).parent;
        }
        if parent.is_some() {
            continue;
        }
        if let Some(url) = replacement {
            requests
                .entry(url)
                .or_default()
                .push(BoxOrigin::Element(id));
        }
        for (pseudo, is_before) in [(before, true), (after, false)] {
            let Some(pseudo) = pseudo else { continue };
            let origin = |index| {
                if is_before {
                    BoxOrigin::BeforeImage(id, index)
                } else {
                    BoxOrigin::AfterImage(id, index)
                }
            };
            if pseudo.generated_images.is_empty() {
                if let Some(url) = pseudo.content_image_url() {
                    requests.entry(url).or_default().push(origin(0));
                }
            } else {
                for (index, (_, url)) in pseudo.generated_images.iter().enumerate() {
                    requests.entry(url.clone()).or_default().push(origin(index));
                }
            }
        }
        if let Some(url) = marker {
            requests.entry(url).or_default().push(BoxOrigin::Marker(id));
        }
    }
    let missing = requests
        .keys()
        .filter(|url| !sources.contains_key(*url))
        .collect::<Vec<_>>();
    load_bg_sources(&missing, base, font, sources, cache);
    let mut images = GeneratedImages::new();
    for (url, origins) in requests {
        if let Some(source) = sources.get(&url) {
            for origin in origins {
                images.insert(origin, (url.clone(), source.bitmap.clone()));
            }
        }
    }
    images
}

/// Overlap independent network reads, keeping at most one image batch in
/// flight. Workers decode rasters while the caller handles font-dependent SVG.
pub(crate) fn load_bg_sources(
    missing: &[&String],
    base: &str,
    font: Option<&SystemFont>,
    sources: &mut HashMap<String, ImageSource>,
    cache: &RasterCache,
) {
    let mut requests = Vec::new();
    for &url in missing {
        if url.trim().starts_with("data:") || missing.len() == 1 {
            if let Some(image) = load_bg_source(url, base, font, cache) {
                sources.insert(url.clone(), image);
            }
        } else if let Some(abs) = background_request_url(base, url.trim()) {
            requests.push((url, abs));
        }
    }
    for batch in requests.chunks(MAX_CONCURRENT_IMAGE_FETCHES) {
        std::thread::scope(|scope| {
            let pending: Vec<_> = batch
                .iter()
                .map(|&(url, ref abs)| {
                    let observer = net::NetworkObserver::current();
                    let request = scope.spawn(move || {
                        let _guard = observer.enter();
                        BackgroundDownload::fetch(abs, cache)
                    });
                    (url, request)
                })
                .collect();
            for (url, request) in pending {
                if let Ok(Some(download)) = request.join() {
                    if let Some(image) = download.finish(font) {
                        sources.insert(url.clone(), image);
                    }
                }
            }
        });
    }
}

pub(crate) fn load_mask_sources(
    missing: &[&String],
    base: &str,
    sources: &mut HashMap<String, MaskSource>,
) {
    let mut network = Vec::new();
    for &url in missing {
        if url.trim().starts_with("data:") {
            if let Some(source) = load_mask_source(url, base) {
                sources.insert(url.clone(), source);
            }
        } else {
            network.push(url);
        }
    }
    for batch in network.chunks(MAX_CONCURRENT_IMAGE_FETCHES) {
        std::thread::scope(|scope| {
            // Keep one fetch on the caller, including the single-icon case.
            let (&first, rest) = batch.split_first().unwrap();
            let pending: Vec<_> = rest
                .iter()
                .map(|&url| {
                    let observer = net::NetworkObserver::current();
                    (
                        url,
                        scope.spawn(move || {
                            let _guard = observer.enter();
                            load_mask_source(url, base)
                        }),
                    )
                })
                .collect();
            if let Some(source) = load_mask_source(first, base) {
                sources.insert(first.clone(), source);
            }
            for (url, job) in pending {
                if let Ok(Some(source)) = job.join() {
                    sources.insert(url.clone(), source);
                }
            }
        });
    }
}

#[test]
fn mask_requests_overlap_before_either_response() {
    check_image_overlap(Some("<!doctype html><div style='mask-image:url(a.svg)'>A</div><div style='mask-image:url(b.svg)'>B</div>"));
}

#[test]
fn background_requests_overlap_before_either_response() {
    check_image_overlap(None);
}

#[test]
fn static_preview_overlaps_background_and_parser_image_requests() {
    check_image_overlap(Some(
        "<!doctype html><body style='background-image:url(a.svg)'>Hello<img src=b.svg>",
    ));
}

#[test]
fn fallback_preview_overlaps_background_and_web_font_requests() {
    check_image_overlap(Some(
        "<!doctype html><style>@font-face{font-family:Example;src:url(b.svg)}body{font-family:Example;background-image:url(a.svg)}</style><body>Hello",
    ));
}

#[test]
fn script_images_overlap_a_pending_parser_image() {
    check_image_overlap(Some(
        "<!doctype html><body><img src=a.svg><script>document.body.insertAdjacentHTML('beforeend', '<img src=b.svg><img src=b.svg>')</script>",
    ));
}

#[cfg(test)]
fn check_image_overlap(page: Option<&'static str>) {
    use std::io::{BufRead, BufReader, Write};
    use std::time::{Duration, Instant};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let start = Instant::now();
        let mut clients = Vec::new();
        let mut served_page = false;
        let mut paths = Vec::new();
        while clients.len() < 2 && start.elapsed() < Duration::from_secs(5) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut reader = BufReader::new(&mut stream);
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let path = line.split_whitespace().nth(1).unwrap().to_owned();
                    line.clear();
                    while reader.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                        line.clear();
                    }
                    if let Some(body) = page.filter(|_| !served_page) {
                        served_page = true;
                        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                    } else {
                        paths.push(path);
                        clients.push(stream);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(e) => panic!("{e}"),
            }
        }
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2"/></svg>"#;
        assert_eq!(
            clients.len(),
            2,
            "both images must be requested before either response"
        );
        paths.sort();
        assert_eq!(paths, ["/a.svg", "/b.svg"]);
        for mut client in clients {
            write!(client,"HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{svg}",svg.len()).unwrap();
        }
    });
    if let Some(markup) = page {
        let mut engine = Engine::new();
        engine.set_viewport(160, 100, 1.);
        assert_eq!(engine.load_page(&base, |_| {}), 0);
        if markup.contains("mask-image") {
            engine.render();
            assert_eq!(engine.mask_sources.len(), 2);
            server.join().unwrap();
            return;
        }
        server.join().unwrap();
        if markup.contains("<script>") {
            let LoadState::Loaded { images, .. } = &engine.state else {
                panic!("expected loaded page")
            };
            assert_eq!(images.len(), 3);
        } else {
            assert_eq!(engine.bg_sources.len(), 1);
            assert!(engine.canvas_bg.is_some());
        }
        return;
    }
    let mut images = HashMap::new();
    load_bg_sources(
        &[&"a.svg".to_owned(), &"b.svg".to_owned()],
        &base,
        None,
        &mut images,
        &RasterCache::default(),
    );
    server.join().unwrap();
    assert_eq!(images.len(), 2);
}

/// Fetch + decode a `background-image` source `url` (resolved against `base`) into a decoded RGBA
/// image at natural size. Handles `data:` URLs and http(s); SVG is rasterized at its intrinsic size
/// with its unrounded intrinsic ratio retained for sizing. Returns `None` on fetch/decode failure.
pub(crate) fn load_bg_source(
    url: &str,
    base: &str,
    font: Option<&SystemFont>,
    cache: &RasterCache,
) -> Option<ImageSource> {
    let url = url.trim();
    if url.starts_with("data:") {
        let bytes = decode_data_url(url)?;
        return decode_image_source_with_font(&bytes, "", url, font);
    }
    let abs = background_request_url(base, url)?;
    BackgroundDownload::fetch(&abs, cache)?.finish(font)
}

/// Resolve a [`style::BgLen`] against a box extent (px) and the image's natural extent. `auto`
/// returns `None` (the caller derives it from the other axis / natural size).
pub(crate) fn resolve_bg_len(l: style::BgLen, box_extent: f32) -> Option<f32> {
    match l {
        style::BgLen::Auto => None,
        style::BgLen::Px(v) => Some(v),
        style::BgLen::Pct(f) => Some(box_extent * f),
        style::BgLen::Calc(f, px) => Some(box_extent * f + px),
    }
}

/// Choose the constrained axis first so even extreme ratios never require
/// allocating a bitmap at the concrete object size.
pub(crate) fn fit_size(ratio: Option<f32>, bw: f32, bh: f32, fit: style::BgSize) -> (f32, f32) {
    let Some(ratio) = ratio.filter(|r| r.is_finite() && *r > 0.) else {
        return (bw, bh);
    };
    if (bw >= bh * ratio) == matches!(fit, style::BgSize::Cover) {
        (bw, bw / ratio)
    } else {
        (bh * ratio, bh)
    }
}

/// The rendered tile size (px) for a background image in a `box_w`×`box_h` box, per `background-size`.
pub(crate) fn bg_tile_size(
    src: &ImageSource,
    box_w: u32,
    box_h: u32,
    size: style::BgSize,
) -> (f32, f32) {
    let (bw, bh) = (box_w as f32, box_h as f32);
    let dimensions = match size {
        style::BgSize::Auto => (None, None),
        style::BgSize::Cover | style::BgSize::Contain => return fit_size(src.ratio, bw, bh, size),
        style::BgSize::Exact(x, y) => (resolve_bg_len(x, bw), resolve_bg_len(y, bh)),
        style::BgSize::Calculated(expr) => expr.resolve(bw, bh),
    };
    // The decoded bitmap can be rounded or capped independently on each
    // axis. Auto sizing follows the source's intrinsic aspect ratio.
    let ratio = src.ratio.filter(|r| r.is_finite() && *r > 0.);
    let (nw, nh) = src.natural_size;
    match dimensions {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, ratio.map_or_else(|| nh.unwrap_or(bh), |r| w / r)),
        (None, Some(h)) => (ratio.map_or_else(|| nw.unwrap_or(bw), |r| h * r), h),
        // With two auto axes, prefer the natural size. A viewBox alone
        // supplies only a ratio. Missing axes without a ratio stretch.
        (None, None) => match (nw, nh, ratio) {
            (Some(w), None, Some(r)) => (w, w / r),
            (None, Some(h), Some(r)) => (h * r, h),
            (None, None, Some(_)) => fit_size(ratio, bw, bh, style::BgSize::Contain),
            _ => (nw.unwrap_or(bw), nh.unwrap_or(bh)),
        },
    }
}

/// The placement offset (px) of the image's top-left within the box for one axis: a percentage
/// aligns the image's f-point to the box's f-point (`(box - tile) * f`); a length is a direct offset
/// (negative shifts up/left — how CSS sprites reveal a cell).
pub(crate) fn bg_offset(pos: style::BgLen, box_extent: f32, tile: f32) -> f32 {
    match pos {
        style::BgLen::Pct(f) => (box_extent - tile) * f,
        style::BgLen::Calc(f, px) => (box_extent - tile) * f + px,
        style::BgLen::Px(v) => v,
        style::BgLen::Auto => 0.0,
    }
}

/// Draw back to front into one straight-alpha bitmap. A failed fetch
/// leaves the layers above and below it intact.
pub(crate) fn compose_layers(
    sources: &HashMap<String, ImageSource>,
    w: u32,
    h: u32,
    border: impl Fn(&style::BgImage) -> layout::Edges,
    layers: &[style::BgImage],
) -> Option<DecodedImage> {
    let mut available = layers
        .iter()
        .rev()
        .filter_map(|layer| Some((sources.get(&layer.url)?, layer)));
    let (source, back) = available.next()?;
    let mut result = compose_background(source, w, h, border(back), back);
    for (source, layer) in available {
        paint_background_layer(&mut result, source, border(layer), layer);
    }
    Some(result)
}

fn composite_pixel(dst: &mut [u8], src: &[u8], lighten: bool) {
    if src[3] == 0 {
        return;
    }
    if dst[3] == 0 || (src[3] == 255 && !lighten) {
        dst.copy_from_slice(src);
        return;
    }
    let sa = src[3] as u32;
    let da = dst[3] as u32;
    let a = sa * 255 + da * (255 - sa);
    for i in 0..3 {
        let s = src[i] as u32;
        let d = dst[i] as u32;
        let blend = if lighten { s.max(d) } else { s };
        let color = s * sa * (255 - da) + blend * sa * da + d * da * (255 - sa);
        dst[i] = ((color + a / 2) / a) as u8;
    }
    dst[3] = ((a + 127) / 255) as u8;
}

/// Compose a `box_w`×`box_h` RGBA bitmap with `src` placed per `background-size`/`-repeat`/
/// `-position`. Pixels outside the placed/tiled image stay transparent (so the box's background
/// color shows through when the painter blits this source-over).
pub(crate) fn compose_background(
    source: &ImageSource,
    box_w: u32,
    box_h: u32,
    border: layout::Edges,
    bg: &style::BgImage,
) -> DecodedImage {
    let w = box_w.clamp(1, 8192);
    let h = box_h.clamp(1, 8192);
    let mut image = DecodedImage {
        half: Default::default(),
        vector_size: None,
        svg_bytes: None,
        animation: None,
        rgba: vec![0; w as usize * h as usize * 4],
        w,
        h,
    };
    paint_background_layer(&mut image, source, border, bg);
    image
}

/// Four fractional bits per axis keep the four weights summing to 256.
#[derive(Clone, Copy)]
struct Sample {
    lo: u32,
    hi: u32,
    fraction: u32,
}

impl Sample {
    fn new(offset: f32, scale: f32, extent: u32, filter: bool) -> Self {
        if !filter {
            let lo = ((offset * scale) as u32).min(extent - 1);
            return Self {
                lo,
                hi: lo,
                fraction: 0,
            };
        }
        // Map destination pixel centers to source pixel centers. Extend the
        // edge texel when a sample straddles the boundary of the image.
        let pos = ((offset + 0.5) * scale - 0.5).clamp(0., (extent - 1) as f32);
        let lo = pos as u32;
        Self {
            lo,
            hi: (lo + 1).min(extent - 1),
            fraction: (pos.fract() * 16.) as u32,
        }
    }
}

fn filtered_pixel(src: &DecodedImage, x: Sample, y: Sample) -> [u8; 4] {
    let (u, v) = (x.fraction, y.fraction);
    let mut sum = [0u32; 4];
    for (col, row, weight) in [
        (x.lo, y.lo, (16 - u) * (16 - v)),
        (x.hi, y.lo, u * (16 - v)),
        (x.lo, y.hi, (16 - u) * v),
        (x.hi, y.hi, u * v),
    ] {
        let i = ((row * src.w + col) * 4) as usize;
        let pixel = &src.rgba[i..i + 4];
        // Filter in premultiplied RGBA8, including the quantization of
        // translucent source pixels before interpolation.
        let a = u32::from(pixel[3]);
        for c in 0..3 {
            sum[c] += weight * ((a * u32::from(pixel[c]) + 127) / 255);
        }
        sum[3] += weight * a;
    }
    let alpha = sum[3] / 256;
    if alpha == 0 {
        return [0; 4];
    }
    // The straight-alpha compositor truncates after multiplying by alpha.
    // Round up here to preserve the filtered premultiplied channel.
    let channel = |c: usize| ((sum[c] / 256) * 255).div_ceil(alpha) as u8;
    [channel(0), channel(1), channel(2), alpha as u8]
}

impl DecodedImage {
    // Select the largest power-of-two reduction that leaves at least one
    // source texel per destination pixel along both axes. Only immutable
    // rasters share the reduction chain across paints.
    fn mip_for(&self, width: f32, height: f32) -> &Self {
        if self.animation.is_some() || self.svg_bytes.is_some() || width <= 0. || height <= 0. {
            return self;
        }
        let mut image = self;
        while image.w >= 2
            && image.h >= 2
            && (image.w / 2) as f32 >= width
            && (image.h / 2) as f32 >= height
        {
            image = image
                .half
                .get_or_init(|| std::sync::Arc::new(image.reduce_half()));
        }
        image
    }

    fn reduce_half(&self) -> Self {
        let (w, h) = (self.w / 2, self.h / 2);
        let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
        // Odd dimensions use an overlapping 1:2:1 kernel to include both
        // edge texels without shifting the center of the image.
        let kernel = |n: u32| -> &[u32] {
            if n.is_multiple_of(2) {
                &[1, 1]
            } else {
                &[1, 2, 1]
            }
        };
        let (kx, ky) = (kernel(self.w), kernel(self.h));
        let weight = kx.iter().sum::<u32>() * ky.iter().sum::<u32>();
        let stride = self.w as usize * 4;
        for y in 0..h as usize {
            for x in 0..w as usize {
                let offset = y * 2 * stride + x * 8;
                let mut sum = [0u32; 4];
                for (j, &wy) in ky.iter().enumerate() {
                    for (i, &wx) in kx.iter().enumerate() {
                        let pos = offset + j * stride + i * 4;
                        let alpha = u32::from(self.rgba[pos + 3]) * wx * wy;
                        for (acc, &channel) in sum[..3].iter_mut().zip(&self.rgba[pos..pos + 3]) {
                            *acc += alpha * u32::from(channel);
                        }
                        sum[3] += alpha;
                    }
                }
                for c in &sum[..3] {
                    rgba.push((c / sum[3].max(1)) as u8);
                }
                rgba.push((sum[3] / weight) as u8);
            }
        }
        Self {
            w,
            h,
            rgba,
            half: Default::default(),
            animation: None,
            svg_bytes: None,
            vector_size: None,
        }
    }
}

/// Filter only the visible part of the destination. The full-size target may
/// be a sprite sheet or extend well beyond the viewport with object-fit:cover.
pub(crate) fn scaled_pixels(
    src: &DecodedImage,
    target: Rect,
    bounds: Rect,
    visible: Rect,
) -> Vec<u8> {
    if visible.w <= 0 || visible.h <= 0 {
        return Vec::new();
    }
    let src = src.mip_for(target.w as f32, target.h as f32);
    let scale_x = src.w as f32 / target.w as f32;
    let scale_y = src.h as f32 / target.h as f32;
    // A cover crop defines a source subrectangle. Extend its edge texels
    // during filtering, independently of later viewport and ancestor clips.
    let crop = |start: i32, length: i32, origin: i32, scale: f32, extent: u32| {
        let lo = (((start - origin) as f32 * scale).floor() as u32).min(extent - 1);
        let end = ((start + length - origin) as f32 * scale).ceil() as u32;
        let hi = end.saturating_sub(1).clamp(lo, extent - 1);
        move |pos: i32| {
            let mut sample = Sample::new((pos - origin) as f32, scale, extent, true);
            sample.lo = sample.lo.clamp(lo, hi);
            sample.hi = sample.hi.clamp(lo, hi);
            sample
        }
    };
    let horizontal = crop(bounds.x, bounds.w, target.x, scale_x, src.w);
    let vertical = crop(bounds.y, bounds.h, target.y, scale_y, src.h);
    let columns: Vec<_> = (visible.x..visible.x + visible.w).map(horizontal).collect();
    let mut pixels = Vec::with_capacity(visible.w as usize * visible.h as usize * 4);
    for y in visible.y..visible.y + visible.h {
        let sy = vertical(y);
        for &sx in &columns {
            pixels.extend_from_slice(&filtered_pixel(src, sx, sy));
        }
    }
    pixels
}

fn paint_background_layer(
    image: &mut DecodedImage,
    source: &ImageSource,
    border: layout::Edges,
    bg: &style::BgImage,
) {
    let (box_w, box_h) = (image.w, image.h);
    let out = &mut image.rgba;
    let src = &source.bitmap;
    if src.w == 0 || src.h == 0 {
        return;
    }
    // The bitmap covers the border box, but default background-origin
    // resolves size and position against the padding box.
    let width = (box_w as f32 - border.left - border.right).round().max(0.) as u32;
    let height = (box_h as f32 - border.top - border.bottom).round().max(0.) as u32;
    let (tw, th) = bg_tile_size(source, width, height, bg.size.clone());
    if tw < 1.0 || th < 1.0 {
        return;
    }
    let (off_x, off_y) = (
        border.left + bg_offset(bg.position.0, width as f32, tw),
        border.top + bg_offset(bg.position.1, height as f32, th),
    );
    let (rep_x, rep_y) = match bg.repeat {
        style::BgRepeat::Repeat => (true, true),
        style::BgRepeat::RepeatX => (true, false),
        style::BgRepeat::RepeatY => (false, true),
        style::BgRepeat::NoRepeat => (false, false),
    };
    // A large, non-repeating SVG need not be stretched from its thumbnail.
    // Render the visible intersection in strips so temporary surfaces
    // never require more pixels than the bounded image sample.
    if let Some(vector) = source.vector.as_ref().filter(|_| {
        !rep_x
            && !rep_y
            && (tw > src.w as f32 || th > src.h as f32)
            && tw.is_finite()
            && th.is_finite()
    }) {
        let x = off_x.ceil().max(0.) as u32;
        let y = off_y.ceil().max(0.) as u32;
        let w = box_w.min((off_x + tw).ceil() as u32).saturating_sub(x);
        let h = box_h.min((off_y + th).ceil() as u32).saturating_sub(y);
        if w == 0 || h == 0 {
            return;
        }
        let strip_w = w.min(svg::MAX_DIM);
        let strip_h = (resources::SVG_SAMPLE_EDGE.pow(2) / strip_w).min(svg::MAX_DIM);
        for dy in (0..h).step_by(strip_h as usize) {
            for dx in (0..w).step_by(strip_w as usize) {
                let left = x + dx;
                let top = y + dy;
                let region = svg::RasterRegion {
                    size: (strip_w.min(w - dx), strip_h.min(h - dy)),
                    viewport: (tw, th),
                    offset: (off_x - left as f32, off_y - top as f32),
                };
                let crop = svg::rasterize_region(
                    &vector.doc,
                    vector.root,
                    region,
                    vector.font.as_ref(),
                    None,
                );
                for (row, pixels) in crop.rgba.chunks_exact(crop.w as usize * 4).enumerate() {
                    let start = ((top as usize + row) * box_w as usize + left as usize) * 4;
                    for (dst, src) in out[start..]
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(pixels.as_chunks::<4>().0)
                    {
                        composite_pixel(dst, src, bg.lighten);
                    }
                }
            }
        }
        return;
    }
    // Compute scale once. At natural size the ratio must be exactly one,
    // otherwise dividing before multiplying can sample the preceding row.
    let src = if source.is_svg {
        src.as_ref()
    } else {
        src.mip_for(tw, th)
    };
    // For proportional raster sizing use the constrained axis directly.
    // Dividing by the rounded tile extent on the other axis can drop a
    // sample by a full filter step. Odd-sized mip levels have their own ratio.
    let (scale_x, scale_y) = if !source.is_svg
        && std::ptr::eq(src, source.bitmap.as_ref())
        && matches!(bg.size, style::BgSize::Cover | style::BgSize::Contain)
    {
        let scale = if th == height as f32 {
            src.h as f32 / th
        } else {
            src.w as f32 / tw
        };
        (scale, scale)
    } else {
        (src.w as f32 / tw, src.h as f32 / th)
    };
    let filter = !source.is_svg && (scale_x != 1. || scale_y != 1.);
    // Horizontal sampling is identical on every row. Clip and wrap once.
    let mut columns = Vec::with_capacity(box_w as usize);
    for ox in 0..box_w {
        let mut tx = ox as f32 - off_x;
        if rep_x {
            tx = tx.rem_euclid(tw);
        } else if tx < 0.0 || tx >= tw {
            continue;
        }
        let sx = Sample::new(tx, scale_x, src.w, filter);
        columns.push((ox, sx));
    }
    for oy in 0..box_h {
        // Tile-local y for this row (wrapped when repeating; skipped when outside a non-repeated tile).
        let mut ty = oy as f32 - off_y;
        if rep_y {
            ty = ty.rem_euclid(th);
        } else if ty < 0.0 || ty >= th {
            continue;
        }
        let sy = Sample::new(ty, scale_y, src.h, filter);
        for &(ox, sx) in &columns {
            let di = ((oy * box_w + ox) * 4) as usize;
            let sample;
            let pixel = if filter {
                sample = filtered_pixel(src, sx, sy);
                &sample[..]
            } else {
                let si = ((sy.lo * src.w + sx.lo) * 4) as usize;
                &src.rgba[si..si + 4]
            };
            composite_pixel(&mut out[di..di + 4], pixel, bg.lighten);
        }
    }
}

/// Fetch + decode a `mask-image` source `url` (resolved against `base`) into a [`MaskSource`].
/// Handles `data:` URLs (percent-encoded or base64; SVG kept as text, raster decoded) and
/// same-origin/absolute http(s) urls (fetched like an `<img>`). SVG payloads are recognized by a
/// `image/svg` media type or by sniffing `<svg` markup. Returns `None` on fetch/decode failure.
pub(crate) fn load_mask_source(url: &str, base: &str) -> Option<MaskSource> {
    let url = url.trim();
    if let Some(rest) = url.strip_prefix("data:") {
        // Split the `data:` URL into media type + payload to decide SVG-vs-raster up front.
        let comma = rest.find(',')?;
        let meta = &rest[..comma].to_ascii_lowercase();
        let bytes = decode_data_url(url)?;
        if meta.contains("image/svg") {
            return Some(MaskSource::Svg(
                String::from_utf8_lossy(&bytes).into_owned(),
            ));
        }
        // No explicit svg type: sniff the decoded bytes for `<svg`.
        if sniff_svg(&bytes) {
            return Some(MaskSource::Svg(
                String::from_utf8_lossy(&bytes).into_owned(),
            ));
        }
        return decode_image(&bytes).map(MaskSource::Raster);
    }
    // Network / same-origin: resolve and fetch.
    let abs = resolve_url(base, url)?;
    let resp = net::fetch(&abs).ok()?;
    if abs.to_ascii_lowercase().ends_with(".svg") || sniff_svg(&resp.body) {
        return Some(MaskSource::Svg(
            String::from_utf8_lossy(&resp.body).into_owned(),
        ));
    }
    decode_image(&resp.body).map(MaskSource::Raster)
}

/// Cheap heuristic: does this byte slice look like SVG markup? (Looks for `<svg` near the start,
/// skipping a leading XML declaration / whitespace.)
pub(crate) fn sniff_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(512)];
    let s = String::from_utf8_lossy(head).to_ascii_lowercase();
    s.contains("<svg")
}

/// Rasterize a [`MaskSource`] to an `out_w × out_h` coverage bitmap (RGBA, but only the ALPHA
/// channel is meaningful — it's the mask coverage). `size` picks the fit: `Stretch` fills the box
/// exactly; `Contain`/`Cover` preserve aspect ratio (the engine's SVG rasterizer already does a
/// contain-style `xMidYMid meet` fit, so for SVG we rasterize straight at the box size; for raster
/// masks we fit the source rect and centre it).
pub(crate) fn rasterize_mask_coverage(
    src: &MaskSource,
    out_w: u32,
    out_h: u32,
    size: style::MaskSize,
    font: Option<&SystemFont>,
) -> DecodedImage {
    let out_w = out_w.clamp(1, 4096);
    let out_h = out_h.clamp(1, 4096);
    match src {
        MaskSource::Svg(text) => {
            // Parse the SVG markup into a DOM (the same parser inline <svg> uses) and rasterize its
            // <svg> subtree at the box size. The rasterizer's viewBox fit is xMidYMid-meet (contain),
            // matching the common `mask: ... / contain`. (`stretch`/`cover` differences in aspect are
            // simplified to this contain fit — documented.)
            let doc = html::parse(text);
            let svg_id = (0..doc.len()).map(dom::NodeId).find(|&id| {
                matches!(&doc.get(id).data,
                    dom::NodeData::Element(e) if e.tag.eq_ignore_ascii_case("svg"))
            });
            match svg_id {
                Some(id) => svg::rasterize_svg(&doc, id, out_w, out_h, font, None),
                None => DecodedImage {
                    half: Default::default(),
                    vector_size: None,
                    svg_bytes: None,
                    animation: None,
                    rgba: vec![0; (out_w * out_h * 4) as usize],
                    w: out_w,
                    h: out_h,
                },
            }
        }
        MaskSource::Raster(img) => {
            // Fit the decoded raster into the box and sample its alpha into the coverage buffer.
            let mut rgba = vec![0u8; (out_w * out_h * 4) as usize];
            if img.w == 0 || img.h == 0 {
                return DecodedImage {
                    half: Default::default(),
                    vector_size: None,
                    svg_bytes: None,
                    animation: None,
                    rgba,
                    w: out_w,
                    h: out_h,
                };
            }
            // Destination sub-rect (device px) the mask occupies, per the size keyword.
            let (dx, dy, dw, dh) = match size {
                style::MaskSize::Stretch => (0.0, 0.0, out_w as f32, out_h as f32),
                style::MaskSize::Contain | style::MaskSize::Cover => {
                    let sx = out_w as f32 / img.w as f32;
                    let sy = out_h as f32 / img.h as f32;
                    let s = if matches!(size, style::MaskSize::Cover) {
                        sx.max(sy)
                    } else {
                        sx.min(sy)
                    };
                    let dw = img.w as f32 * s;
                    let dh = img.h as f32 * s;
                    ((out_w as f32 - dw) / 2.0, (out_h as f32 - dh) / 2.0, dw, dh)
                }
            };
            for y in 0..out_h {
                for x in 0..out_w {
                    let fx = x as f32 - dx;
                    let fy = y as f32 - dy;
                    if fx < 0.0 || fy < 0.0 || fx >= dw || fy >= dh {
                        continue; // outside the fitted mask → coverage 0 (already zeroed)
                    }
                    let sx = ((fx / dw) * img.w as f32) as u32;
                    let sy = ((fy / dh) * img.h as f32) as u32;
                    let sx = sx.min(img.w - 1);
                    let sy = sy.min(img.h - 1);
                    let si = ((sy * img.w + sx) * 4) as usize;
                    let a = img.rgba.get(si + 3).copied().unwrap_or(0);
                    let di = ((y * out_w + x) * 4) as usize;
                    rgba[di + 3] = a;
                }
            }
            DecodedImage {
                half: Default::default(),
                vector_size: None,
                svg_bytes: None,
                animation: None,
                rgba,
                w: out_w,
                h: out_h,
            }
        }
    }
}

/// Paint a solid color `c` into the box's border box, modulated by a mask coverage bitmap `cov`
/// (whose ALPHA channel is the coverage). Each destination pixel's alpha = `c.a * cov_alpha`, so
/// the result is the background color in the shape of the mask. Axis-aligned only (the common case);
/// under a non-axis-aligned transform we fall back to the device bounding box (an approximation).
pub(crate) fn paint_masked_bg(
    fb: &mut Framebuffer,
    xf: &Affine,
    border: layout::Rect,
    cov: &DecodedImage,
    c: Color,
    axis: bool,
) {
    if cov.w == 0 || cov.h == 0 {
        return;
    }
    // Device-space destination rect of the border box.
    let dst = if axis {
        xf_rect(xf, border.x, border.y, border.width, border.height)
    } else {
        // Bounding box of the four mapped corners.
        let p = [
            xf.apply(border.x, border.y),
            xf.apply(border.x + border.width, border.y),
            xf.apply(border.x, border.y + border.height),
            xf.apply(border.x + border.width, border.y + border.height),
        ];
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for (px, py) in p {
            x0 = x0.min(px);
            y0 = y0.min(py);
            x1 = x1.max(px);
            y1 = y1.max(py);
        }
        Rect {
            x: x0.round() as i32,
            y: y0.round() as i32,
            w: (x1 - x0).round() as i32,
            h: (y1 - y0).round() as i32,
        }
    };
    if dst.w <= 0 || dst.h <= 0 {
        return;
    }
    // Sample the coverage bitmap (nearest-neighbour) across the destination rect and blend the
    // color with the modulated alpha at each pixel.
    for oy in 0..dst.h {
        let sy = ((oy as i64 * cov.h as i64) / dst.h as i64).clamp(0, cov.h as i64 - 1) as u32;
        for ox in 0..dst.w {
            let sx = ((ox as i64 * cov.w as i64) / dst.w as i64).clamp(0, cov.w as i64 - 1) as u32;
            let si = ((sy * cov.w + sx) * 4) as usize;
            let cova = cov.rgba.get(si + 3).copied().unwrap_or(0);
            if cova == 0 {
                continue;
            }
            fb.blend_coverage(dst.x + ox, dst.y + oy, cova, c);
        }
    }
}

/// Like [`collect_node_rects`] but records each replaced-image box's **content** rect (device px) —
/// used to rasterize each inline `<svg>` at its exact on-screen size for crisp output.
pub(crate) fn collect_content_rects(b: &layout::LayoutBox, out: &mut HashMap<usize, layout::Rect>) {
    if let (Some(node), layout::BoxContent::Image(_)) = (b.node, &b.content) {
        out.entry(node.0).or_insert(b.dimensions.content);
    }
    for c in &b.children {
        collect_content_rects(c, out);
    }
}

/// Seed `out` with the intrinsic size of every `<canvas>` element: its `width`/`height` attributes,
/// or the spec default 300×150 when absent. Layout treats `<canvas>` as a replaced element and uses
/// this (the same way an `<img>`'s decoded size is used) for aspect-ratio-preserving sizing.
pub(crate) fn collect_canvas_intrinsics(
    doc: &dom::Document,
    out: &mut HashMap<dom::NodeId, (f32, f32)>,
) {
    for i in 0..doc.len() {
        let id = dom::NodeId(i);
        if let dom::NodeData::Element(e) = &doc.get(id).data {
            if e.tag.eq_ignore_ascii_case("canvas") {
                let w = e
                    .attrs
                    .get("width")
                    .and_then(|v| v.trim().parse::<f32>().ok())
                    .unwrap_or(300.0);
                let h = e
                    .attrs
                    .get("height")
                    .and_then(|v| v.trim().parse::<f32>().ok())
                    .unwrap_or(150.0);
                out.insert(id, (w.max(1.0), h.max(1.0)));
            }
        }
    }
}

/// Format an f32 for embedding in JSON, finite-guarded (NaN/Inf → 0).
pub(crate) fn fnum(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

pub(crate) use dom::is_editable_text_field;

/// Walk from `node` up the ancestor chain, returning the first node (including `node` itself) that
/// is an editable text field (see [`is_editable_text_field`]), or `None` if none is found.
pub(crate) fn editable_text_ancestor(
    doc: &dom::Document,
    node: dom::NodeId,
) -> Option<dom::NodeId> {
    let mut cur = Some(node);
    while let Some(id) = cur {
        if id.0 >= doc.len() {
            break;
        }
        if let dom::NodeData::Element(el) = &doc.get(id).data {
            // Controls own their editing state even inside an editing host.
            if matches!(el.tag.as_str(), "input" | "textarea") {
                return (is_editable_text_field(doc, id) && !doc.disabled_by_fieldset(id))
                    .then_some(id);
            }
            if el
                .attrs
                .get("contenteditable")
                .is_some_and(|v| v.eq_ignore_ascii_case("false"))
            {
                return None;
            }
            if is_editable_text_field(doc, id) {
                return Some(id);
            }
        }
        cur = doc.get(id).parent;
    }
    None
}

/// The `value` attribute of an element node, if it is an element (used to detect `change`).
pub(crate) fn node_value(doc: &dom::Document, id: dom::NodeId) -> Option<String> {
    if id.0 >= doc.len() {
        return None;
    }
    match &doc.get(id).data {
        dom::NodeData::Element(e) => Some(e.current_value().unwrap_or_default().to_string()),
        _ => None,
    }
}

/// Depth-first search for the first element whose `id` attribute equals `id`.
#[cfg(test)]
pub(crate) fn find_by_attr_id(
    doc: &dom::Document,
    root: dom::NodeId,
    id: &str,
) -> Option<dom::NodeId> {
    if root.0 >= doc.len() {
        return None;
    }
    if let dom::NodeData::Element(e) = &doc.get(root).data {
        if e.attrs.get("id").map(String::as_str) == Some(id) {
            return Some(root);
        }
    }
    for &c in &doc.get(root).children {
        if let Some(f) = find_by_attr_id(doc, c, id) {
            return Some(f);
        }
    }
    None
}

/// Test-only: depth-first search for the first element with the given lowercase tag name.
#[cfg(test)]
pub(crate) fn find_tag(doc: &dom::Document, root: dom::NodeId, tag: &str) -> Option<dom::NodeId> {
    if root.0 >= doc.len() {
        return None;
    }
    if let dom::NodeData::Element(e) = &doc.get(root).data {
        if e.tag.eq_ignore_ascii_case(tag) {
            return Some(root);
        }
    }
    for &c in &doc.get(root).children {
        if let Some(f) = find_tag(doc, c, tag) {
            return Some(f);
        }
    }
    None
}

#[cfg(test)]
mod background_tests {
    use super::*;
    use style::{BgImage, BgLen, BgRepeat, BgSize};
    #[test]
    fn thumbnail_filter_averages_stripes_and_preserves_odd_edges() {
        let mut image = DecodedImage {
            half: Default::default(),
            vector_size: None,
            svg_bytes: None,
            animation: None,
            w: 8,
            h: 8,
            rgba: [255, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255].repeat(16),
        };
        let rect = Rect {
            x: 0,
            y: 0,
            w: 2,
            h: 2,
        };
        assert_eq!(
            scaled_pixels(&image, rect, rect, rect),
            [63, 0, 0, 255].repeat(4)
        );
        assert!(std::ptr::eq(image.mip_for(2., 2.), image.mip_for(2., 2.)));
        assert!(std::ptr::eq(image.mip_for(5., 2.), &image));
        image.half.take();
        image.w = 3;
        image.h = 3;
        image.rgba = [0, 255, 0, 0].repeat(9);
        image.rgba[32..].copy_from_slice(&[255, 0, 0, 255]);
        assert_eq!(image.mip_for(1., 1.).rgba, [255, 0, 0, 15]);
    }

    #[test]
    fn scaled_raster_background_filters_at_pixel_centers_in_premultiplied_alpha() {
        let source = ImageSource {
            is_svg: false,
            natural_size: (Some(2.), Some(2.)),
            ratio_only: false,
            vector: None,
            ratio: Some(1.),
            bitmap: std::sync::Arc::new(DecodedImage {
                half: Default::default(),
                vector_size: None,
                svg_bytes: None,
                animation: None,
                w: 2,
                h: 2,
                rgba: vec![255, 0, 0, 255, 0, 0, 255, 255, 0, 255, 0, 0, 0, 255, 0, 0],
            }),
        };
        let mut bg = BgImage {
            fixed: false,
            lighten: false,
            url: String::new(),
            size: BgSize::Cover,
            repeat: BgRepeat::NoRepeat,
            position: (BgLen::Pct(0.5), BgLen::Pct(0.5)),
        };
        let small = compose_background(&source, 1, 1, layout::Edges::default(), &bg);
        // On white the 1px sample composites to (191, 128, 191).
        assert_eq!(small.rgba, [127, 0, 127, 127]);
        bg.size = BgSize::Exact(BgLen::Px(4.), BgLen::Px(2.));
        let large = compose_background(&source, 4, 2, layout::Edges::default(), &bg);
        assert_eq!(
            &large.rgba[..16],
            &[255, 0, 0, 255, 191, 0, 63, 255, 63, 0, 191, 255, 0, 0, 255, 255]
        );
        assert_eq!(&large.rgba[16..], &[0; 16]);
    }

    #[test]
    fn cover_samples_both_axes_at_the_same_scale() {
        let source = ImageSource {
            is_svg: false,
            natural_size: (Some(48.), Some(27.)),
            ratio_only: false,
            vector: None,
            ratio: Some(48. / 27.),
            bitmap: std::sync::Arc::new(DecodedImage {
                half: Default::default(),
                vector_size: None,
                svg_bytes: None,
                animation: None,
                w: 48,
                h: 27,
                rgba: (0..27)
                    .flat_map(|y| (0..48).flat_map(move |x| [240 * (x % 2), 240 * (y % 2), 0, 255]))
                    .collect(),
            }),
        };
        let bg = BgImage {
            fixed: false,
            lighten: false,
            url: String::new(),
            size: BgSize::Cover,
            repeat: BgRepeat::NoRepeat,
            position: (BgLen::Px(0.), BgLen::Px(0.)),
        };
        let pixels = compose_background(&source, 20, 20, layout::Edges::default(), &bg);
        for i in 0..20 {
            assert_eq!(pixels.rgba[4 * i], pixels.rgba[4 * i * 20 + 1]);
        }
    }

    #[test]
    fn natural_size_background_keeps_single_pixel_rows() {
        let svg =
            br#"<svg width="4" height="454"><rect y="16" width="4" height="1" fill="red"/></svg>"#;
        let source = decode_image_source(svg, "image/svg+xml", "").unwrap();
        let bg = BgImage {
            fixed: false,
            lighten: false,
            url: String::new(),
            size: BgSize::Auto,
            repeat: BgRepeat::NoRepeat,
            position: (BgLen::Px(0.), BgLen::Px(0.)),
        };
        let result = compose_background(&source, 4, 454, layout::Edges::default(), &bg);
        assert_eq!(result.rgba, source.bitmap.rgba);
    }

    #[test]
    fn background_columns_wrap_or_clip_at_fractional_offsets() {
        let svg = br#"<svg width="2" height="1"><rect width="1" height="1" fill="red"/><rect x="1" width="1" height="1" fill="blue"/></svg>"#;
        let source = decode_image_source(svg, "image/svg+xml", "").unwrap();
        let mut bg = BgImage {
            fixed: false,
            lighten: false,
            url: String::new(),
            size: BgSize::Exact(BgLen::Px(2.), BgLen::Px(3.)),
            repeat: BgRepeat::RepeatX,
            position: (BgLen::Px(0.5), BgLen::Px(0.)),
        };
        let red = [255, 0, 0, 255];
        let blue = [0, 0, 255, 255];
        for (repeat, row) in [
            (BgRepeat::RepeatX, [blue, red, blue, red]),
            (BgRepeat::NoRepeat, [[0; 4], red, blue, [0; 4]]),
        ] {
            bg.repeat = repeat;
            let image = compose_background(&source, 4, 3, layout::Edges::default(), &bg);
            assert_eq!(image.rgba, row.concat().repeat(3));
        }
    }

    #[test]
    fn auto_background_fits_a_ratio_only_svg_in_the_positioning_area() {
        let svg = br#"<svg viewBox="0 0 100 100"></svg>"#;
        let source = decode_image_source(svg, "image/svg+xml", "").unwrap();
        assert_eq!(bg_tile_size(&source, 48, 60, BgSize::Auto), (48., 48.));
        let sized = br#"<svg width="100" height="100" viewBox="0 0 100 100"></svg>"#;
        let source = decode_image_source(sized, "image/svg+xml", "").unwrap();
        assert_eq!(bg_tile_size(&source, 48, 60, BgSize::Auto), (100., 100.));
    }

    #[test]
    fn svg_background_resolves_missing_axes_independently() {
        for (attrs, expected) in [
            ("", (80., 100.)),
            ("width='60'", (60., 100.)),
            ("height='60'", (80., 60.)),
            ("width='40%' height='60%'", (80., 100.)),
            ("width='40' viewBox='0 0 4 6'", (40., 60.)),
            ("height='60' viewBox='0 0 4 6'", (40., 60.)),
        ] {
            let svg = format!("<svg {attrs}></svg>");
            let source = decode_image_source(svg.as_bytes(), "image/svg+xml", "").unwrap();
            assert_eq!(
                bg_tile_size(&source, 80, 100, BgSize::Auto),
                expected,
                "{attrs}"
            );
        }
    }

    #[test]
    fn nested_background_sizes_resolve_against_each_positioning_area() {
        style::set_viewport_metrics(1280., 800., 1.);
        let doc = html::parse(
            r#"<div style="--h:100svh;--share:1;
           background-size:max(100%,calc(max(100%,min(235%,1.2 * max(calc(var(--h) + 0px),640px))) * var(--share))) auto;
           background-position:center calc(100% + 0px);background-repeat:no-repeat"></div>"#,
        );
        let node = find_tag(&doc, doc.root(), "div").unwrap();
        let styles = style::cascade(&doc, &[]);
        let cs = &styles[&node];
        let bg = BgImage {
            fixed: false,
            lighten: false,
            url: String::new(),
            size: cs.background_size.clone(),
            repeat: cs.background_repeat,
            position: cs.background_position,
        };
        let svg = br#"<svg width="999" height="749.25" viewBox="0 0 2000 1500">
            <rect width="2000" height="500" fill="red"/>
            <rect y="500" width="2000" height="1000" fill="lime"/></svg>"#;
        let source = decode_image_source(svg, "image/svg+xml", "").unwrap();
        for (width, expected) in [(1248, 1248.), (720, 960.), (320, 752.)] {
            let (w, h) = bg_tile_size(&source, width, 800, bg.size.clone());
            assert!((w - expected).abs() < 0.01, "width {width}: {w}");
            assert!((h - expected * 0.75).abs() < 0.01);
        }
        let painted = compose_background(&source, 1248, 800, layout::Edges::default(), &bg);
        let pixel = |y: usize| &painted.rgba[4 * (1248 * y + 624)..][..4];
        assert_eq!(pixel(40), [255, 0, 0, 255]);
        assert_eq!(pixel(780), [0, 255, 0, 255]);
    }

    #[test]
    fn centered_wide_svg_background_preserves_single_pixel_detail() {
        let svg = br#"<svg viewBox="0 0 6000 300"><rect x="3000" width="1" height="100%" fill="red"/></svg>"#;
        let source = decode_image_source(svg, "image/svg+xml", "").unwrap();
        let bg = BgImage {
            fixed: false,
            lighten: false,
            url: String::new(),
            size: BgSize::Exact(BgLen::Px(6000.), BgLen::Px(300.)),
            repeat: BgRepeat::NoRepeat,
            position: (BgLen::Pct(0.5), BgLen::Px(4.)),
        };
        let painted = compose_background(&source, 100, 320, layout::Edges::default(), &bg);
        let alpha = |x: usize, y: usize| painted.rgba[(y * 100 + x) * 4 + 3];
        assert_eq!([alpha(49, 4), alpha(50, 4), alpha(51, 4)], [0, 255, 0]);
        assert_eq!([alpha(50, 3), alpha(50, 303), alpha(50, 304)], [0, 255, 0]);
    }

    #[test]
    fn svg_background_strips_use_the_same_viewport() {
        let svg = br#"<svg viewBox="0 0 5000 300"><rect x="4095" width="2" height="100%" fill="red"/></svg>"#;
        let source = decode_image_source(svg, "image/svg+xml", "").unwrap();
        let bg = BgImage {
            fixed: false,
            lighten: false,
            url: String::new(),
            size: BgSize::Exact(BgLen::Px(5000.), BgLen::Px(300.)),
            repeat: BgRepeat::NoRepeat,
            position: (BgLen::Px(0.), BgLen::Px(0.)),
        };
        let painted = compose_background(&source, 5000, 300, layout::Edges::default(), &bg);
        for y in [0, 255, 256, 299] {
            let alpha = |x: usize| painted.rgba[(y * 5000 + x) * 4 + 3];
            assert_eq!(
                [alpha(4094), alpha(4095), alpha(4096), alpha(4097)],
                [0, 255, 255, 0]
            );
        }
    }

    #[test]
    fn svg_cover_retains_partial_dimensions_ratio_beyond_raster_limits() {
        let bg = BgImage {
            fixed: false,
            lighten: false,
            url: String::new(),
            size: BgSize::Cover,
            repeat: BgRepeat::NoRepeat,
            position: (BgLen::Pct(0.), BgLen::Pct(0.)),
        };
        for (axis, view_box, ratio) in [
            ("height", "1 2147483647", 1. / 2147483648.),
            ("width", "2147483647 1", 2147483648.),
        ] {
            let svg = format!(
                r#"<svg {axis}="8px" viewBox="0 0 {view_box}" preserveAspectRatio="none">
              <rect width="100%" height="100%" fill="lime"/>
            </svg>"#
            );
            let source = decode_image_source(svg.as_bytes(), "image/svg+xml", "").unwrap();
            for (bw, bh) in [(256, 768), (768, 256)] {
                let (tw, th) = bg_tile_size(&source, bw, bh, bg.size.clone());
                assert_eq!(tw / th, ratio);
                assert!(tw >= bw as f32 && th >= bh as f32);
                assert!(tw == bw as f32 || th == bh as f32);
                let painted = compose_background(&source, bw, bh, layout::Edges::default(), &bg);
                assert!(painted
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| *p == [0, 255, 0, 255]));
            }
        }
    }

    #[test]
    fn svg_cover_positions_percentage_rectangles_from_the_padding_edge() {
        let svg = br#"<svg height="16" viewBox="0 0 4 16" preserveAspectRatio="none">
            <rect width="100%" height="50%" fill="lime"/>
            <rect y="50%" width="100%" height="50%" fill="aqua"/>
        </svg>"#;
        let source = decode_image_source(svg, "image/svg+xml", "").unwrap();
        let bg = BgImage {
            fixed: false,
            lighten: false,
            url: String::new(),
            size: BgSize::Cover,
            repeat: BgRepeat::NoRepeat,
            position: (BgLen::Pct(0.), BgLen::Pct(0.)),
        };
        let border = layout::Edges {
            top: 1.,
            left: 1.,
            right: 1.,
            bottom: 1.,
        };
        let painted = compose_background(&source, 10, 26, border, &bg);
        // An 8x24 positioning area yields an 8x32 tile beginning at (1,1).
        let pixel = |x: usize, y: usize| &painted.rgba[4 * (10 * y + x)..][..4];
        assert_eq!(pixel(0, 1), [0, 0, 0, 0]);
        assert_eq!(pixel(1, 16), [0, 255, 0, 255]);
        assert_eq!(pixel(1, 17), [0, 255, 255, 255]);
    }

    #[test]
    fn svg_cover_uses_definite_dimensions_then_viewbox_then_positioning_area() {
        for (attrs, tile) in [
            (r#"width="16" height="8" viewBox="0 0 4 16""#, (200., 100.)),
            (r#"width="50%" height="8" viewBox="0 0 4 16""#, (100., 400.)),
            (r#"height="8""#, (100., 100.)),
        ] {
            let svg = format!("<svg {attrs}></svg>");
            let source = decode_image_source(svg.as_bytes(), "image/svg+xml", "").unwrap();
            assert_eq!(bg_tile_size(&source, 100, 100, BgSize::Cover), tile);
        }
    }
}
