use crate::*;
use std::collections::HashMap;
mod first_letter;

/// Locate the anchor along the flattened SVG path by accumulated arc length.
/// The tangent provides the default auto rotation.
fn motion_position(cs: &style::ComputedStyle) -> Option<(f32, f32, f32)> {
    use crate::svg::geometry::{flatten_path, Affine};
    let argument = cs
        .extra_properties
        .get("offset-path")?
        .strip_prefix("path(")?
        .strip_suffix(')')?
        .trim();
    let d = argument.trim_matches(['\'', '"']);
    let (mut paths, closed) = flatten_path(d, &Affine::identity());
    for (path, close) in paths.iter_mut().zip(&closed) {
        if *close {
            path.push(*path.first()?);
        }
    }
    let segments = || {
        paths
            .iter()
            .flat_map(|path| path.windows(2))
            .filter_map(|pair| {
                let (x, y) = pair[0];
                let (dx, dy) = (pair[1].0 - x, pair[1].1 - y);
                let len = dx.hypot(dy);
                (len > 0.).then_some((x, y, dx, dy, len))
            })
    };
    let total: f32 = segments().map(|s| s.4).sum();
    if total <= 0. {
        return None;
    }
    let mut distance = cs
        .extra_properties
        .get("offset-distance")
        .and_then(|s| style::math::Metrics::current(cs.font_size).length(s, Some(total)))
        .unwrap_or(0.);
    distance = if closed.last() == Some(&true) {
        distance.rem_euclid(total)
    } else {
        distance.clamp(0., total)
    };
    let mut iter = segments().peekable();
    while let Some((x, y, dx, dy, len)) = iter.next() {
        if distance <= len || iter.peek().is_none() {
            let t = (distance / len).min(1.);
            let rotate = cs
                .extra_properties
                .get("offset-rotate")
                .map_or("auto", String::as_str);
            let angle = match rotate {
                "auto" => dy.atan2(dx),
                "reverse" => dy.atan2(dx) + std::f32::consts::PI,
                _ => rotate
                    .strip_suffix("deg")?
                    .parse::<f32>()
                    .ok()?
                    .to_radians(),
            };
            return Some((x + t * dx, y + t * dy, angle));
        }
        distance -= len;
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Box-tree construction
// ---------------------------------------------------------------------------------------------

/// Inert subtrees. Ordinary metadata elements can override the UA display rule.
pub(crate) fn is_non_rendered_tag(tag: &str) -> bool {
    matches!(tag.to_ascii_lowercase().as_str(), "noscript" | "template")
}

/// The default value of a `<textarea>`: its descendant text content. The HTML parser already
/// discards a single leading LF after the start tag; here we additionally strip a leading CRLF,
/// which the byte-level parser cannot recognize as one newline (the spec normalizes CRLF→LF in
/// the input stream before the skip applies). Used when no live `value` has been set.
pub(crate) fn textarea_text_content(doc: &dom::Document, id: dom::NodeId) -> String {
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
    gather(doc, id, &mut s);
    s.strip_prefix("\r\n").map(str::to_string).unwrap_or(s)
}

/// Read the positive integer prefix of a form control dimension. Keep even very large
/// valid counts bounded, and never build a string or a line per column or row.
fn control_count(el: &dom::ElementData, name: &str, default: u16) -> u16 {
    let Some(raw) = el.attrs.get(name) else {
        return default;
    };
    let raw = raw.trim_ascii_start();
    let raw = raw.strip_prefix('+').unwrap_or(raw);
    let len = raw.bytes().take_while(u8::is_ascii_digit).count();
    match raw[..len].parse::<i32>() {
        Ok(n) if n > 0 => n.min(i32::from(u16::MAX)) as u16,
        _ => default,
    }
}

/// The text a form control (`<input>` / `<textarea>`) should render inside its box, or `None`
/// if `el` isn't such a control. Returns `Some(String)` (possibly empty → a styled-but-empty box):
///   * `<textarea>`: its current value or default text;
///   * text-like `<input>` (text/search/email/url/tel/password/number/no-type): its `value`
///     (with `type=password` masked to bullets), or empty;
///   * `<input type=submit|button|reset>`: its `value` as the button label (defaulting to a
///     conventional label when absent);
///   * other input types (checkbox/radio/hidden/file/image/color/range/date…): `None` (no text).
pub(crate) fn input_display_text(el: &dom::ElementData, textarea_default: &str) -> Option<String> {
    let attr = |name: &str| {
        if name == "value" {
            el.current_value()
        } else {
            el.attrs.get(name).map(|s| s.as_str())
        }
    };
    if el.tag.eq_ignore_ascii_case("textarea") {
        // A textarea's value is its current `value` (set via JS) or, failing that, its text content
        // (the default value) — it has no `value` content attribute, so the text node is the source.
        return Some(
            attr("value")
                .map(str::to_string)
                .unwrap_or_else(|| textarea_default.to_string()),
        );
    }
    if !el.tag.eq_ignore_ascii_case("input") {
        return None;
    }
    let ty = attr("type").unwrap_or("").trim().to_ascii_lowercase();
    let text_like = matches!(
        ty.as_str(),
        "" | "text" | "search" | "email" | "url" | "tel" | "password" | "number"
    );
    if text_like {
        let value = attr("value").unwrap_or("");
        if !value.is_empty() {
            if ty == "password" {
                return Some("\u{2022}".repeat(value.chars().count()));
            }
            return Some(value.to_string());
        }
        return Some(String::new());
    }
    if matches!(ty.as_str(), "submit" | "button" | "reset") {
        let default = match ty.as_str() {
            "submit" => "Submit",
            "reset" => "Reset",
            _ => "",
        };
        return Some(attr("value").unwrap_or(default).to_string());
    }
    // Date/time pickers: a bordered field showing the value, or a format placeholder. We don't
    // build a real picker — just visible text so the control reads as a field.
    if matches!(
        ty.as_str(),
        "date" | "time" | "datetime-local" | "month" | "week"
    ) {
        let placeholder = match ty.as_str() {
            "date" => "mm/dd/yyyy",
            "time" => "--:-- --",
            "datetime-local" => "mm/dd/yyyy --:-- --",
            "month" => "mm/yyyy",
            "week" => "Week --, ----",
            _ => "",
        };
        let value = attr("value").unwrap_or("");
        return Some(if value.is_empty() {
            placeholder.to_string()
        } else {
            value.to_string()
        });
    }
    // File chooser: a "Choose File" button label followed by the chosen filename (or the
    // conventional "No file chosen"). The button chrome comes from the UA stylesheet border.
    if ty == "file" {
        return Some("Choose File  No file chosen".to_string());
    }
    None
}

/// Parse a numeric attribute (`min`/`max`/`value`), returning `None` when absent/unparseable.
pub(crate) fn num_attr(el: &dom::ElementData, name: &str) -> Option<f32> {
    el.attrs
        .get(name)
        .and_then(|v| v.trim().parse::<f32>().ok())
}

/// Resolve an `<input type=range>`'s thumb position as a fraction (0..=1) of the track:
/// `(value - min) / (max - min)`, with the HTML defaults (min 0, max 100, value = midpoint).
pub(crate) fn range_fraction(el: &dom::ElementData) -> f32 {
    let min = num_attr(el, "min").unwrap_or(0.0);
    let max = num_attr(el, "max").unwrap_or(100.0);
    let span = max - min;
    let value = el
        .current_value()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .unwrap_or(min + span / 2.0);
    if span.abs() < f32::EPSILON {
        0.0
    } else {
        ((value - min) / span).clamp(0.0, 1.0)
    }
}

/// Parse a CSS hex color (`#rgb` / `#rrggbb`, leading `#` optional). Used for the `<input
/// type=color>` swatch (whose `value` is always a 7-char hex string per spec). `None` on failure.
pub(crate) fn parse_hex_color(s: &str) -> Option<(u8, u8, u8)> {
    let h = s.trim().trim_start_matches('#');
    let hex = |a: u8, b: u8| u8::from_str_radix(&format!("{}{}", a as char, b as char), 16).ok();
    let bytes = h.as_bytes();
    match bytes.len() {
        3 => {
            let d = |c: u8| u8::from_str_radix(&format!("{}{}", c as char, c as char), 16).ok();
            Some((d(bytes[0])?, d(bytes[1])?, d(bytes[2])?))
        }
        6 => Some((
            hex(bytes[0], bytes[1])?,
            hex(bytes[2], bytes[3])?,
            hex(bytes[4], bytes[5])?,
        )),
        _ => None,
    }
}

/// The `<progress>`/`<meter>` fill fraction (0..=1) = `value / max` (max defaults to 1). For a
/// `<progress>` with no `value`, returns `None` (indeterminate). `is_progress` selects the
/// indeterminate behavior (meter always has a value: defaults to 0).
pub(crate) fn bar_fraction(el: &dom::ElementData, is_progress: bool) -> Option<f32> {
    let max = num_attr(el, "max").unwrap_or(1.0).max(f32::EPSILON);
    match num_attr(el, "value") {
        Some(v) => Some((v / max).clamp(0.0, 1.0)),
        None if is_progress => None, // indeterminate progress bar
        None => Some(0.0),           // a meter with no value reads as empty
    }
}

/// Give a drawn-widget box an explicit content size: the element's CSS width/height if set, else
/// the supplied intrinsic default. Widgets are replaced-element-like, so block layout must not try
/// to stretch/shrink them past this; we set the content rect directly (like the image/caret path).
pub(crate) fn size_widget_box(
    bx: &mut LayoutBox,
    cs: &style::ComputedStyle,
    default_w: f32,
    default_h: f32,
) {
    // The natural dimensions of a native widget are inline and block
    // sizes. Author-specified width and height remain physical.
    let (default_w, default_h) = if cs.writing_mode == style::WritingMode::HorizontalTb {
        (default_w, default_h)
    } else {
        (default_h, default_w)
    };
    let p = bx.dimensions.padding;
    let b = bx.dimensions.border;
    let size = |specified: Option<f32>, fallback: f32, edges: f32| match specified {
        Some(px) if cs.box_sizing == style::BoxSizing::BorderBox => (px - edges).max(0.),
        _ => specified.unwrap_or(fallback).max(1.),
    };
    bx.dimensions.content.width = size(cs.width, default_w, p.left + p.right + b.left + b.right);
    bx.dimensions.content.height = size(cs.height, default_h, p.top + p.bottom + b.top + b.bottom);
}

fn option_label(doc: &dom::Document, opt: dom::NodeId) -> String {
    if let dom::NodeData::Element(el) = &doc.get(opt).data {
        if let Some(label) = el.attrs.get("label").filter(|s| !s.is_empty()) {
            return label.clone();
        }
    }
    let mut s = String::new();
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
    gather(doc, opt, &mut s);
    collapse_whitespace(&s)
}

/// The label a `<select>` (id `select_id`) should display in its (single-line) dropdown control:
/// the text of its selected `<option>`. Walks all descendant `<option>` elements depth-first
/// (including those nested inside `<optgroup>`), and picks, in priority order:
///   1. the `<option>` carrying a `selected` attribute;
///   2. else, if the `<select>` has a `value` attribute, the `<option>` whose value
///      (its `value` attr, or — when it has no `value` attr — its collapsed text) equals it;
///   3. else the FIRST `<option>`.
/// Returns the chosen option's collapsed text, or `""` when the `<select>` has no options.
/// (A `<select multiple>` / `size>1` is a multi-row listbox in real browsers; for v1 we still
/// render the single selected/first label, which is acceptable.)
pub(crate) fn selected_option_text(doc: &dom::Document, select_id: dom::NodeId) -> String {
    let options = doc.select_options(select_id);
    if options.is_empty() {
        return String::new();
    }

    let option_text = |opt| option_label(doc, opt);

    // Prefer current selectedness over the original content attribute.
    let selected = doc.selected_options(select_id);
    if options
        .iter()
        .any(|&id| doc.get(id).selectedness.is_some() || doc.option_default_selected(id))
    {
        return selected
            .first()
            .copied()
            .map(option_text)
            .unwrap_or_default();
    }

    // 2. The <option> whose value matches the <select>'s `value` attribute.
    if let dom::NodeData::Element(sel) = &doc.get(select_id).data {
        if let Some(want) = sel.attrs.get("value") {
            for &opt in &options {
                if let dom::NodeData::Element(el) = &doc.get(opt).data {
                    let val = match el.attrs.get("value") {
                        Some(v) => v.clone(),
                        None => option_text(opt),
                    };
                    if &val == want {
                        return option_text(opt);
                    }
                }
            }
        }
    }

    // 3. The first option.
    selected
        .first()
        .copied()
        .map(option_text)
        .unwrap_or_default()
}

/// True if `el` is a field that should show a text caret when focused: a `<textarea>` or a
/// text-like `<input>` (mirrors `input_display_text`'s text-like set; excludes button-like inputs).
pub(crate) fn is_caret_field(el: &dom::ElementData) -> bool {
    if el.tag.eq_ignore_ascii_case("textarea") {
        return true;
    }
    if !el.tag.eq_ignore_ascii_case("input") {
        return false;
    }
    let ty = el
        .attrs
        .get("type")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ty.as_str(),
        "" | "text" | "search" | "email" | "url" | "tel" | "password" | "number"
    )
}

/// Build the paint style for an element from its computed style.
pub(crate) fn paint_style_of(cs: &style::ComputedStyle) -> PaintStyle {
    let group_filters = cs.image_filters();
    let (backdrop_blur, backdrop_colors) = cs.backdrop_filters().unwrap_or_default();
    // CSS individual properties compose as translate, rotate, scale,
    // followed by motion-path positioning and the transform list.
    let mut transform = cs.transform;
    let mut percent = cs.transform_percent;
    let mut prepend = |a: f32, b: f32, c: f32, d: f32, x: f32, y: f32| {
        let m = transform.get_or_insert([1., 0., 0., 1., 0., 0.]);
        for pair in m.chunks_mut(2).chain(percent.chunks_mut(2)) {
            let (u, v) = (pair[0], pair[1]);
            pair[0] = a * u + c * v;
            pair[1] = b * u + d * v;
        }
        m[4] += x;
        m[5] += y;
    };
    let motion = motion_position(cs);
    if let Some((x, y, angle)) = motion {
        let (sin, cos) = angle.sin_cos();
        prepend(cos, sin, -sin, cos, x, y);
    }
    if let Some(scale) = cs.extra_properties.get("scale") {
        let mut factors = scale
            .split_whitespace()
            .filter_map(|s| s.parse::<f32>().ok());
        if let Some(sx) = factors.next() {
            prepend(sx, 0., 0., factors.next().unwrap_or(sx), 0., 0.);
        }
    }
    if let Some(angle) = cs
        .extra_properties
        .get("rotate")
        .and_then(|s| s.strip_suffix("deg")?.parse::<f32>().ok())
    {
        let (sin, cos) = angle.to_radians().sin_cos();
        prepend(cos, sin, -sin, cos, 0., 0.);
    }
    if motion.is_some() {
        percent[0] -= cs.transform_origin.fraction.0;
        percent[3] -= cs.transform_origin.fraction.1;
        if let Some(matrix) = transform.as_mut() {
            matrix[4] -= cs.transform_origin.offset.0;
            matrix[5] -= cs.transform_origin.offset.1;
        }
    }
    if let Some([x, y, u, v]) = cs.translate {
        let matrix = transform.get_or_insert([1., 0., 0., 1., 0., 0.]);
        matrix[4] += x;
        matrix[5] += y;
        percent[0] += u;
        percent[3] += v;
    }
    // Scroll containers may shrink their clip, but cannot expose content
    // outside the scrollport. A border-box origin is ignored in that case.
    let overflow_clip_margin = cs
        .extra_properties
        .get("overflow-clip-margin")
        .and_then(|value| {
            use crate::types::OverflowClipMargin;
            let amount = value
                .split_ascii_whitespace()
                .last()?
                .strip_suffix("px")
                .and_then(|n| n.parse::<f32>().ok())
                .unwrap_or(0.);
            let amount = if cs.overflow_scrollport {
                amount.min(0.)
            } else {
                amount
            };
            if value.starts_with("content-box") {
                Some(OverflowClipMargin::Content(amount))
            } else if value.starts_with("border-box") {
                (!cs.overflow_scrollport).then_some(OverflowClipMargin::Border(amount))
            } else {
                Some(OverflowClipMargin::Padding(amount))
            }
        });
    let drop_shadow = cs.opaque_drop_shadow();
    let clip_path = cs
        .extra_properties
        .get("clip-path")
        .filter(|v| *v != "none");
    let corners = [
        "border-top-left-radius",
        "border-top-right-radius",
        "border-bottom-right-radius",
        "border-bottom-left-radius",
    ];
    let corner_radii = corners
        .iter()
        .any(|c| cs.extra_properties.contains_key(*c))
        .then(|| Box::new(corners.map(|key| cs.get_property(key))));
    let backface_hidden = cs
        .extra_properties
        .get("backface-visibility")
        .is_some_and(|v| v == "hidden")
        && cs
            .extra_properties
            .get("transform")
            // m33 determines which side faces the viewer. A reflected
            // in-plane axis alone must not hide a front-facing surface.
            .and_then(|v| {
                v.strip_prefix("matrix3d(")?
                    .split(',')
                    .nth(10)?
                    .trim()
                    .parse::<f64>()
                    .ok()
            })
            .is_some_and(|m33| m33 < 0.);
    PaintStyle {
        fixed: cs.position == style::Position::Fixed,
        color: cs.color,
        color_alpha: cs.color_alpha,
        text_shadows: cs.text_shadows.clone(),
        text_fill: cs
            .extra_properties
            .get("-webkit-text-fill-color")
            .and_then(|v| style::parse_rgba_ctx(v, cs.color, cs.color)),
        font_size: cs.font_size,
        font_weight: cs.font_weight,
        italic: cs.italic,
        background_color: cs.background_color,
        background_alpha: cs.background_alpha,
        row_background: None,
        border_colors: cs.border_colors,
        border_styles: cs.border_styles,
        border_color: cs.border_color,
        border_collapse: cs.border_collapse,
        is_table_cell: cs.display == style::Display::TableCell,
        is_legend: false,
        quirks_body: false,
        is_button: false,
        is_single_line_input: false,
        is_video_poster: false,
        image_filters: None,
        image_fit: None,
        is_iframe: false,
        is_canvas: false,
        normal_text_height: None,
        is_svg: false,
        svg_ratio_only: false,
        independent_image_axes: false,
        auto_image_ratio: None,
        relative_pseudo: None,
        underline: cs.underline || cs.propagated_underline.is_some(),
        skip_ink: cs
            .extra_properties
            .get("text-decoration-skip-ink")
            .is_none_or(|v| v != "none"),
        underline_leading: 0.,
        underline_style: if cs.underline {
            cs.underline_style
        } else {
            cs.propagated_underline.unwrap_or(cs.underline_style)
        },
        line_through: cs.line_through,
        overline: cs.overline,
        vertical_align: match cs.vertical_align {
            style::VerticalAlign::Percent(p) => {
                style::VerticalAlign::Raise(cs.line_height.unwrap_or(cs.font_size * 1.2) * p / 100.)
            }
            align => align,
        },
        white_space: cs.white_space,
        word_break: cs.word_break,
        emergency_wrap: cs
            .extra_properties
            .get("overflow-wrap")
            .is_some_and(|value| matches!(value.as_str(), "break-word" | "anywhere"))
            || cs
                .extra_properties
                .get("word-break")
                .is_some_and(|value| value == "break-word"),
        opacity: cs.opacity,
        visible: cs.visibility == style::Visibility::Visible,
        pointer_events_none: cs
            .extra_properties
            .get("pointer-events")
            .is_some_and(|v| v == "none"),
        visited_link: cs.visited_link,
        display_block: cs.display_block,
        // CSS 2.1 §11.1.1: scroll/auto on the table grid behave as
        // visible. Hidden still clips the grid, excluding its captions.
        clips_overflow: crate::contains_paint(cs)
            || (cs.overflow_scrollport
                && (!(cs.display == style::Display::Table
                    || cs.display_detail == Some("inline-table"))
                    || ["overflow-x", "overflow-y"]
                        .iter()
                        .any(|axis| cs.get_property(axis) == "hidden"))),
        clip_axes: ["overflow-x", "overflow-y"]
            .map(|axis| cs.extra_properties.get(axis).is_some_and(|v| v == "clip")),
        auto_scrollbar: [false; 2],
        scroll_tracks: [0; 2],
        ellipsis_rtl: cs.direction == style::Direction::Rtl,
        text_ellipsis: cs
            .extra_properties
            .get("text-overflow")
            .and_then(|v| style::overflow::text_marker(v))
            .map(|v| crate::bidi::isolated_marker(&v, cs.direction).into()),
        // At small sizes prefer the font's unadjusted spacing for
        // legibility. Explicit normal always requests pair positioning.
        kerning: match cs.extra_properties.get("font-kerning").map(String::as_str) {
            Some("none") => false,
            Some("normal") => true,
            _ => cs.font_size >= 20.,
        },
        letter_spacing: cs.letter_spacing,
        vertical_flow: cs.writing_mode != style::WritingMode::HorizontalTb,
        inline_reversed: cs.writing_mode.inline_reversed(cs.used_direction()),
        text_orientation: matches!(
            cs.writing_mode,
            style::WritingMode::VerticalLr | style::WritingMode::VerticalRl
        )
        .then_some(cs.text_orientation),
        text_combine_upright: cs.text_combine_upright,
        word_spacing: cs.word_spacing,
        line_height: cs.line_height,
        font_family: cs.font_family.as_deref().map(Box::from),
        // Only allocate the extras box when the element actually has a gradient/shadow/transform/
        // border-radius (all rare). border-radius lives here to keep the common PaintStyle small.
        extras: if clip_path.is_some()
            || overflow_clip_margin.is_some()
            || corner_radii.is_some()
            || cs.clip_rect.is_some()
            || (cs.overflow_scrollport
                && matches!(cs.get_property("overflow-x").as_str(), "auto" | "scroll"))
            || cs.extra_properties.contains_key("scrollbar-color")
            || cs.extra_properties.contains_key("background-clip")
            || cs.background_gradient.is_some()
            || drop_shadow.is_some()
            || cs.outline.is_some()
            || !cs.box_shadows.is_empty()
            || transform.is_some()
            || cs.border_radius != 0.0
            || cs.border_radius_pct.is_some()
            || cs.corner_radii.is_some()
            || cs.mask_image.is_some()
            || cs.modal_backdrop.is_some()
            || group_filters.is_some()
            || backdrop_blur > 0.
            || cs.mask_gradient.is_some()
            || cs.background_image_url.is_some()
            || cs.extra_properties.contains_key("object-position")
        {
            Some(Box::new(PaintExtras {
                overflow_marker_color: None,
                overflow_clip_margin,
                table_captions: None,
                is_caption: false,
                table_cell_clips: None,
                collapsed_corners: None,
                scrollbar_colors: cs
                    .extra_properties
                    .get("scrollbar-color")
                    .and_then(|v| style::overflow::scrollbar_colors(v, cs.color))
                    .filter(|_| !style::forced_colors_active()),
                horizontal_scroll: None,
                scroll_owner: None,
                clip_path: clip_path.map(|s| s.as_str().into()),
                hit_corner_radii: corner_radii,
                backface_hidden,
                modal_backdrop: cs.modal_backdrop,
                clip_rect: if matches!(
                    cs.position,
                    style::Position::Absolute | style::Position::Fixed
                ) {
                    cs.clip_rect.as_deref().copied()
                } else {
                    None
                },
                object_position: cs.object_position(),
                gradient_tile: match (cs.background_repeat, &cs.background_size) {
                    (style::BgRepeat::NoRepeat, style::BgSize::Exact(w, h))
                        if cs.background_gradient.is_some() =>
                    {
                        Some(([*w, *h], cs.background_position))
                    }
                    _ => None,
                },
                gradient_boxes: gradient_boxes(cs),
                color_clip: match cs.background_color_clip() {
                    Some("content-box") => Some(BackgroundBox::Content),
                    Some("padding-box") => Some(BackgroundBox::Padding),
                    _ => None,
                },
                clip_to_text: cs
                    .extra_properties
                    .get("background-clip")
                    .is_some_and(|v| v == "text"),
                background_gradient: cs.background_gradient.clone(),
                outline: cs
                    .outline
                    .map(|(width, color)| (width, color, cs.outline_offset)),
                box_shadows: drop_shadow.map_or_else(|| cs.box_shadows.clone(), |s| vec![s]),
                transform,
                transform_percent: percent,
                transform_origin: cs.transform_origin,
                border_radius: cs.border_radius,
                border_radius_pct: cs.border_radius_pct,
                corner_radii: cs.corner_radii,
                mask_image: cs.mask_image.clone(),
                group_filters,
                backdrop_blur,
                backdrop_colors,
                mask_gradient: cs.mask_gradient.clone(),
                background_images: cs.background_images(),
            }))
        } else {
            None
        },
    }
}

/// Convert a `style::Edges` into a layout `Edges`.
pub(crate) fn edges_of(e: style::Edges) -> Edges {
    Edges {
        top: e.top,
        right: e.right,
        bottom: e.bottom,
        left: e.left,
    }
}

/// Inputs threaded through the (mutually recursive) box-tree builder. Bundling them in
/// one reference keeps the recursive `build_box`/`build_children` stack frames small (deep DOM
/// nesting recurses here), and gives the caret/checkbox code access to the focused node id.
pub(crate) struct BuildCtx<'a> {
    pub(crate) columns: &'a std::collections::HashMap<dom::NodeId, usize>,
    pub(crate) auto_scrollbars: &'a std::collections::HashMap<dom::NodeId, [bool; 2]>,
    pub(crate) slots: std::cell::RefCell<HashMap<dom::NodeId, Vec<dom::NodeId>>>,
    pub(crate) measurer: &'a dyn TextMeasurer,
    pub(crate) styles: &'a HashMap<dom::NodeId, style::ComputedStyle>,
    pub(crate) vector_sizes: &'a HashMap<dom::NodeId, VectorSize>,
    pub(crate) intrinsic_sizes: &'a HashMap<dom::NodeId, (f32, f32)>,
    pub(crate) generated_sizes: &'a HashMap<BoxOrigin, (f32, f32)>,
    pub(crate) focused: Option<dom::NodeId>,
}

