//! Shared specified and computed CSS Overflow values.
use crate::{math::Metrics, parse_props::tokenize_paren_aware};

pub(crate) fn quoted_marker(value: &str) -> Option<String> {
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let inner = value.strip_prefix(quote)?.strip_suffix(quote)?;
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            chars.next()?;
        } else if c == quote || matches!(c, '\n' | '\r' | '\x0c') {
            return None;
        }
    }
    let text = css::decode_family_string(&inner.chars().collect::<Vec<_>>())?;
    Some(crate::serialize::serialize_css_string(&text))
}

/// Resolve the end marker to a single inline string. Segment breaks between
/// wide East Asian characters (except Hangul syllables) leave no space.
pub fn text_marker(input: &str) -> Option<String> {
    let parts = css::split_top_level(input, ' ');
    let value = parts.last()?;
    match value.as_str() {
        "ellipsis" => Some("…".into()),
        "clip" => None,
        _ => {
            let decoded = crate::parse_props::parse_content(value)?;
            let wide = |c: char| matches!(c, '\u{3400}'..='\u{4dff}' | '\u{4e00}'..='\u{9fff}' | '\u{3000}'..='\u{30ff}' | '\u{ff01}'..='\u{ff60}' | '\u{20000}'..='\u{3ffff}');
            let mut out = String::new();
            let mut pending = false;
            for ch in decoded.chars() {
                if matches!(
                    ch,
                    '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
                ) {
                    pending = true;
                    continue;
                }
                if pending && !(wide(ch) && out.ends_with(wide)) {
                    out.push(' ');
                }
                out.push(ch);
                pending = false;
            }
            Some(out)
        }
    }
}

pub fn initial(name: &str) -> Option<&'static str> {
    match name {
        "scroll-axis-lock" | "scrollbar-gutter" => Some("auto"),
        "scroll-marker-group" | "scroll-target-group" => Some("none"),
        "text-overflow" => Some("clip"),
        "overflow-clip-margin" => Some("0px"),
        _ => None,
    }
}

pub fn value(name: &str, input: &str, font_size: Option<f32>) -> Option<String> {
    initial(name)?;
    let input = input.trim();
    if name == "text-overflow" {
        let parts = css::split_top_level(input, ' ');
        let mut tokens = Vec::new();
        for word in parts.iter().filter(|s| !s.is_empty()) {
            tokens.push(match word.to_ascii_lowercase().as_str() {
                "clip" | "ellipsis" => word.to_ascii_lowercase(),
                _ => quoted_marker(word)?,
            });
        }
        return (1..=2).contains(&tokens.len()).then(|| tokens.join(" "));
    }
    let lower = input.to_ascii_lowercase();
    let parts = lower.split_ascii_whitespace().collect::<Vec<_>>();
    match (name, parts.as_slice()) {
        ("scroll-axis-lock" | "scroll-target-group", ["auto" | "none"])
        | ("scrollbar-gutter", ["auto" | "stable"])
        | ("scroll-marker-group", ["none"]) => Some(lower),
        ("scrollbar-gutter", ["stable", "both-edges"] | ["both-edges", "stable"]) => {
            Some("stable both-edges".into())
        }
        ("scroll-marker-group", [pos @ ("before" | "after")]) if font_size.is_some() => {
            Some(format!("{pos} links"))
        }
        ("scroll-marker-group", ["before" | "after"] | ["before" | "after", "links" | "tabs"]) => {
            Some(parts.join(" "))
        }
        ("overflow-clip-margin", _) => clip_margin(&lower, font_size),
        _ => None,
    }
}

fn clip_margin(input: &str, font_size: Option<f32>) -> Option<String> {
    let mut edge = None;
    let mut length = None;
    for part in tokenize_paren_aware(input) {
        match part.as_str() {
            "content-box" | "border-box" | "padding-box" if edge.is_none() => edge = Some(part),
            v if length.is_none() && !v.contains('%') => {
                let px = if v.parse::<f32>() == Ok(0.) {
                    0.
                } else {
                    Metrics::current(font_size.unwrap_or(16.)).length(v, None)?
                };
                length = Some(if font_size.is_some() || v.parse::<f32>() == Ok(0.) {
                    format!("{px}px")
                } else if v.starts_with("calc(")
                    && v.split(|c: char| !c.is_ascii_alphabetic())
                        .all(|unit| matches!(unit, "" | "calc" | "px"))
                {
                    format!("calc({px}px)")
                } else {
                    v.to_owned()
                });
            }
            _ => return None,
        }
    }
    if edge.is_none() && length.is_none() {
        return None;
    }
    let length = length.as_deref().unwrap_or("0px");
    Some(match (edge.as_deref().unwrap_or("padding-box"), length) {
        ("padding-box", _) => length.to_owned(),
        (edge, "0px") => edge.to_owned(),
        (edge, _) => format!("{edge} {length}"),
    })
}