impl BuildCtx<'_> {
    fn content_size(&self, id: dom::NodeId, style: &style::ComputedStyle) -> Option<(f32, f32)> {
        style.content.as_ref()?;
        style.content_image_url()?;
        // Even before decoding, a replacement with two definite dimensions
        // reserves its CSS box during synchronous script measurements.
        self.generated_sizes
            .get(&BoxOrigin::Element(id))
            .copied()
            .or_else(|| style.width.zip(style.height))
    }
}

fn scroll_marker_group(
    doc: &dom::Document,
    id: dom::NodeId,
    scroller: &style::ComputedStyle,
    bx: &BuildCtx<'_>,
) -> Option<LayoutBox> {
    let cs = scroller.marker_group.as_deref()?;
    let mut group = build_pseudo_box(
        doc,
        bx.styles,
        id,
        cs,
        BoxOrigin::ScrollMarkerGroup(id),
        bx.generated_sizes,
    )?;
    apply_ch_lengths(&mut group, cs, bx.measurer);
    if scroller.column_markers.is_some() {
        let count = bx.columns.get(&id).copied().unwrap_or(0);
        let selected = doc
            .scroll_column_target
            .get(&id)
            .copied()
            .unwrap_or(0)
            .min(count.saturating_sub(1));
        for (index, ref marker) in scroller.column_marker_styles(count, selected) {
            let current = index == selected;
            if let Some(mut b) = build_pseudo_box(
                doc,
                bx.styles,
                id,
                marker,
                BoxOrigin::ColumnMarker(id, index, current),
                bx.generated_sizes,
            ) {
                apply_ch_lengths(&mut b, marker, bx.measurer);
                group.children.push(b);
            }
        }
    }
    let targets = style::overflow::marker_targets(doc, bx.styles, id);
    let selected = doc
        .scroll_marker_targets
        .get(&id)
        .filter(|n| targets.contains(n))
        .or_else(|| targets.first());
    for &child in &targets {
        let s = &bx.styles[&child];
        let current = Some(&child) == selected;
        let marker = if current {
            s.current_marker.as_deref().or(s.scroll_marker.as_deref())
        } else {
            s.scroll_marker.as_deref()
        };
        if let Some(marker) = marker {
            if let Some(mut b) = build_pseudo_box(
                doc,
                bx.styles,
                child,
                marker,
                BoxOrigin::ScrollMarker(child, current),
                bx.generated_sizes,
            ) {
                apply_ch_lengths(&mut b, marker, bx.measurer);
                group.children.push(b);
            }
        }
    }
    Some(group)
}

/// Build the child boxes for `parent_id`'s children, wrapping runs of inline children in
/// anonymous blocks when the parent also contains block children.
pub(crate) fn build_children(
    doc: &dom::Document,
    parent_id: dom::NodeId,
    layout_parent: Option<dom::NodeId>,
    bx: &BuildCtx,
) -> Vec<LayoutBox> {
    let styles = bx.styles;
    // First, produce a flat list of child boxes (each tagged block vs inline).
    // A single text or element child is common in prose. Avoid the default
    // growth allocation of several large boxes for these short lists.
    let mut flat = Vec::with_capacity(usize::from(doc.get(parent_id).children.len() == 1));
    // Include generated siblings before deciding which inline runs need wrappers.
    let parent_style = styles.get(&parent_id);
    if let Some(cs) = parent_style {
        if let Some(before) = cs.before.as_deref() {
            if let Some(mut b) = build_pseudo_box(
                doc,
                styles,
                parent_id,
                before,
                GeneratedPseudo::Before(parent_id),
                bx.generated_sizes,
            ) {
                apply_ch_lengths(&mut b, before, bx.measurer);
                flat.push(b);
            }
        }
        if cs.is_list_item() {
            push_li_marker(
                doc,
                parent_id,
                cs,
                styles,
                &mut flat,
                bx.generated_sizes
                    .get(&BoxOrigin::Marker(parent_id))
                    .copied(),
            );
        }
    }
    // Closed details only lays out its first summary, even when an
    // author rule overrides the UA display value of other children.
    let closed = matches!(&doc.get(parent_id).data, dom::NodeData::Element(el)
        if el.tag == "details" && !el.attrs.contains_key("open"));
    // A shadow root is a document fragment. Render its children in the
    // host's formatting context without a box for the backing element.
    let children = &doc.get(parent_id).children;
    let shadow = children
        .iter()
        .copied()
        .find(|id| id.0 < doc.len() && doc.get(*id).is_shadow_root);
    let assigned;
    let children = if let Some(root) = shadow {
        doc.assign_slots(root, &mut bx.slots.borrow_mut());
        &doc.get(root).children
    } else if matches!(&doc.get(parent_id).data,dom::NodeData::Element(el) if el.tag=="slot") {
        assigned = bx.slots.borrow_mut().remove(&parent_id);
        assigned.as_ref().unwrap_or(children)
    } else {
        children
    };
    for &child in children {
        // Defensive: never index the arena with a stale/garbage child id (see prune_invalid).
        if child.0 >= doc.len() {
            continue;
        }
        if closed {
            if matches!(&doc.get(child).data, dom::NodeData::Element(el) if el.tag == "summary") {
                build_box(doc, child, layout_parent, bx, &mut flat);
                break;
            }
            continue;
        }
        let start = flat.len();
        build_box(doc, child, layout_parent, bx, &mut flat);
        if flat.len() > start
            || styles.get(&child).is_some_and(|s| {
                !s.display_none
                    && s.display != style::Display::Contents
                    && s.scroll_buttons.is_some()
            })
        {
            if let Some(buttons) = styles.get(&child).and_then(|s| s.scroll_buttons.as_deref()) {
                for (index, button) in buttons.iter().enumerate() {
                    let Some(cs) = button.as_deref() else {
                        continue;
                    };
                    if let Some(mut button) = build_pseudo_box(
                        doc,
                        styles,
                        child,
                        cs,
                        BoxOrigin::ScrollButton(child, index),
                        bx.generated_sizes,
                    ) {
                        apply_ch_lengths(&mut button, cs, bx.measurer);
                        flat.push(button);
                    }
                }
            }
            if let Some(scroller) = styles
                .get(&child)
                .filter(|s| s.marker_group.is_some() && s.overflow_scrollport)
            {
                if let Some(group) = scroll_marker_group(doc, child, scroller, bx) {
                    if scroller
                        .extra_properties
                        .get("scroll-marker-group")
                        .is_some_and(|v| v.starts_with("before"))
                    {
                        flat.insert(start, group);
                    } else {
                        flat.push(group);
                    }
                }
            }
        }
    }

    if let Some(after) = parent_style.and_then(|s| s.after.as_deref()) {
        if let Some(mut b) = build_pseudo_box(
            doc,
            styles,
            parent_id,
            after,
            GeneratedPseudo::After(parent_id),
            bx.generated_sizes,
        ) {
            apply_ch_lengths(&mut b, after, bx.measurer);
            flat.push(b);
        }
    }

    // A hidden, non-interactive generated tooltip must not turn an inline
    // into a block container. Elide it before anonymous line wrappers are
    // created. A style change (e.g. :hover) rebuilds its generated box.
    if parent_style.is_some_and(|s| {
        s.display == style::Display::Inline && (s.before.is_some() || s.after.is_some())
    }) {
        flat.retain(|child| {
            !(child.generated_pseudo.is_some()
                && child.style.opacity == 0.
                && child.style.pointer_events_none
                && is_out_of_flow(child, styles))
        });
    }

    if let Some(parent) = parent_style {
        if let Some(letter) = parent.first_letter.as_deref() {
            first_letter::apply(&mut flat, letter, parent, styles);
        }
    }

    // The surrounding formatting context groups these runs with their siblings.
    if parent_style.is_some_and(|s| s.display == style::Display::Contents) {
        return flat;
    }

    // Each element is a flex or grid item, including inline and replaced elements.
    // Only consecutive text runs need an anonymous item for line layout.
    if matches!(
        styles.get(&parent_id).map(|s| s.display),
        Some(
            style::Display::Flex
                | style::Display::InlineFlex
                | style::Display::Grid
                | style::Display::InlineGrid
        )
    ) {
        let mut items = Vec::new();
        let mut run = Vec::new();
        let grid = parent_style.is_some_and(|s| {
            matches!(s.display, style::Display::Grid | style::Display::InlineGrid)
        });
        let flush = |items: &mut Vec<LayoutBox>, run: &mut Vec<LayoutBox>| {
            // Grid discards whitespace-only anonymous items even when
            // the text was split into preserved lines. Keep real BRs.
            if run.iter().any(|b| match &b.content {
                BoxContent::Text(t) => {
                    (!grid && b.style.white_space.preserves_spaces())
                        || !t.bytes().all(|c| c.is_ascii_whitespace())
                }
                BoxContent::LineBreak if grid => b.node.is_none_or(|id| {
                    !matches!(
                        doc.get(id).data,
                        dom::NodeData::Text(_) | dom::NodeData::Cdata(_)
                    )
                }),
                _ => true,
            }) {
                let mut item = make_anonymous(std::mem::take(run));
                item.style.vertical_flow = item.children[0].style.vertical_flow;
                item.style.font_size = item.children[0].style.font_size;
                item.style.line_height = item.children[0].style.line_height;
                items.push(item);
            } else {
                run.clear();
            }
        };
        for child in flat {
            if matches!(child.content, BoxContent::Text(_) | BoxContent::LineBreak) {
                run.push(child);
            } else {
                flush(&mut items, &mut run);
                items.push(child);
            }
        }
        flush(&mut items, &mut run);
        return items;
    }

    if let Some(parent) = parent_style {
        crate::table::wrap_table_runs(&mut flat, parent, styles);
        // The table fix-up rules group this content into anonymous cells.
        // Wrapping preserved indentation in anonymous blocks here would
        // turn whitespace between rows and cells into extra tracks.
        if parent.white_space.preserves_spaces()
            && (matches!(
                parent.display,
                style::Display::Table
                    | style::Display::TableRow
                    | style::Display::TableRowGroup
                    | style::Display::TableHeaderGroup
                    | style::Display::TableFooterGroup
            ) || parent.display_detail == Some("inline-table"))
        {
            return flat;
        }
    }

    // Keep replaced boxes in sync with the block and flex layout dispatchers.
    // A positioned widget needs an anonymous wrapper around its inline siblings.
    let is_block_level = |b: &LayoutBox| match &b.content {
        BoxContent::Block => true,
        BoxContent::Image(_) | BoxContent::Widget(_) => image_is_block(b, styles),
        _ => false,
    };

    // If there are no block-level children, no anonymous wrapping is needed.
    let has_block = flat.iter().any(&is_block_level);
    let has_inline = flat.iter().any(|b| {
        // A lone `<br>` (LineBreak) between block siblings is inline-level content too: it must be
        // wrapped in an anonymous block so it generates a line box (an empty line of its line-height),
        // not laid out as a childless — hence zero-height — anonymous box.
        matches!(
            b.content,
            BoxContent::Inline | BoxContent::Text(_) | BoxContent::LineBreak
        ) || (matches!(b.content, BoxContent::Image(_) | BoxContent::Widget(_))
            && !image_is_block(b, styles))
    });
    if !(has_block && has_inline) {
        return flat;
    }

    // A positioned sibling can force an inline run into an anonymous
    // block. Its line-breaking policy still comes from the parent.
    let wrap_run = |run| {
        let mut anon = make_anonymous(run);
        if let Some(parent) = parent_style {
            // Spaces between atomic inlines use the surrounding font.
            anon.line_style_parent = Some(parent_id);
            anon.style.font_size = parent.font_size;
            anon.style.line_height = parent.line_height;
            anon.style.font_weight = parent.font_weight;
            anon.style.font_family = parent.font_family.as_deref().map(Box::from);
            anon.style.letter_spacing = parent.letter_spacing;
            anon.style.word_spacing = parent.word_spacing;
            anon.style.white_space = parent.white_space;
        }
        anon
    };
    // Mixed: wrap consecutive inline/text runs in anonymous block boxes.
    let mut out: Vec<LayoutBox> = Vec::new();
    let mut run: Vec<LayoutBox> = Vec::new();
    let nowrap = parent_style.is_some_and(|s| {
        matches!(
            s.white_space,
            style::WhiteSpace::Nowrap | style::WhiteSpace::Pre
        )
    });
    let mut pending = Vec::new();
    let mut flat = flat.into_iter().peekable();
    while let Some(b) = flat.next() {
        if is_block_level(&b) {
            // An out-of-flow box cannot introduce a soft wrap in the
            // middle of a word. Finish that inline run before placing the
            // right float against the last available line. A left float
            // must instead be known when the line's origin is calculated.
            if !run.is_empty() {
                let side = float_of(&b, styles);
                // A positioned box between an atomic inline and other
                // inline content cannot split their line. Keep its anchor
                // so its auto insets use the original insertion point.
                if is_out_of_flow(&b, styles)
                    && flat.peek().is_some_and(|next| !is_block_level(next))
                    && style_of(&b, styles).is_some_and(|s| !s.static_position_block)
                {
                    if let Some(anchor) = run
                        .last()
                        .filter(|item| {
                            matches!(
                                display_of(item, styles),
                                style::Display::InlineBlock
                                    | style::Display::InlineFlex
                                    | style::Display::InlineGrid
                            ) || matches!(
                                item.content,
                                BoxContent::Image(_) | BoxContent::Widget(_)
                            )
                        })
                        .and_then(|item| item.node)
                    {
                        let mut positioned = b;
                        positioned.static_after_inline = Some(anchor);
                        pending.push(positioned);
                        continue;
                    }
                }
                let positioned = is_out_of_flow(&b, styles)
                    && style_of(&b, styles).is_some_and(|s| {
                        (s.left.is_some() || s.right.is_some())
                            && (s.top.is_some() || s.bottom.is_some())
                    });
                // With both axes positioned the inline needs no static
                // cursor. It cannot break the line between two siblings.
                if positioned && flat.peek().is_some_and(|next| !is_block_level(next)) {
                    pending.push(b);
                    continue;
                }
                let joins = match (run.last(), flat.peek()) {
                    (Some(left), Some(right)) => continues_text_run(left, right),
                    _ => false,
                };
                if (positioned
                    || side != style::Float::None && clear_of(&b, styles) == style::Clear::None)
                    && (nowrap || joins)
                {
                    // A float embedded in an unbreakable inline travels
                    // with that run when the whole run wraps. Place it
                    // against the resulting line, after the break decision.
                    let unbreakable_inline =
                        nowrap && parent_style.is_some_and(|s| s.display == style::Display::Inline);
                    if (side == style::Float::Left && !unbreakable_inline) || run.iter().all(|item| {
                        matches!(&item.content, BoxContent::Text(text) if text.bytes().all(|c| c.is_ascii_whitespace()))
                    }) {
                        out.push(b);
                    } else {
                        pending.push(b);
                    }
                    continue;
                }
            }
            // A float whose margin box takes no horizontal space
            // does not break the adjacent inline run into separate lines.
            // Place it beside the run so both sides share a line box.
            let zero_width_float = !run.is_empty()
                && !run
                    .iter()
                    .any(|item| matches!(item.content, BoxContent::LineBreak))
                && style_of(&b, styles).is_some_and(|s| {
                    s.float != style::Float::None
                        && s.clear == style::Clear::None
                        && s.margin.left + s.margin.right <= 0.
                        && s.width_pct.is_none()
                        && (s.width.is_some()
                            || s.margin.left + s.margin.right < 0.
                            || (b.children.is_empty() && matches!(b.content, BoxContent::Block)))
                        && intrinsic_width(&b, styles, bx.measurer)
                            .max(crate::intrinsic::definite_min_border_width(&b, styles))
                            + s.margin.left
                            + s.margin.right
                            <= 0.
                });
            if !run.is_empty() && !zero_width_float {
                out.push(wrap_run(std::mem::take(&mut run)));
                out.append(&mut pending);
            }
            out.push(b);
        } else {
            run.push(b);
        }
    }
    if !run.is_empty() {
        out.push(wrap_run(run));
    }
    out.append(&mut pending);
    out
}