#[test]
fn overflow_values() {
    assert_eq!(text_marker(r#""Hi\A\AHi""#).as_deref(), Some("Hi Hi"));
    assert_eq!(text_marker(r#""你好\A你好""#).as_deref(), Some("你好你好"));
    assert_eq!(text_marker("clip ellipsis").as_deref(), Some("…"));
    assert_eq!(
        value("scroll-marker-group", "before", Some(16.)).as_deref(),
        Some("before links")
    );
    assert!(value("scroll-marker-group", "tabs after", None).is_none());
    assert_eq!(
        value("overflow-clip-margin", "-3px content-box", None).as_deref(),
        Some("content-box -3px")
    );
    assert!(value("overflow-clip-margin", "calc(2px + 1%)", None).is_none());
    assert_eq!(
        value("text-overflow", "'More Text'", None).as_deref(),
        Some("\"More Text\"")
    );
}

impl crate::ComputedStyle {
    /// Containment on either HTML or BODY prevents viewport propagation.
    pub fn propagates_body_overflow(&self, body: &Self) -> bool {
        let contained = |s: &Self| {
            s.extra_properties
                .get("contain")
                .is_some_and(|v| v != "none")
        };
        !contained(self) && !contained(body) && self.get_property("overflow") == "visible"
    }

    /// Physical scrollbar tracks. Stable empty gutters never paint a track.
    pub fn scrollbar_tracks(&self, overflows: [bool; 2]) -> [bool; 2] {
        let has = |axis, overflow| match self.get_property(axis).as_str() {
            "scroll" => true,
            "auto" => overflow,
            _ => false,
        };
        [
            has("overflow-x", overflows[0]),
            has("overflow-y", overflows[1]),
        ]
    }

    /// Classic tracks consume space on either axis. Stable gutters only
    /// reserve the inline edges, even when there is no overflow.
    pub fn scrollbar_gutters(&self, viewport: bool, overflows: [bool; 2]) -> crate::Edges {
        let mut edges = crate::Edges::default();
        if !viewport && !self.overflow_scrollport {
            return edges;
        }
        let mode = self
            .extra_properties
            .get("scrollbar-gutter")
            .map_or("auto", String::as_str);
        let [width, height] = match self
            .extra_properties
            .get("scrollbar-width")
            .map(String::as_str)
        {
            Some("none") => return edges,
            Some("thin") => [6.; 2],
            _ => self
                .scrollbar_dimensions
                .map(|length| length.unwrap_or(12.).max(0.)),
        };
        let [x, y] = self.scrollbar_tracks(overflows);
        let horizontal = self.writing_mode == crate::WritingMode::HorizontalTb;
        let stable = mode != "auto"
            && (viewport
                || !matches!(
                    self.get_property(physical_axis("overflow-block", self.writing_mode))
                        .as_str(),
                    "visible" | "clip"
                ));
        let both = stable && mode.ends_with("both-edges");
        let rtl = self.direction == crate::Direction::Rtl;
        if y || (stable && horizontal) {
            if (horizontal && both) || (horizontal && rtl) {
                edges.left = width;
            }
            if (horizontal && both) || !horizontal || !rtl {
                edges.right = width;
            }
        }
        if x || (stable && !horizontal) {
            if !horizontal && (both || rtl) {
                edges.top = height;
            }
            if horizontal || both || !rtl {
                edges.bottom = height;
            }
        }
        edges
    }
}

pub(crate) fn physical_axis(name: &str, mode: crate::WritingMode) -> &str {
    match (name, mode == crate::WritingMode::HorizontalTb) {
        ("overflow-inline", true) | ("overflow-block", false) => "overflow-x",
        ("overflow-block", true) | ("overflow-inline", false) => "overflow-y",
        _ => name,
    }
}

/// Resolve fragment links in tree order, stopping at nested target groups.
/// The scroller containing the destination need not contain the navigation.
pub fn link_groups(
    doc: &dom::Document,
    styles: &std::collections::HashMap<dom::NodeId, crate::ComputedStyle>,
) -> Vec<Vec<(dom::NodeId, dom::NodeId, dom::NodeId)>> {
    let group = |s: &crate::ComputedStyle| {
        s.extra_properties
            .get("scroll-target-group")
            .is_some_and(|v| v == "auto")
    };
    let mut groups = Vec::new();
    for (&owner, s) in styles {
        if !group(s) || s.display_none {
            continue;
        }
        let mut links = Vec::new();
        let mut pending: Vec<_> = doc.get(owner).children.iter().rev().copied().collect();
        while let Some(id) = pending.pop() {
            let Some(s) = styles.get(&id).filter(|s| !s.display_none) else {
                continue;
            };
            if !group(s) {
                pending.extend(doc.get(id).children.iter().rev().copied());
            }
            let dom::NodeData::Element(el) = &doc.get(id).data else {
                continue;
            };
            if el.tag != "a" {
                continue;
            }
            let Some(target) = el
                .attrs
                .get("href")
                .and_then(|href| href.strip_prefix('#'))
                .and_then(|v| doc.find_fragment(v))
            else {
                continue;
            };
            let mut scroller = target;
            while let Some(parent) = doc.get(scroller).parent {
                scroller = parent;
                if styles.get(&parent).is_some_and(|s| s.overflow_scrollport) {
                    break;
                }
            }
            links.push((id, target, scroller));
        }
        if !links.is_empty() {
            groups.push(links);
        }
    }
    groups
}

/// Use a transient document snapshot so selector queries and the cascade see
/// the same group membership, including after href or ancestry changes.
pub fn with_link_states(
    doc: &dom::Document,
    styles: &std::collections::HashMap<dom::NodeId, crate::ComputedStyle>,
) -> Option<dom::Document> {
    let groups = link_groups(doc, styles);
    if groups.is_empty() {
        return None;
    }
    let mut snapshot = doc.clone();
    let states = std::sync::Arc::make_mut(&mut snapshot.scroll_link_states);
    for links in groups {
        let active = links
            .iter()
            .position(|&(_, target, owner)| doc.scroll_marker_targets.get(&owner) == Some(&target))
            .unwrap_or(0);
        for (i, (id, _, _)) in links.into_iter().enumerate() {
            states.insert(id, i.cmp(&active));
        }
    }
    Some(snapshot)
}

/// Marker ownership follows the flat sequence of descendants up to the
/// next scroll container that generates an independent group.
pub fn marker_targets(
    doc: &dom::Document,
    styles: &std::collections::HashMap<dom::NodeId, crate::ComputedStyle>,
    scroller: dom::NodeId,
) -> Vec<dom::NodeId> {
    let mut targets = Vec::new();
    // Positioned descendants belong to this group only when their
    // containing block is also inside the scroll container.
    let containing_blocks = |s: &crate::ComputedStyle| {
        let fixed = s.transform.is_some()
            || s.extra_properties.get("contain").is_some_and(|v| {
                v.split_ascii_whitespace()
                    .any(|p| matches!(p, "layout" | "paint" | "strict" | "content"))
            });
        (fixed || s.position != crate::Position::Static, fixed)
    };
    let initial = styles
        .get(&scroller)
        .map(containing_blocks)
        .unwrap_or_default();
    let mut pending: Vec<_> = doc
        .get(scroller)
        .children
        .iter()
        .rev()
        .map(|&id| (id, initial))
        .collect();
    while let Some((id, (absolute, fixed))) = pending.pop() {
        let Some(s) = styles.get(&id).filter(|s| !s.display_none) else {
            continue;
        };
        if (s.position == crate::Position::Absolute && !absolute)
            || (s.position == crate::Position::Fixed && !fixed)
        {
            continue;
        }
        if s.scroll_marker.is_some() || s.current_marker.is_some() {
            targets.push(id);
        }
        if s.marker_group.is_none() || !s.overflow_scrollport {
            let (a, f) = containing_blocks(s);
            pending.extend(
                doc.get(id)
                    .children
                    .iter()
                    .rev()
                    .map(|&n| (n, (absolute || a, fixed || f))),
            );
        }
    }
    targets
}

pub fn marker_state(
    doc: &dom::Document,
    styles: &std::collections::HashMap<dom::NodeId, crate::ComputedStyle>,
    id: dom::NodeId,
) -> Option<&'static str> {
    let mut parent = doc.get(id).parent;
    while let Some(owner) = parent {
        if styles
            .get(&owner)
            .is_some_and(|s| s.marker_group.is_some() && s.overflow_scrollport)
        {
            let targets = marker_targets(doc, styles, owner);
            let index = targets.iter().position(|&n| n == id)?;
            let current = doc
                .scroll_marker_targets
                .get(&owner)
                .and_then(|active| targets.iter().position(|n| n == active))
                .unwrap_or(0);
            return Some(match index.cmp(&current) {
                std::cmp::Ordering::Equal => "scroll-marker:target-current",
                std::cmp::Ordering::Less => "scroll-marker:target-before",
                std::cmp::Ordering::Greater => "scroll-marker:target-after",
            });
        }
        parent = doc.get(owner).parent;
    }
    None
}

pub fn scroll_button(argument: &str) -> Option<String> {
    let value = argument.trim().to_ascii_lowercase();
    matches!(
        value.as_str(),
        "*" | "up"
            | "down"
            | "left"
            | "right"
            | "inline-start"
            | "inline-end"
            | "block-start"
            | "block-end"
    )
    .then(|| format!("scroll-button({value})"))
}

pub(crate) const BUTTONS: [&str; 4] = [
    "scroll-button(block-start)",
    "scroll-button(inline-start)",
    "scroll-button(inline-end)",
    "scroll-button(block-end)",
];

pub(crate) fn control_state(
    doc: &dom::Document,
    id: dom::NodeId,
    style: &crate::ComputedStyle,
    key: &str,
) -> bool {
    let Some((selector, state)) = key.split_once(':') else {
        return false;
    };
    let control = match state {
        "hover" => doc.hovered_scroll_control,
        "focus" | "focus-within" | "focus-visible" => doc.focused_scroll_control,
        _ => None,
    };
    use dom::ScrollControl::*;
    match control {
        Some(Button { owner, index }) => {
            owner == id
                && BUTTONS
                    .get(index)
                    .is_some_and(|direction| same_pseudo(style, selector, direction))
        }
        Some(Marker { owner, target }) => {
            (selector == "scroll-marker" && target == id)
                || (selector == "scroll-marker-group"
                    && owner == id
                    && matches!(state, "hover" | "focus-within"))
        }
        Some(Group(owner)) => owner == id && selector == "scroll-marker-group",
        None => false,
    }
}

pub(crate) fn same_pseudo(style: &crate::ComputedStyle, selector: &str, requested: &str) -> bool {
    if selector == requested
        || (selector == "scroll-marker" && requested.starts_with("scroll-marker:"))
    {
        return true;
    }
    if ![selector, requested]
        .iter()
        .all(|key| key.starts_with("scroll-button(") && key.ends_with(')'))
    {
        return false;
    }
    let (block, inline) = style.writing_mode.start_edges(style.direction);
    let physical = |key: &str| {
        use crate::EdgeSide::*;
        match key {
            "scroll-button(up)" => Top,
            "scroll-button(down)" => Bottom,
            "scroll-button(left)" => Left,
            "scroll-button(right)" => Right,
            "scroll-button(inline-start)" => inline,
            "scroll-button(block-start)" => block,
            _ => match if key == "scroll-button(inline-end)" {
                inline
            } else {
                block
            } {
                Top => Bottom,
                Bottom => Top,
                Right => Left,
                Left => Right,
                All => All,
            },
        }
    };
    selector == "scroll-button(*)"
        || (requested != "scroll-button(*)" && physical(selector) == physical(requested))
}

/// Find the boundary between two CSS colors, including functional colors.
pub fn scrollbar_colors(value: &str, current: (u8, u8, u8)) -> Option<[crate::Rgba; 2]> {
    let mut depth = 0usize;
    for (at, ch) in value.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.checked_sub(1)?,
            c if depth == 0 && c.is_ascii_whitespace() => {
                let parse = |token: &str| crate::parse_rgba_ctx(token.trim(), current, current);
                return Some([parse(&value[..at])?, parse(&value[at..])?]);
            }
            _ => {}
        }
    }
    None
}