fn continues_text_run(left: &LayoutBox, right: &LayoutBox) -> bool {
    // Inline wrappers do not by themselves create line-break opportunities.
    let mut a = left;
    let mut b = right;
    while matches!(a.content, BoxContent::Inline) {
        let Some(last) = a.children.last() else {
            return false;
        };
        a = last;
    }
    while matches!(b.content, BoxContent::Inline) {
        let Some(first) = b.children.first() else {
            return false;
        };
        b = first;
    }
    let (BoxContent::Text(a), BoxContent::Text(b)) = (&a.content, &b.content) else {
        return false;
    };
    let mut chars = a.chars().rev();
    let (Some(prev), Some(next)) = (chars.next(), b.chars().next()) else {
        return false;
    };
    !prev.is_whitespace()
        && !next.is_whitespace()
        && !crate::linebreak::can_break_between(chars.next(), prev, next, right.style.word_break)
}

fn gradient_boxes(cs: &style::ComputedStyle) -> Vec<(BackgroundBox, BackgroundBox)> {
    let Some(gradient) = &cs.background_gradient else {
        return Vec::new();
    };
    let origin = cs.extra_properties.get("background-origin");
    let clip = cs.extra_properties.get("background-clip");
    if origin.is_none() && clip.is_none_or(|s| s == "text") {
        return Vec::new();
    }
    let boxes = |value: &str| match value.trim() {
        "padding-box" => BackgroundBox::Padding,
        "content-box" => BackgroundBox::Content,
        _ => BackgroundBox::Border,
    };
    let count = match gradient {
        style::Gradient::Layers(layers) => layers.len(),
        _ => 1,
    };
    let origins = origin
        .map_or("padding-box", String::as_str)
        .split(',')
        .map(boxes)
        .cycle();
    let clips = clip
        .map_or("border-box", String::as_str)
        .split(',')
        .map(boxes)
        .cycle();
    origins.zip(clips).take(count).collect()
}

/// Wrap inline children in an anonymous block box.
pub(crate) fn make_anonymous(children: Vec<LayoutBox>) -> LayoutBox {
    let mut anon = LayoutBox::new(BoxContent::Anonymous, PaintStyle::default(), None);
    anon.children = children;
    anon
}

/// Build the box for a replaced element (`<img>`) or a form control (`<input>`/`<textarea>`).
/// Returns `None` only for a zero-sized image (nothing to draw). Kept out of `build_box` (and
/// `#[inline(never)]`) so its locals don't enlarge the recursive box-builder stack frame.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_replaced_or_control(
    doc: &dom::Document,
    el: &dom::ElementData,
    id: dom::NodeId,
    cs: &style::ComputedStyle,
    intrinsic_sizes: &HashMap<dom::NodeId, (f32, f32)>,
    focused: Option<dom::NodeId>,
    measurer: &dyn TextMeasurer,
    replacement: Option<(f32, f32)>,
) -> Option<LayoutBox> {
    let out_of_flow = matches!(
        cs.position,
        style::Position::Absolute | style::Position::Fixed
    );
    let block_display = matches!(
        cs.display,
        style::Display::Block | style::Display::Flex | style::Display::Grid
    ) || (cs.display == style::Display::Inline && cs.display_block);
    let is_block = out_of_flow || block_display;

    // <img> / <canvas> / <svg>: a replaced box sized from CSS width/height and/or intrinsic dims.
    // <canvas> is a replaced element whose intrinsic size is its width/height attributes (default
    // 300x150); the engine rasterizes its display list into a bitmap and composites it like an img.
    // Resolve inline SVG attributes during box construction so synchronous script layout
    // sees live dimensions before the next engine render.
    if replacement.is_some()
        || el.tag.eq_ignore_ascii_case("img")
        || el.is_image_input()
        || el.tag.eq_ignore_ascii_case("video")
        || el.tag.eq_ignore_ascii_case("canvas")
        || el.tag.eq_ignore_ascii_case("svg")
        || el.tag.eq_ignore_ascii_case("object")
        || el.tag.eq_ignore_ascii_case("embed")
        || el.tag.eq_ignore_ascii_case("iframe")
    {
        let is_canvas = el.tag.eq_ignore_ascii_case("canvas");
        let is_frame = el.tag.eq_ignore_ascii_case("iframe")
            || (el.tag == "object"
                && doc.embedded_documents.contains_key(&id)
                && !intrinsic_sizes.contains_key(&id));
        // `<object>`/`<embed>` rendering an image/SVG resource behave like `<img>` for sizing: the
        // width/height attributes set the used size and a bitmap is supplied for the node id.
        let is_img = replacement.is_some()
            || el.tag.eq_ignore_ascii_case("img")
            || el.is_image_input()
            || el.tag.eq_ignore_ascii_case("video")
            || el.tag.eq_ignore_ascii_case("object")
            || el.tag.eq_ignore_ascii_case("embed")
            || is_frame;
        let intrinsic = if replacement.is_some() {
            replacement
        } else if is_frame {
            Some((300.0, 150.0))
        } else if is_canvas {
            // Prefer the explicit width/height attributes; fall back to the spec default 300x150.
            let aw = el
                .attrs
                .get("width")
                .and_then(|v| v.trim().parse::<f32>().ok());
            let ah = el
                .attrs
                .get("height")
                .and_then(|v| v.trim().parse::<f32>().ok());
            Some((aw.unwrap_or(300.0).max(1.0), ah.unwrap_or(150.0).max(1.0)))
        } else {
            intrinsic_sizes.get(&id).copied().or_else(|| {
                el.tag
                    .eq_ignore_ascii_case("svg")
                    .then(|| crate::svg::intrinsic_size(el))
            })
        };
        let size_contained = cs.contain_width && cs.contain_height && (is_img || is_canvas);
        // Resolve ch before deciding whether this image has a size
        // and before deriving an automatic height from its ratio.
        let css_w = cs
            .width_ch
            .map(|n| n * ch_advance(cs, measurer))
            .or(cs.width);
        let css_h = cs.height;
        let horizontal_edges =
            cs.padding.left + cs.padding.right + cs.border.left + cs.border.right;
        let vertical_edges = cs.padding.top + cs.padding.bottom + cs.border.top + cs.border.bottom;
        let border_box = cs.box_sizing == style::BoxSizing::BorderBox;
        let content_w = css_w.map(|width| {
            if border_box {
                (width - horizontal_edges).max(0.0)
            } else {
                width
            }
        });
        let content_h = css_h.map(|height| {
            if border_box {
                (height - vertical_edges).max(0.0)
            } else {
                height
            }
        });
        // Apply definite minimums before deriving the automatic axis.
        // A zero specified dimension can still produce a visible image.
        let minimum = |value: Option<f32>, min: Option<style::SizeConstraint>| {
            value.map(|v| match min {
                Some(style::SizeConstraint::Px(px)) => v.max(px),
                _ => v,
            })
        };
        let content_w = minimum(content_w, cs.min_width);
        let content_h = minimum(content_h, cs.min_height);
        let is_svg = el.tag.eq_ignore_ascii_case("svg");
        let svg_length = |name| crate::svg::attr(el, name).and_then(crate::svg::parse_len);
        let svg_ratio = if is_svg {
            let natural = crate::svg::intrinsic_ratio(el);
            if cs.aspect_ratio_auto {
                natural.or(cs.aspect_ratio)
            } else {
                cs.aspect_ratio.or(natural)
            }
        } else {
            None
        };
        // Size containment replaces both natural dimensions and removes
        // the natural ratio. An explicit preferred ratio still applies.
        let (cw, ch) = if size_contained && cs.aspect_ratio.is_none() {
            (
                content_w.or(cs.contain_intrinsic_width).unwrap_or_default(),
                content_h
                    .or(cs.contain_intrinsic_height)
                    .unwrap_or_default(),
            )
        } else if is_svg && cs.aspect_ratio.is_none() {
            let (iw, ih) = intrinsic.unwrap_or((300., 150.));
            match (content_w, content_h, svg_ratio) {
                (Some(w), None, Some(r)) => (w, w / r),
                (None, Some(h), Some(r)) => (h * r, h),
                (None, None, Some(r)) => match (svg_length("width"), svg_length("height")) {
                    (Some(w), _) => (w, w / r),
                    (_, Some(h)) => (h * r, h),
                    _ => (iw, ih),
                },
                _ => (content_w.unwrap_or(iw), content_h.unwrap_or(ih)),
            }
        } else if is_frame && cs.aspect_ratio.is_none() {
            (content_w.unwrap_or(300.0), content_h.unwrap_or(150.0))
        } else {
            match (
                css_w,
                css_h,
                cs.aspect_ratio,
                cs.aspect_ratio_auto && !size_contained,
            ) {
                (Some(width), None, Some(ratio), false) if ratio > 0.0 => {
                    if border_box {
                        (
                            (width - horizontal_edges).max(0.0),
                            (width / ratio - vertical_edges).max(0.0),
                        )
                    } else {
                        (width.max(0.0), (width / ratio).max(0.0))
                    }
                }
                (None, Some(height), Some(ratio), false) if ratio > 0.0 => {
                    if border_box {
                        (
                            (height * ratio - horizontal_edges).max(0.0),
                            (height - vertical_edges).max(0.0),
                        )
                    } else {
                        ((height * ratio).max(0.0), height.max(0.0))
                    }
                }
                _ => {
                    let attribute_intrinsic = if is_img {
                        el.attrs
                            .get("width")
                            .and_then(|width| width.trim().parse::<f32>().ok())
                            .zip(
                                el.attrs
                                    .get("height")
                                    .and_then(|height| height.trim().parse::<f32>().ok()),
                            )
                    } else {
                        None
                    };
                    let natural = if size_contained {
                        let w = cs.contain_intrinsic_width.unwrap_or_default();
                        Some((w, w / cs.aspect_ratio.unwrap_or(1.0)))
                    } else if cs.aspect_ratio_auto {
                        intrinsic
                            .or(attribute_intrinsic)
                            .or_else(|| cs.aspect_ratio.map(|ratio| (ratio, 1.0)))
                    } else {
                        intrinsic.or(attribute_intrinsic)
                    };
                    image_content_size(content_w, content_h, natural)
                }
            }
        };
        // A percentage minimum can give a zero-width frame a real viewport
        // once its containing block is known.
        if !size_contained && ((cw <= 0.0 && !(is_frame && cs.min_width.is_some())) || ch <= 0.0) {
            // No drawable bitmap and no explicit size. For <img> with alt text, lay out a small
            // box containing the alt string so a broken image isn't a 0×0 nothing.
            if is_img {
                if let Some(alt) = el.attrs.get("alt") {
                    let alt = collapse_whitespace(alt);
                    if !alt.is_empty() {
                        let mut aps = paint_style_of(cs);
                        if aps.font_size <= 0.0 {
                            aps.font_size = 16.0;
                        }
                        let mut bx = LayoutBox::new(BoxContent::Block, aps.clone(), Some(id));
                        // Percentage sizes resolve later in block layout. Keep unbreakable
                        // fallback text inside the image's used box once it has a size.
                        bx.style.clips_overflow = true;
                        bx.dimensions.margin = edges_of(cs.margin);
                        bx.dimensions.padding = edges_of(cs.padding);
                        bx.dimensions.border = edges_of(cs.border);
                        bx.children
                            .push(LayoutBox::new(BoxContent::Text(alt), aps, Some(id)));
                        return Some(bx);
                    }
                }
            }
            return None; // nothing known to draw; skip producing a box
        }
        let mut bx = LayoutBox::new(BoxContent::Image(id), paint_style_of(cs), Some(id));
        bx.style.is_iframe = is_frame;
        // Filter replaced pixels directly to avoid allocating a layer per icon.
        if let Some(extras) = bx.style.extras.as_mut() {
            bx.style.image_filters = extras.group_filters.take();
        }
        if (is_img || is_canvas || el.tag == "video") && !is_frame {
            bx.style.image_fit = match cs.extra_properties.get("object-fit").map(String::as_str) {
                Some("cover") => Some(ImageFit::Cover),
                Some("none") => Some(ImageFit::Natural),
                Some("scale-down") => Some(ImageFit::ScaleDown),
                Some("contain") => Some(ImageFit::Contain),
                _ => None,
            };
        }
        if size_contained {
            bx.style.auto_image_ratio = cs.aspect_ratio;
            bx.style.independent_image_axes = cs.aspect_ratio.is_none();
        } else if (el.tag.eq_ignore_ascii_case("img") || is_canvas)
            && ((css_h.is_none() && cs.width_pct.is_some())
                || (css_w.is_none() && cs.width_pct.is_none() && cs.height_pct.is_some()))
        {
            bx.style.auto_image_ratio = Some(if cs.aspect_ratio_auto {
                cw / ch
            } else {
                cs.aspect_ratio.unwrap_or(cw / ch)
            });
        }
        bx.style.is_svg = is_svg;
        bx.style.is_canvas = is_canvas;
        if is_svg {
            bx.style.auto_image_ratio = svg_ratio;
            bx.style.independent_image_axes = svg_ratio.is_none();
            bx.style.svg_ratio_only = svg_ratio.is_some()
                && svg_length("width").is_none()
                && svg_length("height").is_none();
        }
        bx.style.is_video_poster = el.tag.eq_ignore_ascii_case("video");
        bx.dimensions.margin = edges_of(cs.margin);
        bx.dimensions.padding = edges_of(cs.padding);
        bx.dimensions.border = edges_of(cs.border);
        bx.dimensions.content.width = cw;
        bx.dimensions.content.height = ch;
        return Some(bx);
    }

    let content = if is_block {
        BoxContent::Block
    } else {
        BoxContent::Inline
    };
    let ps = paint_style_of(cs);
    let mut bx = LayoutBox::new(content, ps.clone(), Some(id));
    bx.dimensions.margin = edges_of(cs.margin);
    bx.dimensions.padding = edges_of(cs.padding);
    bx.dimensions.border = edges_of(cs.border);

    // <progress> / <meter>: a horizontal bar widget (track + proportional fill). Sized to a
    // conventional 160×16 (honoring any explicit CSS width/height); the painter draws the bar.
    if el.tag.eq_ignore_ascii_case("progress") || el.tag.eq_ignore_ascii_case("meter") {
        let is_progress = el.tag.eq_ignore_ascii_case("progress");
        let kind = if is_progress {
            WidgetKind::Progress {
                fraction: bar_fraction(el, true),
                native: !cs
                    .extra_properties
                    .get("appearance")
                    .is_some_and(|v| v == "none"),
            }
        } else {
            WidgetKind::Meter {
                fraction: bar_fraction(el, false).unwrap_or(0.0),
            }
        };
        size_widget_box(&mut bx, cs, 160.0, 16.0);
        bx.content = BoxContent::Widget(kind);
        return Some(bx);
    }

    let input_ty = el
        .attrs
        .get("type")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let is_input = el.tag.eq_ignore_ascii_case("input");

    // Checkbox / radio: a small (~13px) drawn box/circle reflecting the checked state. Drawn by the
    // painter (the ☑/☐/●/○ code points aren't in the bundled font), keeping the existing toggle.
    if is_input && (input_ty == "checkbox" || input_ty == "radio") {
        let checked = doc.input_checked(id);
        let switch = input_ty == "checkbox" && el.attrs.contains_key("switch");
        let kind = if switch {
            WidgetKind::Switch { checked }
        } else if input_ty == "checkbox" {
            WidgetKind::Checkbox { checked }
        } else {
            WidgetKind::Radio { checked }
        };
        size_widget_box(&mut bx, cs, if switch { 26. } else { 13. }, 13.);
        bx.content = BoxContent::Widget(kind);
        return Some(bx);
    }

    // <input type=range>: a horizontal slider (track + thumb) at the value's position.
    if is_input && input_ty == "range" {
        size_widget_box(&mut bx, cs, 129.0, 21.0);
        bx.content = BoxContent::Widget(WidgetKind::Range {
            fraction: range_fraction(el),
        });
        return Some(bx);
    }

    // <input type=color>: a small swatch filled with the chosen color (default #000000).
    if is_input && input_ty == "color" {
        let rgb = el
            .current_value()
            .and_then(parse_hex_color)
            .unwrap_or((0, 0, 0));
        size_widget_box(&mut bx, cs, 44.0, 23.0);
        bx.content = BoxContent::Widget(WidgetKind::Color { rgb });
        return Some(bx);
    }

    if el.tag == "select" && doc.list_box_rows(id).is_some() {
        bx.style.clips_overflow = true;
        let selected = doc
            .selected_options(id)
            .into_iter()
            .collect::<std::collections::HashSet<_>>();
        let mut row = ps;
        clear_box_effects(&mut row);
        row.white_space = style::WhiteSpace::Nowrap;
        row.display_block = true;
        for option in doc.select_options(id) {
            let mut style = row.clone();
            if selected.contains(&option) {
                style.background_color = Some((25, 103, 210));
                style.background_alpha = 255;
                style.color = (255, 255, 255);
            }
            if doc.control_disabled(option) {
                style.color = (120, 120, 120);
            }
            let mut item = LayoutBox::new(BoxContent::Block, style.clone(), Some(option));
            style.background_color = None;
            style.display_block = false;
            item.children.push(LayoutBox::new(
                BoxContent::Text(option_label(doc, option)),
                style,
                Some(option),
            ));
            bx.children.push(item);
        }
        return Some(bx);
    }

    // <select>: render as a single-line dropdown control showing the selected option's label
    // plus a trailing dropdown arrow. The <option>/<optgroup> children are NOT laid out (the
    // caller stops recursing for <select>), so only the chosen label shows.
    if el.tag.eq_ignore_ascii_case("select") {
        let label = selected_option_text(doc, id);
        let mut sps = ps;
        if sps.font_size <= 0.0 {
            sps.font_size = 13.0;
        }
        // The indicator stays at the inline end even for short labels.
        bx.style.white_space = style::WhiteSpace::Nowrap;
        sps.white_space = style::WhiteSpace::Nowrap;
        bx.children.push(LayoutBox::new(
            BoxContent::Text(label),
            sps.clone(),
            Some(id),
        ));
        if !cs
            .extra_properties
            .get("appearance")
            .is_some_and(|v| v == "none")
        {
            bx.children
                .push(LayoutBox::new(BoxContent::Text("▾".into()), sps, None));
        }
        return Some(bx);
    }

    // Text-like control: render its value/placeholder (and, when focused, a caret bar).
    let textarea_default = if el.tag.eq_ignore_ascii_case("textarea") {
        bx.textarea_grid = Some((control_count(el, "cols", 20), control_count(el, "rows", 2)));
        bx.style.clips_overflow = true;
        textarea_text_content(doc, id)
    } else {
        String::new()
    };
    if is_input && input_ty == "file" {
        // The chooser and its filename are distinct labels. Their order
        // follows the control's inline direction, not the labels' script.
        let mut text = ps;
        clear_box_effects(&mut text);
        text.white_space = style::WhiteSpace::Nowrap;
        let labels = if cs.used_direction() == style::Direction::Rtl {
            ["No file chosen", " Choose File"]
        } else {
            ["Choose File", " No file chosen"]
        };
        for label in labels {
            bx.children.push(LayoutBox::new(
                BoxContent::Text(label.into()),
                text.clone(),
                Some(id),
            ));
        }
        return Some(bx);
    }
    if let Some(label) = input_display_text(el, &textarea_default) {
        let text_field = is_caret_field(el);
        let caret = focused == Some(id) && text_field;
        if caret {
            bx.style.text_ellipsis = None;
        }
        // A submit control's value is one label, even when author styles
        // make its outer box inline-flex. Only editors have a size attribute.
        let single_line =
            is_input && (text_field || matches!(input_ty.as_str(), "submit" | "button" | "reset"));
        let mut ps = ps;
        if single_line {
            // The field paints its decoration once for both the text and caret.
            clear_box_effects(&mut ps);
            // A value or placeholder is one unwrapped line, even in a narrow flex item.
            ps.white_space = style::WhiteSpace::Pre;
            bx.style.clips_overflow = true;
            bx.style.is_single_line_input = true;
            if text_field && (input_ty != "number" || bx.style.vertical_flow) {
                bx.input_size = Some((control_count(el, "size", 20), input_ty == "search"));
            }
        }
        // A hint remains visible until the first character is entered. Keep
        // placeholder styling separate from the caret and the actual value.
        let hint = text_field && label.is_empty();
        let mut text_style = ps.clone();
        let show_text = if hint {
            // The control itself paints the background behind both hint and caret.
            text_style.background_color = None;
            if let Some(color) = cs.placeholder_color {
                text_style.color = (color.r, color.g, color.b);
                text_style.opacity *= color.a as f32 / 255.;
            }
            el.attrs.get("placeholder").cloned().unwrap_or_default()
        } else {
            label
        };
        if single_line && show_text.is_empty() && !caret {
            // Reserve the field's line height without adding placeholder or selection text.
            bx.children
                .push(LayoutBox::new(BoxContent::LineBreak, ps.clone(), None));
        } else if (bx.textarea_grid.is_some() || (single_line && !text_field))
            && text_style.white_space.preserves_spaces()
        {
            push_preserved_lines(
                id,
                &show_text,
                &text_style,
                cs.text_transform,
                &mut bx.children,
            );
        } else if !show_text.is_empty() {
            bx.children.push(LayoutBox::new(
                BoxContent::Text(show_text),
                text_style,
                Some(id),
            ));
        }
        if caret {
            // The insertion point paints over the line without advancing it.
            let mut cbx = LayoutBox::new(BoxContent::Caret, ps, Some(id));
            cbx.dimensions.content.width = 1.0;
            cbx.dimensions.margin.right = -cbx.dimensions.content.width;
            if hint && !bx.children.is_empty() {
                bx.children.insert(0, cbx);
            } else {
                bx.children.push(cbx);
            }
        }
        return Some(bx);
    }

    // Any other input type (hidden/file/color/range/date…): a styled, empty box (matching the old
    // fall-through to generic element layout — inputs are void, so there are no children to add).
    Some(bx)
}

/// Generated boxes are anonymous, with their originating node used for
/// text hit testing. Construct the same display type as an ordinary element.
pub(crate) fn build_pseudo_box(
    doc: &dom::Document,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    originating: dom::NodeId,
    cs: &style::ComputedStyle,
    pseudo: GeneratedPseudo,
    sizes: &HashMap<BoxOrigin, (f32, f32)>,
) -> Option<LayoutBox> {
    if cs.display_none {
        return None;
    }
    let content_str = cs.content.clone().unwrap_or_default();
    let block_display = is_block_level_display(cs.display)
        || (cs.display == style::Display::Inline && cs.display_block);
    let positioned = matches!(
        cs.position,
        style::Position::Absolute | style::Position::Fixed
    );
    // Floated pseudo-elements are blockified even with empty content.
    let content = if block_display || positioned || cs.float != style::Float::None {
        BoxContent::Block
    } else {
        BoxContent::Inline
    };
    let mut ps = paint_style_of(cs);
    // Non-atomic inline generated text participates in the principal
    // line's flow. Block pseudos retain their own computed writing mode.
    if !block_display && !positioned && doc.get(originating).parent == Some(doc.root()) {
        if let (_, Some(flow)) = principal_style(doc, styles) {
            ps.vertical_flow = flow.writing_mode != style::WritingMode::HorizontalTb;
            ps.text_orientation = matches!(
                flow.writing_mode,
                style::WritingMode::VerticalLr | style::WritingMode::VerticalRl
            )
            .then_some(cs.text_orientation);
            ps.inline_reversed = flow.writing_mode.inline_reversed(flow.used_direction());
        }
    }
    if cs.position == style::Position::Relative && cs.display == style::Display::Inline {
        ps.relative_pseudo = match pseudo {
            GeneratedPseudo::Before(_) => Some(RelativePseudo::Before),
            GeneratedPseudo::After(_) => Some(RelativePseudo::After),
            _ => None,
        };
    }
    let mut bx = LayoutBox::new(content, ps.clone(), None);
    bx.generated_pseudo = Some(pseudo);
    // Preserve image identity for URL-only generated content as well as
    // the indexed image fragments within a mixed text and image value.
    let single_image = match pseudo {
        BoxOrigin::Before(id) => Some(BoxOrigin::BeforeImage(id, 0)),
        BoxOrigin::After(id) => Some(BoxOrigin::AfterImage(id, 0)),
        _ => None,
    };
    if let Some((origin, size)) = single_image
        .filter(|_| cs.generated_images.is_empty() && cs.content_image_url().is_some())
        .and_then(|origin| {
            sizes
                .get(&origin)
                .copied()
                .or_else(|| cs.width.zip(cs.height))
                .map(|size| (origin, size))
        })
    {
        bx.generated_pseudo = Some(origin);
        let (w, h) = image_content_size(cs.width, cs.height, Some(size));
        bx.content = BoxContent::Image(originating);
        bx.dimensions.content.width = w;
        bx.dimensions.content.height = h;
        if h > 0. {
            bx.style.auto_image_ratio = Some(w / h);
        }
    }
    bx.dimensions.margin = edges_of(cs.margin);
    bx.dimensions.padding = edges_of(cs.padding);
    bx.dimensions.border = edges_of(cs.border);
    // Columns contribute track geometry, but never generate text boxes.
    if matches!(
        cs.display,
        style::Display::TableColumn | style::Display::TableColumnGroup
    ) {
        return Some(bx);
    }
    if cs.is_list_item() {
        push_li_marker(doc, originating, cs, styles, &mut bx.children, None);
    }
    // A generated block paints its own background and compositing
    // effects. Its anonymous text runs inherit only the text styling.
    if matches!(bx.content, BoxContent::Block)
        || matches!(
            pseudo,
            BoxOrigin::ColumnMarker(..) | BoxOrigin::ScrollMarker(..) | BoxOrigin::ScrollButton(..)
        )
    {
        clear_box_effects(&mut ps);
    }
    let push_text = |text: &str, children: &mut Vec<LayoutBox>| {
        if cs.white_space.preserves_newlines() {
            push_preserved_lines(originating, text, &ps, cs.text_transform, children);
        } else if !text.is_empty() {
            children.push(LayoutBox::new(
                BoxContent::Text(apply_text_transform(text, cs.text_transform)),
                ps.clone(),
                Some(originating),
            ));
        }
    };
    let mut start = 0;
    for (index, (at, _)) in cs.generated_images.iter().enumerate() {
        let origin = match pseudo {
            GeneratedPseudo::Before(id) => BoxOrigin::BeforeImage(id, index),
            GeneratedPseudo::After(id) => BoxOrigin::AfterImage(id, index),
            _ => continue,
        };
        let Some(&(width, height)) = sizes.get(&origin) else {
            continue;
        };
        let Some(text) = content_str.get(start..*at) else {
            continue;
        };
        push_text(text, &mut bx.children);
        start = *at;
        // Anonymous replaced children have independent image pixels and no
        // decorations from the containing pseudo-element.
        let mut image_style = ps.clone();
        clear_box_effects(&mut image_style);
        let mut image = LayoutBox::new(BoxContent::Image(originating), image_style, None);
        image.generated_pseudo = Some(origin);
        image.dimensions.content.width = width;
        image.dimensions.content.height = height;
        bx.children.push(image);
    }
    push_text(&content_str[start..], &mut bx.children);
    // Direct text in generated flex and grid containers gets an
    // anonymous item, just as in a DOM-backed formatting context.
    if matches!(
        cs.display,
        style::Display::Flex
            | style::Display::InlineFlex
            | style::Display::Grid
            | style::Display::InlineGrid
    ) && !bx.children.is_empty()
        && bx
            .children
            .iter()
            .all(|c| matches!(c.content, BoxContent::Text(_) | BoxContent::LineBreak))
    {
        let children = std::mem::take(&mut bx.children);
        let mut item = make_anonymous(children);
        item.style = ps;
        bx.children.push(item);
    }
    Some(bx)
}

/// Resolve character lengths after font selection, including controls that
/// return before the ordinary element box is built.
pub(crate) fn ch_advance(cs: &style::ComputedStyle, measurer: &dyn TextMeasurer) -> f32 {
    if matches!(
        cs.writing_mode,
        style::WritingMode::VerticalRl | style::WritingMode::VerticalLr
    ) && cs.text_orientation == style::TextOrientation::Upright
    {
        return cs.font_size;
    }
    let advance = measurer.text_width("0", cs.font_size, cs.font_weight, cs.font_family.as_deref());
    if advance > 0. {
        advance
    } else {
        cs.font_size * 0.5
    }
}

fn apply_ch_lengths(bx: &mut LayoutBox, cs: &style::ComputedStyle, measurer: &dyn TextMeasurer) {
    let expression = cs
        .width_math
        .as_deref()
        .filter(|v| v.contains("ch") && !v.contains('%'));
    if cs.height_ch.is_some()
        || cs.min_height_ch.is_some()
        || cs.max_height_ch.is_some()
        || cs.width_ch.is_some()
        || cs.max_width_ch.is_some()
        || cs.padding_ch != [0.; 4]
        || cs.border_ch != [0.; 4]
        || cs.margin_ch != [0.; 4]
        || expression.is_some()
    {
        let ch = ch_advance(cs, measurer);
        bx.ch_advance = Some(ch);
        bx.measured_ch_width = cs.width_ch.map(|n| n * ch).or_else(|| {
            let mut metrics = style::math::Metrics::current(cs.font_size);
            metrics.ch = Some(ch as f64);
            metrics.length(expression?, None).map(|w| w.max(0.))
        });
        bx.measured_ch_height = cs.height_ch.map(|n| n * ch);
        bx.measured_ch_max_width = cs.max_width_ch.map(|n| n * ch);
        // The cascade had only the half-em fallback. Correct the physical
        // padding once the font and its writing orientation are available.
        let [t, r, b, l] = cs.padding_ch;
        let delta = ch - cs.font_size * 0.5;
        bx.dimensions.padding.top += t * delta;
        bx.dimensions.padding.right += r * delta;
        bx.dimensions.padding.bottom += b * delta;
        bx.dimensions.padding.left += l * delta;
        let border = &mut bx.dimensions.border;
        for (edge, count) in [
            &mut border.top,
            &mut border.right,
            &mut border.bottom,
            &mut border.left,
        ]
        .into_iter()
        .zip(cs.border_ch)
        {
            if *edge > 0. && count > 0. {
                *edge = count * ch;
            }
        }
        let [t, r, b, l] = cs.margin_ch;
        bx.dimensions.margin.top += t * ch;
        bx.dimensions.margin.right += r * ch;
        bx.dimensions.margin.bottom += b * ch;
        bx.dimensions.margin.left += l * ch;
    }
}

/// A leading float does not itself form the first line. If it was lifted
/// through an inline, it still inherits from the inline's first fragment.
fn inherit_inline_float_color(
    doc: &dom::Document,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    block: dom::NodeId,
    float: &mut LayoutBox,
    color: style::Rgba,
) {
    let Some(mut ancestor) = float.node.and_then(|id| doc.get(id).parent) else {
        return;
    };
    if ancestor == block {
        return;
    }
    while ancestor != block {
        if !styles
            .get(&ancestor)
            .is_some_and(|s| s.display == style::Display::Inline && !s.color_explicit)
        {
            return;
        }
        let Some(parent) = doc.get(ancestor).parent else {
            return;
        };
        ancestor = parent;
    }
    let mut stack = vec![float];
    while let Some(item) = stack.pop() {
        if style_of(item, styles).is_some_and(|s| s.color_explicit) {
            continue;
        }
        item.style.color = (color.r, color.g, color.b);
        item.style.color_alpha = color.a;
        stack.extend(&mut item.children);
    }
}

/// Build the box (or boxes) for a single DOM node, pushing into `out`. May push nothing
/// (hidden / non-rendered / empty text) or several (an inline element contributes its own
/// box; its rendered text/children become that box's children).
pub(crate) fn build_box(
    doc: &dom::Document,
    id: dom::NodeId,
    layout_parent: Option<dom::NodeId>,
    bx_ctx: &BuildCtx,
    out: &mut Vec<LayoutBox>,
) {
    let styles = bx_ctx.styles;
    let intrinsic_sizes = bx_ctx.intrinsic_sizes;
    let focused = bx_ctx.focused;
    let node = doc.get(id);
    match &node.data {
        dom::NodeData::Text(text) | dom::NodeData::Cdata(text) => {
            // Under `white-space: pre`/`pre-wrap` (inherited from the nearest element), spaces and
            // newlines are PRESERVED: emitted as `Text` runs split by `LineBreak`s (helper keeps
            // this recursive frame small). The runs carry `white_space` so inline layout doesn't
            // re-collapse them.
            let ws = nearest_element_white_space(doc, id, styles);
            if ws.preserves_newlines() {
                push_pre_text(doc, id, text, styles, bx_ctx.measurer, out);
                return;
            }
            // Do not turn indentation into a line box. Keep just the
            // pending separator when whitespace follows an atomic inline.
            if !text.is_empty() && text.as_bytes().iter().all(u8::is_ascii_whitespace) {
                if let Some(prev) = out.last_mut().filter(|b| {
                    let display = display_of(b, styles);
                    matches!(b.content, BoxContent::Image(_) | BoxContent::Widget(_))
                        || crate::table::is_table_part(display)
                        || matches!(
                            display,
                            style::Display::InlineBlock
                                | style::Display::InlineFlex
                                | style::Display::InlineGrid
                        )
                }) {
                    prev.trailing_space = true;
                    return;
                }
            }
            let collapsed = collapse_whitespace(text);
            if collapsed.is_empty() {
                // The separator belongs to the parent, not the preceding
                // inline. Do not give zero-width indentation the font of a
                // larger descendant when folding it into the previous run.
                if node
                    .parent
                    .and_then(|parent| styles.get(&parent))
                    .is_some_and(|s| {
                        s.font_size == 0. && s.letter_spacing == 0. && s.word_spacing == 0.
                    })
                {
                    return;
                }
                // An inline consisting only of whitespace can still separate
                // two siblings of the wrapper. Defer that decision until its
                // contents share a line with those siblings.
                if out.is_empty()
                    && !text.is_empty()
                    && node
                        .parent
                        .and_then(|p| styles.get(&p))
                        .is_some_and(|s| s.display == style::Display::Inline && !s.display_block)
                {
                    out.push(LayoutBox::new(
                        BoxContent::Text(" ".into()),
                        nearest_element_style(doc, id, styles, bx_ctx.measurer),
                        Some(id),
                    ));
                    return;
                }
                // Preserve a separator between inline runs without generating
                // an anonymous line box for indentation between blocks.
                let mut previous = out.last_mut();
                while let Some(b) = previous {
                    match &mut b.content {
                        // A separator following the closing border is
                        // outside that decoration, even if it later
                        // collapses with a space inside the inline.
                        BoxContent::Inline if b.dimensions.border != Edges::default() => {
                            out.push(LayoutBox::new(
                                BoxContent::Text(" ".into()),
                                nearest_element_style(doc, id, styles, bx_ctx.measurer),
                                Some(id),
                            ));
                            break;
                        }
                        BoxContent::Inline => {
                            // Empty ::after content (e.g. no-close-quote)
                            // must not eat the following separator.
                            previous = b.children.iter_mut().rev().find(|child| {
                                child.generated_pseudo.is_none() || !child.children.is_empty()
                            });
                        }
                        BoxContent::Text(_)
                            if b.style.white_space != ws || b.style.background_color.is_some() =>
                        {
                            // The following indentation belongs to the normal
                            // parent. Folding into a different white-space mode
                            // changes wrapping and may extend a colored inline.
                            out.push(LayoutBox::new(
                                BoxContent::Text(" ".into()),
                                nearest_element_style(doc, id, styles, bx_ctx.measurer),
                                Some(id),
                            ));
                            break;
                        }
                        BoxContent::Text(t) if !text.is_empty() && !t.ends_with(' ') => {
                            t.push(' ');
                            break;
                        }
                        _ => break,
                    }
                }
                return;
            }
            // Text nodes inherit paint info from the nearest element ancestor; the cascade
            // stores a style for elements only, so look up the parent element's style.
            let ps = nearest_element_style(doc, id, styles, bx_ctx.measurer);
            // Apply text-transform (inherited from the nearest element) to the rendered string so
            // the transformed text is what gets measured + painted.
            let transform = nearest_element_text_transform(doc, id, styles);
            let continues = transform == style::TextTransform::Capitalize
                && !text.starts_with(char::is_whitespace)
                && continues_word(doc, id, styles);
            let turkic = !matches!(
                transform,
                style::TextTransform::None | style::TextTransform::MathAuto
            ) && collapsed.contains(['i', 'I', 'İ'])
                && style::element_lang(doc, id).is_some_and(|lang| {
                    let lang = lang.split('-').next().unwrap_or_default();
                    lang.eq_ignore_ascii_case("tr") || lang.eq_ignore_ascii_case("az")
                });
            let mut transformed = transform_text(&collapsed, transform, continues, turkic);
            // Keep one pending separator for inline layout. Only a following item
            // on the same line can consume it.
            if text.starts_with(|c: char| c.is_ascii_whitespace()) {
                transformed.insert(0, ' ');
            }
            if text.ends_with(|c: char| c.is_ascii_whitespace()) {
                transformed.push(' ');
            }
            let tb = LayoutBox::new(BoxContent::Text(transformed), ps, Some(id));
            out.push(tb);
        }
        dom::NodeData::Element(el) => {
            if is_non_rendered_tag(&el.tag) {
                return;
            }
            let cs = match styles.get(&id) {
                Some(cs) => cs,
                None => return,
            };
            if cs.display_none {
                return;
            }
            if cs.display == style::Display::Contents {
                out.extend(grow_stack(|| {
                    build_children(doc, id, layout_parent, bx_ctx)
                }));
                return;
            }
            // <br>: a forced line break. Emit a LineBreak box (inline-level, no glyphs); inline
            // layout ends the current line and starts a new one when it sees it.
            if el.tag.eq_ignore_ascii_case("wbr") {
                out.push(LayoutBox::new(
                    BoxContent::Text("\u{200b}".into()),
                    paint_style_of(cs),
                    Some(id),
                ));
                return;
            }
            // BR behaves as a generated newline unless an author supplies
            // replacement content for ::before.
            if el.tag.eq_ignore_ascii_case("br") && cs.before.is_none() {
                out.push(LayoutBox::new(
                    BoxContent::LineBreak,
                    paint_style_of(cs),
                    Some(id),
                ));
                return;
            }
            // Replaced elements (<img>) and form controls (<input>/<textarea>) build a dedicated
            // box (image / glyph / value text). Handled in a non-recursive helper so this frame —
            // which recurses for deep DOM nesting — stays small.
            let replacement = bx_ctx.content_size(id, cs);
            if replacement.is_some() || el.tag.eq_ignore_ascii_case("img")
                || (el.tag.eq_ignore_ascii_case("video") && intrinsic_sizes.contains_key(&id))
                || el.tag.eq_ignore_ascii_case("canvas")
                || el.tag.eq_ignore_ascii_case("svg")
                // An unavailable object with fallback content participates in
                // normal flow. Its descendants can include other objects.
                || (el.tag.eq_ignore_ascii_case("object")
                    && (intrinsic_sizes.contains_key(&id) || doc.embedded_documents.contains_key(&id) || doc.get(id).children.is_empty()))
                || el.tag.eq_ignore_ascii_case("embed")
                || el.tag.eq_ignore_ascii_case("iframe")
                || el.tag.eq_ignore_ascii_case("input")
                || el.tag.eq_ignore_ascii_case("textarea")
                || el.tag.eq_ignore_ascii_case("select")
                || el.tag.eq_ignore_ascii_case("progress")
                || el.tag.eq_ignore_ascii_case("meter")
            {
                if let Some(mut produced) = build_replaced_or_control(
                    doc,
                    el,
                    id,
                    cs,
                    intrinsic_sizes,
                    focused,
                    bx_ctx.measurer,
                    replacement,
                ) {
                    if let Some(size) = bx_ctx.vector_sizes.get(&id) {
                        produced.style.svg_ratio_only = size.width.is_none()
                            && size.height.is_none()
                            && (size.ratio.is_some()
                                || matches!(el.tag.as_str(), "object" | "embed"));
                        let ratio = if cs.aspect_ratio_auto {
                            size.ratio.or(cs.aspect_ratio)
                        } else {
                            cs.aspect_ratio.or(size.ratio)
                        };
                        produced.style.auto_image_ratio = ratio;
                        produced.style.independent_image_axes = ratio.is_none();
                        // A sampled SVG with no intrinsic aspect ratio cannot
                        // transfer a specified dimension to the other axis.
                        if let (Some(width), Some(height), Some(ratio)) =
                            (size.width, size.height, size.ratio)
                        {
                            let rect = &mut produced.dimensions.content;
                            if cs.width.is_none() && cs.width_pct.is_none() {
                                rect.width = width;
                            }
                            if cs.height.is_none() && cs.height_pct.is_none() {
                                rect.height = if height == 0. { width / ratio } else { height };
                            }
                        } else if ratio.is_none() {
                            let rect = &mut produced.dimensions.content;
                            if cs.width.is_none() && cs.width_ch.is_none() {
                                rect.width = size.width.unwrap_or(300.);
                            }
                            if cs.height.is_none() {
                                rect.height = size.height.unwrap_or(150.);
                            }
                        }
                    }
                    if el.tag == "select" {
                        // The closed control paints only one label, but its intrinsic
                        // width must accommodate every option, including optgroups.
                        let measure = |text: &str| {
                            crate::inline::run_width(bx_ctx.measurer, text, &produced.style)
                        };
                        let widest = doc
                            .select_options(id)
                            .into_iter()
                            .map(|option| measure(&option_label(doc, option)))
                            .fold(0.0, f32::max);
                        produced.select_width = Some(
                            widest
                                + if doc.list_box_rows(id).is_some() {
                                    17.
                                } else if cs
                                    .extra_properties
                                    .get("appearance")
                                    .is_some_and(|v| v == "none")
                                {
                                    0.
                                } else {
                                    measure("  ▾").max(20.)
                                },
                        );
                    }
                    if produced.input_size.is_some()
                        || produced.textarea_grid.is_some()
                        || matches!(produced.content, BoxContent::Image(_))
                    {
                        apply_ch_lengths(&mut produced, cs, bx_ctx.measurer);
                    }
                    out.push(produced);
                }
                // For these tags we never fall through to generic element layout (img has no
                // rendered children; inputs/textareas render their value, not their DOM subtree;
                // a <select> renders only the selected option's label, not its <option> subtree).
                // A `None` from the helper (e.g. a zero-sized image, or `type=hidden`) drops the box.
                return;
            }
            // A box is block-level in its parent's flow if it generates a block-level box
            // (Block/Flex/Grid) or is out-of-flow (Absolute/Fixed are treated as block-level
            // so they aren't merged into inline runs). Inline / inline-block / inline-flex /
            // inline-grid are inline-level.
            let out_of_flow = matches!(
                cs.position,
                style::Position::Absolute | style::Position::Fixed
            );
            // Honor the legacy `display_block` flag too, so styles constructed the old way (only
            // `display_block: true`, `display` left at its Inline default) still lay out as blocks.
            let block_display = is_block_level_display(cs.display)
                || (cs.display == style::Display::Inline && cs.display_block);
            let is_block = out_of_flow || block_display;
            let content = if is_block {
                BoxContent::Block
            } else {
                BoxContent::Inline
            };
            // Build children FIRST (the deep recursion happens here) so this element's large
            // `LayoutBox` is not alive on the stack during descent — keeps the recursive frame small.
            let mut children = grow_stack(|| build_children(doc, id, Some(id), bx_ctx));
            let mut trailing_floats = Vec::new();
            // Lift leading floats through plain inline wrappers so the surrounding
            // block can wrap text alongside them, including linked images.
            if cs.display == style::Display::Inline
                && !is_block
                && cs.position == style::Position::Static
                && cs.float == style::Float::None
                && !children.is_empty()
                && cs.opacity == 1.
                && cs.transform.is_none()
                && cs.translate.is_none()
                && node.parent.and_then(|p| styles.get(&p)).is_some_and(|s| {
                    matches!(
                        s.display,
                        style::Display::Block
                            | style::Display::Inline
                            | style::Display::InlineBlock
                            | style::Display::TableCell
                            | style::Display::TableRow
                    )
                })
            {
                // The outer block owns the float band. A trailing float
                // follows the inline and may still share its last line.
                if children.len() > 1
                    && matches!(children[0].content, BoxContent::Anonymous)
                    && children[1..]
                        .iter()
                        .all(|c| float_of(c, styles) != style::Float::None)
                {
                    trailing_floats = children.split_off(1);
                    children = children.pop().unwrap().children;
                }
                let count = children
                    .iter()
                    .take_while(|child| {
                        matches!(
                            child.content,
                            BoxContent::Block | BoxContent::Image(_) | BoxContent::Widget(_)
                        ) && float_of(child, styles) != style::Float::None
                    })
                    .count();
                if count == children.len() {
                    out.append(&mut children);
                    // Decorations belong to the empty inline itself and
                    // must not change the float's containing block.
                    if cs.padding == style::Edges::default()
                        && cs.margin == style::Edges::default()
                        && cs.border == style::Edges::default()
                    {
                        return;
                    }
                }
                // Undo the anonymous wrapper created by mixing floats and inline text.
                if count != 0
                    && count + 1 == children.len()
                    && matches!(children[count].content, BoxContent::Anonymous)
                {
                    let run = children.pop().unwrap();
                    out.extend(children);
                    children = run.children;
                }
            }
            // Keep the block container fallback for positioned wrappers and
            // independent formatting contexts that cannot be lifted into their parent.
            let block_in_inline = cs.display == style::Display::Inline
                && matches!(content, BoxContent::Inline)
                && children.iter().any(|c| {
                    // A positioned replaced child also needs the block layout
                    // pass to resolve insets, even after an inline is split.
                    matches!(c.content, BoxContent::Block)
                        || (matches!(c.content, BoxContent::Image(_) | BoxContent::Widget(_))
                            && is_out_of_flow(c, styles))
                });
            let content = if block_in_inline {
                BoxContent::Block
            } else {
                content
            };
            // Assemble this element's box after recursion unwinds.
            let mut ps = paint_style_of(cs);
            ps.auto_scrollbar = bx_ctx.auto_scrollbars.get(&id).copied().unwrap_or_default();
            if let Some(n) = cs.line_height_ch {
                ps.line_height = Some(n * ch_advance(cs, bx_ctx.measurer));
            }
            // CSS Overflow §3.3: the viewport already clips the rendered page. Applying
            // propagated overflow again at a short root/body would cut off overlays
            // and exclude them from pointer hit testing.
            let mut propagated_body = false;
            if ps.has_overflow_clip() || doc.quirks_mode {
                let at_root = node.parent == Some(doc.root());
                let primary_body = el.tag.eq_ignore_ascii_case("body")
                    && node.parent.is_some_and(|parent| {
                        let root = doc.get(parent);
                        root.parent == Some(doc.root())
                            && matches!(&root.data, dom::NodeData::Element(e) if e.tag.eq_ignore_ascii_case("html"))
                            && root.children.iter().find(|&&child| {
                                matches!(&doc.get(child).data, dom::NodeData::Element(e) if e.tag.eq_ignore_ascii_case("body"))
                            }) == Some(&id)
                    });
                ps.quirks_body = doc.quirks_mode && primary_body;
                propagated_body = primary_body
                    && ps.has_overflow_clip()
                    && node
                        .parent
                        .and_then(|id| styles.get(&id))
                        .is_some_and(|s| s.propagates_body_overflow(cs));
                if at_root || propagated_body {
                    ps.clips_overflow = crate::contains_paint(cs);
                    ps.clip_axes = [false; 2];
                }
            }
            if ps.clips_overflow && cs.overflow_scrollport {
                let [x, y] = cs.scrollbar_tracks(ps.auto_scrollbar);
                let g = cs.scrollbar_gutters(false, ps.auto_scrollbar);
                let rtl = cs.direction == style::Direction::Rtl;
                let horizontal = cs.writing_mode == style::WritingMode::HorizontalTb;
                if x {
                    ps.scroll_tracks[0] = if !horizontal && rtl { -g.top } else { g.bottom } as i8;
                }
                if y {
                    ps.scroll_tracks[1] = if horizontal && rtl { -g.left } else { g.right } as i8;
                }
            }
            // A transparent wrapper can disappear during inline flattening. When
            // its only paint is a single image, apply the wrapper's color operations
            // after the image's own filters without creating an offscreen layer.
            if ps.background_color.is_none() && cs.border == style::Edges::default() {
                if let Some(filters) = ps.extras.as_ref().and_then(|e| e.group_filters.as_deref()) {
                    let mut chain = children.as_mut_slice();
                    while let [child] = chain {
                        if matches!(child.content, BoxContent::Image(_)) {
                            let mut combined = child
                                .style
                                .image_filters
                                .take()
                                .unwrap_or_default()
                                .into_vec();
                            combined.extend_from_slice(filters);
                            child.style.image_filters = Some(combined.into_boxed_slice());
                            if let Some(extras) = ps.extras.as_mut() {
                                extras.group_filters = None;
                            }
                            break;
                        }
                        if !matches!(
                            child.content,
                            BoxContent::Inline | BoxContent::Block | BoxContent::Anonymous
                        ) || child.style.background_color.is_some()
                            || child.dimensions.border != Edges::default()
                            || child
                                .style
                                .extras
                                .as_ref()
                                .is_some_and(|e| e.group_filters.is_some())
                        {
                            break;
                        }
                        chain = child.children.as_mut_slice();
                    }
                }
            }
            ps.is_button = el.tag.eq_ignore_ascii_case("button");
            let empty_anchor = children.is_empty()
                && cs.display == style::Display::Inline
                && (el.attrs.contains_key("id")
                    || (el.tag == "a" && el.attrs.contains_key("name")))
                && cs.margin == style::Edges::default()
                && cs.padding == style::Edges::default()
                && cs.border == style::Edges::default();
            ps.is_legend = el.tag.eq_ignore_ascii_case("legend");
            let mut bx = LayoutBox::new(content, ps, Some(id));
            bx.is_fieldset = el.tag == "fieldset";
            bx.empty_anchor = empty_anchor;
            bx.dimensions.margin = edges_of(cs.margin);
            bx.dimensions.padding = edges_of(cs.padding);
            bx.dimensions.border = edges_of(cs.border);
            if crate::table::ignores_padding(cs) {
                bx.dimensions.padding = Edges::default();
            }
            if bx.style.is_table_cell && cs.border_collapse == style::BorderCollapse::Collapse {
                // Each cell contributes half the shared grid line to its
                // track. Count it once in both intrinsic and final sizes.
                let b = &mut bx.dimensions.border;
                b.left *= 0.5;
                b.right *= 0.5;
                b.top *= 0.5;
                b.bottom *= 0.5;
            }
            apply_ch_lengths(&mut bx, cs, bx_ctx.measurer);
            if block_in_inline
                // A stacking context groups the intervening block with
                // its inline, including its stack level relative to siblings.
                && !crate::geometry::effect_context(cs)
                && (cs.position == style::Position::Static || cs.z_index.is_none())
                && cs.writing_mode == style::WritingMode::HorizontalTb
                && matches!(cs.position, style::Position::Static | style::Position::Relative)
                && cs.float == style::Float::None
                // A shadow fragment has no box. Split in the host's formatting
                // context so a synthetic wrapper cannot swallow percentage heights.
                && layout_parent
                    .and_then(|id| styles.get(&id))
                    .is_some_and(|parent| {
                        matches!(
                            parent.display,
                            style::Display::Block
                                | style::Display::Inline
                                | style::Display::InlineBlock
                                | style::Display::TableCell
                                | style::Display::TableCaption
                        )
                    })
                // A relative inline must retain its padding box when an
                // absolute descendant uses it as a containing block.
                && (cs.position != style::Position::Relative
                    || !establishes_absolute_containing_block(&children, styles))
                && (cs.position == style::Position::Static
                    || children.iter().all(|child| !is_out_of_flow(child, styles)))
                // An in-flow block splits the inline even when a float
                // occurs in another continuation. The surrounding block
                // must place that float against its own available width.
                && (cs.position == style::Position::Relative
                    || children.iter().any(|child| matches!(child.content, BoxContent::Block) && !is_out_of_flow(child, styles) && float_of(child, styles) == style::Float::None))
            {
                split_inline(bx, children, cs.direction, out);
                return;
            }
            if block_in_inline {
                // This synthetic block only hosts the inline's block children.
                // Vertical inline padding does not advance normal flow.
                bx.dimensions.padding.top = 0.;
                bx.dimensions.padding.bottom = 0.;
            }
            bx.children = children;
            if let Some(color) = cs.first_line_color {
                for child in &mut bx.children {
                    if is_out_of_flow(child, styles) {
                        continue;
                    }
                    if float_of(child, styles) == style::Float::None {
                        break;
                    }
                    inherit_inline_float_color(doc, styles, id, child, color);
                }
                // A block's first formatted line can be inside the first
                // in-flow block descendant or an anonymous inline wrapper.
                let mut container = &mut bx;
                while let Some(first) = container.children.iter_mut().find(|child| {
                    !is_out_of_flow(child, styles) && float_of(child, styles) == style::Float::None
                }) {
                    match first.content {
                        BoxContent::Anonymous => {
                            first.style.color = cs.color;
                            first.style.color_alpha = cs.color_alpha;
                        }
                        BoxContent::Block
                            if style_of(first, styles).is_some_and(|child| {
                                child.display == style::Display::Block
                                    && child.first_line_color.is_none()
                                    && child.color == cs.color
                                    && child.color_alpha == cs.color_alpha
                            }) => {}
                        _ => break,
                    }
                    first.first_line_color = Some(color);
                    first.first_line_font = cs.first_line_font.clone();
                    first.first_line_background = cs.first_line_background;
                    container = first;
                }
            }
            if doc.quirks_mode && cs.display == style::Display::TableCell {
                // Inline wrappers containing blocks (e.g. legacy <font>) are
                // blockified above. Look through them, but stop at real blocks.
                let mut container = &mut bx;
                while let Some(last) = container.children.iter_mut().rev().find(|child| {
                    !is_out_of_flow(child, styles) && float_of(child, styles) == style::Float::None
                }) {
                    let Some(s) = style_of(last, styles) else {
                        break;
                    };
                    if s.quirky_margin_bottom && s.display == style::Display::Block {
                        last.dimensions.margin.bottom = 0.;
                        break;
                    }
                    if s.display != style::Display::Inline
                        || !matches!(last.content, BoxContent::Block)
                    {
                        break;
                    }
                    container = last;
                }
            }
            // In quirks mode the body's author-specified first margin
            // still collapses. UA paragraph margins are suppressed later.
            let collapse_body = bx.style.quirks_body
                && bx
                    .children
                    .first()
                    .and_then(|c| style_of(c, styles))
                    .is_some_and(|s| !s.quirky_margin_top && s.margin.top > 0.);
            if (!doc.quirks_mode || collapse_body)
                && layout_parent.is_some_and(|parent| {
                    styles.get(&parent).is_some_and(|s| {
                        // A different writing mode establishes an independent
                        // formatting context even for parallel block axes.
                        (s.writing_mode == cs.writing_mode || el.tag == "body")
                            && matches!(
                                s.display,
                                style::Display::Block
                                    | style::Display::Inline
                                    | style::Display::InlineBlock
                                    | style::Display::TableCell
                                    | style::Display::TableCaption
                            )
                            && s.display_detail != Some("inline-table")
                    })
                })
            {
                let containing_width = node
                    .parent
                    .and_then(|p| styles.get(&p))
                    .and_then(|s| s.width);
                collapse_block_edges(&mut bx, propagated_body, cs, styles, containing_width);
            }
            out.push(bx);
            out.append(&mut trailing_floats);
        }
        _ => {
            // Document / Comment nodes contribute nothing themselves, but a Document child
            // (shouldn't normally appear mid-tree) would have its children walked elsewhere.
        }
    }
}

fn establishes_absolute_containing_block(
    children: &[LayoutBox],
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> bool {
    let mut pending: Vec<_> = children.iter().collect();
    while let Some(child) = pending.pop() {
        match position_of(child, styles) {
            style::Position::Absolute => return true,
            style::Position::Static => pending.extend(&child.children),
            _ => {}
        }
    }
    false
}

/// CSS 2.1 §9.2.1.1: the containing block groups each continuation with
/// its adjacent inline siblings. The intervening blocks are siblings too.
fn split_inline(
    mut inline: LayoutBox,
    children: Vec<LayoutBox>,
    direction: style::Direction,
    out: &mut Vec<LayoutBox>,
) {
    inline.content = BoxContent::Inline;
    let rtl = direction == style::Direction::Rtl;
    let emit = |run: Vec<LayoutBox>, first: bool, last: bool, out: &mut Vec<LayoutBox>| {
        let mut fragment = inline.clone();
        let d = &mut fragment.dimensions;
        // Slice only the inline-axis edges, preserving the block-axis decorations.
        let (left, right) = if rtl { (last, first) } else { (first, last) };
        for edges in [&mut d.margin, &mut d.border, &mut d.padding] {
            if !left {
                edges.left = 0.;
            }
            if !right {
                edges.right = 0.;
            }
        }
        // Collapsible indentation alone before or after the intervening
        // block cannot create a line or separate adjoining margins.
        let has_content = run.iter().any(|b| !matches!(&b.content, BoxContent::Text(t)
            if !b.style.white_space.preserves_spaces() && t.bytes().all(|c| c.is_ascii_whitespace())));
        if has_content || d.margin_box().width != 0. || d.border_box().width != 0. {
            fragment.children = run;
            out.push(fragment);
        }
    };
    let mut first = true;
    let mut run = Vec::new();
    for mut child in children {
        if matches!(child.content, BoxContent::Anonymous) {
            run.extend(child.children);
        } else {
            if first || !run.is_empty() {
                emit(std::mem::take(&mut run), first, false, out);
            }
            if child.split_inline_parent.is_none() && inline.style.accepts_pointer_events() {
                child.split_inline_parent = inline.node;
            }
            out.push(child);
            first = false;
        }
    }
    emit(run, false, true, out);
}

/// Emit the boxes for a `white-space: pre`/`pre-wrap` text node: spaces are preserved and each
/// source line becomes a `Text` run carrying `white_space` (so inline layout keeps it atomic), with
/// a `LineBreak` between consecutive lines (so multi-line `<pre>` content renders on multiple lines,
/// including blank lines). `#[inline(never)]` to keep the recursive box-builder frame small.
#[inline(never)]
pub(crate) fn push_pre_text(
    doc: &dom::Document,
    id: dom::NodeId,
    text: &str,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    out: &mut Vec<LayoutBox>,
) {
    let ps = nearest_element_style(doc, id, styles, measurer);
    let transform = nearest_element_text_transform(doc, id, styles);
    push_preserved_lines(id, text, &ps, transform, out);
}

fn push_preserved_lines(
    id: dom::NodeId,
    text: &str,
    ps: &PaintStyle,
    transform: style::TextTransform,
    out: &mut Vec<LayoutBox>,
) {
    for segment in text.split_inclusive(['\n', '\u{2028}', '\u{2029}']) {
        let run = segment.trim_end_matches(['\n', '\u{2028}', '\u{2029}']);
        if !run.is_empty() {
            let rendered = apply_text_transform(run, transform);
            out.push(LayoutBox::new(
                BoxContent::Text(rendered),
                ps.clone(),
                Some(id),
            ));
        }
        if run.len() < segment.len() {
            // U+2028 separates lines within the same bidi paragraph.
            let content = if segment.ends_with('\u{2028}') {
                BoxContent::Text("\u{2028}".into())
            } else {
                BoxContent::LineBreak
            };
            out.push(LayoutBox::new(content, ps.clone(), Some(id)));
        }
    }
}

/// Generate a list item's marker box (bullet/number) and insert it as the first of `children`, unless
/// the list-style-type is `none`. `#[inline(never)]` to keep the recursive box-builder frame small.
#[inline(never)]
pub(crate) fn push_li_marker(
    doc: &dom::Document,
    id: dom::NodeId,
    cs: &style::ComputedStyle,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    children: &mut Vec<LayoutBox>,
    image_size: Option<(f32, f32)>,
) {
    let inside = cs
        .extra_properties
        .get("list-style-position")
        .is_some_and(|v| v == "inside")
        || matches!(&doc.get(id).data, dom::NodeData::Element(el) if el.tag == "summary");
    if let Some((width, height)) = image_size {
        let mut ps = paint_style_of(cs);
        clear_box_effects(&mut ps);
        let content = if inside {
            BoxContent::Image(id)
        } else {
            BoxContent::Marker("".into())
        };
        let mut marker = LayoutBox::new(content, ps, None);
        marker.generated_pseudo = Some(GeneratedPseudo::Marker(id));
        marker.dimensions.content.width = width;
        marker.dimensions.content.height = height;
        if inside {
            marker.dimensions.margin.right = marker.style.font_size * 0.25;
        }
        children.insert(0, marker);
    } else if let Some(marker) = li_marker_text(doc, id, cs, styles) {
        let mut mps = paint_style_of(cs);
        if mps.font_size <= 0.0 {
            mps.font_size = 16.0;
        }
        // Markers inherit typography, without painting the item's background.
        clear_box_effects(&mut mps);
        // Inside markers participate in the first line, ahead of ::before.
        let content = if inside {
            BoxContent::Text(format!("{marker} "))
        } else {
            BoxContent::Marker(marker.into())
        };
        children.insert(0, LayoutBox::new(content, mps, Some(id)));
    }
}

/// Count decimal markers by list-item siblings, regardless of their tag.
pub(crate) fn li_marker_text(
    doc: &dom::Document,
    id: dom::NodeId,
    cs: &style::ComputedStyle,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Option<String> {
    match cs.list_style_type {
        style::ListStyleType::DisclosureClosed => Some("▸".into()),
        style::ListStyleType::DisclosureOpen => Some("▾".into()),
        style::ListStyleType::None => None,
        style::ListStyleType::Disc => Some("\u{2022}".to_string()), // •
        style::ListStyleType::Circle => Some("\u{25E6}".to_string()), // ◦
        style::ListStyleType::Square => Some("\u{25AA}".to_string()), // ▪
        style::ListStyleType::Decimal => {
            let mut ordinal = 0usize;
            if let Some(parent) = doc.get(id).parent {
                for &sib in &doc.get(parent).children {
                    if sib.0 >= doc.len() {
                        continue;
                    }
                    if styles
                        .get(&sib)
                        .is_some_and(style::ComputedStyle::is_list_item)
                    {
                        ordinal += 1
                    }
                    if sib == id {
                        break;
                    }
                }
            }
            Some(format!("{}.", ordinal.max(1)))
        }
    }
}

/// Find the paint style for a text node by walking up to the nearest element ancestor that
/// has a computed style. Falls back to a default.
pub(crate) fn nearest_element_style(
    doc: &dom::Document,
    mut id: dom::NodeId,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> PaintStyle {
    // The text node itself has no style entry; climb parents.
    while let Some(parent) = doc.get(id).parent {
        if let Some(cs) = styles.get(&parent) {
            let mut run = paint_style_of(cs);
            if let Some(n) = cs.line_height_ch {
                run.line_height = Some(n * ch_advance(cs, measurer));
            }
            // Ordinary inline ancestors are flattened into their runs, so a
            // span's background must stay. Block and atomic boxes paint their
            // own effects once, independently of the number of text runs.
            if cs.display != style::Display::Inline
                || cs.display_block
                || matches!(
                    cs.position,
                    style::Position::Absolute | style::Position::Fixed
                )
            {
                clear_box_effects(&mut run);
                // Vertical alignment positions the atomic box in its outer line.
                // Its own text participates in a separate baseline group.
                run.vertical_align = style::VerticalAlign::Baseline;
            }
            return run;
        }
        id = parent;
    }
    PaintStyle::default()
}

pub(crate) fn clear_box_effects(run: &mut PaintStyle) {
    run.background_color = None;
    run.extras = None;
    run.opacity = 1.;
    run.clips_overflow = false;
    run.clip_axes = [false; 2];
}

/// The `white-space` of the nearest element ancestor of node `id` (defaults to Normal). Resolved at
/// box-build time so the inline layout never needs the document (it reads the box tree only).
pub(crate) fn nearest_element_white_space(
    doc: &dom::Document,
    id: dom::NodeId,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> style::WhiteSpace {
    if let Some(cs) = styles.get(&id) {
        return cs.white_space;
    }
    let mut id = id;
    while let Some(parent) = doc.get(id).parent {
        if let Some(cs) = styles.get(&parent) {
            return cs.white_space;
        }
        id = parent;
    }
    style::WhiteSpace::Normal
}

/// Find the `text-transform` of the nearest element ancestor of a text node (defaults to None).
pub(crate) fn nearest_element_text_transform(
    doc: &dom::Document,
    mut id: dom::NodeId,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> style::TextTransform {
    while let Some(parent) = doc.get(id).parent {
        if let Some(cs) = styles.get(&parent) {
            return cs.text_transform;
        }
        id = parent;
    }
    style::TextTransform::None
}

/// Inline boundaries do not start a new word. Look through adjacent
/// inline descendants until a character or formatting boundary is found.
fn continues_word(
    doc: &dom::Document,
    mut id: dom::NodeId,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> bool {
    while let Some(parent) = doc.get(id).parent {
        let siblings = &doc.get(parent).children;
        let Some(index) = siblings.iter().position(|&n| n == id) else {
            return false;
        };
        let mut pending = vec![siblings[..index].iter().rev()];
        while let Some(nodes) = pending.last_mut() {
            let Some(&previous) = nodes.next() else {
                pending.pop();
                continue;
            };
            match &doc.get(previous).data {
                dom::NodeData::Text(text) => {
                    if let Some(end) = text.chars().next_back() {
                        return end.is_alphanumeric();
                    }
                }
                dom::NodeData::Element(el) => {
                    let Some(cs) = styles.get(&previous) else {
                        continue;
                    };
                    if cs.display_none {
                        continue;
                    }
                    if el.tag == "br"
                        || !matches!(
                            cs.display,
                            style::Display::Inline | style::Display::Contents
                        )
                    {
                        return false;
                    }
                    pending.push(doc.get(previous).children.iter().rev());
                }
                _ => {}
            }
        }
        if !styles
            .get(&parent)
            .is_some_and(|s| matches!(s.display, style::Display::Inline | style::Display::Contents))
        {
            return false;
        }
        id = parent;
    }
    false
}

pub(crate) fn apply_text_transform(s: &str, t: style::TextTransform) -> String {
    transform_text(s, t, false, false)
}

fn transform_text(s: &str, t: style::TextTransform, continues: bool, turkic: bool) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    match t {
        style::TextTransform::None => s.to_string(),
        style::TextTransform::MathAuto => {
            style::math_auto(s).map_or_else(|| s.to_owned(), |c| c.to_string())
        }
        style::TextTransform::Uppercase if turkic => s.replace('i', "İ").to_uppercase(),
        style::TextTransform::Lowercase if turkic => s
            .replace("I\u{307}", "i")
            .replace('I', "ı")
            .replace('İ', "i")
            .to_lowercase(),
        style::TextTransform::Uppercase => s.to_uppercase(),
        style::TextTransform::Lowercase => s.to_lowercase(),
        style::TextTransform::Capitalize => {
            let mut out = String::with_capacity(s.len());
            let mut start = 0;
            for (index, word) in s.unicode_word_indices() {
                if continues && index == 0 {
                    continue;
                }
                let Some(ch) = word.chars().next() else {
                    continue;
                };
                out.push_str(&s[start..index]);
                if turkic && ch == 'i' {
                    out.push('İ');
                } else {
                    out.extend(ch.to_uppercase());
                }
                start = index + ch.len_utf8();
            }
            out.push_str(&s[start..]);
            out
        }
    }
}

/// Collapse runs of ASCII whitespace into single spaces and trim the ends.
pub(crate) fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_was_space = false;
    for ch in s.chars() {
        if ch.is_ascii_whitespace() {
            if !last_was_space {
                out.push(' ');
                last_was_space = true;
            }
        } else {
            out.push(ch);
            last_was_space = false;
        }
    }
    // Trim only ASCII whitespace (the collapsible kind) — NOT Unicode whitespace such as `&nbsp;`
    // (U+00A0), which CSS preserves. Rust's `str::trim()` would strip nbsp, dropping a meaningful
    // glyph (e.g. the width contributed by a trailing `&nbsp;`).
    out.trim_matches(|c: char| c.is_ascii_whitespace())
        .to_string()
}

#[cfg(test)]
mod generated_box_tests {
    use super::*;

    #[test]
    fn capitalization_respects_inline_continuations_quotes_and_language() {
        use style::TextTransform::*;
        assert_eq!(
            transform_text("his text ‘begins’", Capitalize, true, false),
            "his Text ‘Begins’"
        );
        assert_eq!(transform_text("i ı", Uppercase, false, true), "İ I");
        assert_eq!(transform_text("I İ", Lowercase, false, true), "ı i");
    }

    #[test]
    fn pseudo_display_controls_markers_columns_and_preserved_line_breaks() {
        let mut doc = dom::Document::new();
        let id = doc.append_element(doc.root(), "div");
        let styles = HashMap::new();
        let marker = style::ComputedStyle {
            display: style::Display::Block,
            display_detail: Some("list-item"),
            list_style_type: style::ListStyleType::Square,
            extra_properties: HashMap::from([("list-style-position".into(), "inside".into())]),
            background_color: Some((0, 128, 0)),
            white_space: style::WhiteSpace::Pre,
            content: Some("one\ntwo".into()),
            ..Default::default()
        };
        let column = style::ComputedStyle {
            display: style::Display::TableColumn,
            content: Some("invisible".into()),
            ..Default::default()
        };
        let before = build_pseudo_box(
            &doc,
            &styles,
            id,
            &marker,
            GeneratedPseudo::Before(id),
            &HashMap::new(),
        )
        .unwrap();
        assert!(matches!(before.content, BoxContent::Block));
        assert!(matches!(&before.children[0].content,BoxContent::Text(t) if t=="▪ "));
        assert!(matches!(&before.children[1].content,BoxContent::Text(t) if t=="one"));
        assert_eq!(before.style.background_color, Some((0, 128, 0)));
        assert_eq!(before.children[1].style.background_color, None);
        assert!(matches!(&before.children[2].content, BoxContent::LineBreak));
        assert!(matches!(&before.children[3].content,BoxContent::Text(t) if t=="two"));
        let after = build_pseudo_box(
            &doc,
            &styles,
            id,
            &column,
            GeneratedPseudo::After(id),
            &HashMap::new(),
        )
        .unwrap();
        assert!(after.children.is_empty());
    }
}
