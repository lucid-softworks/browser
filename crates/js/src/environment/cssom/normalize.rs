use super::{calc, shorthand::canonical_factor, syntax::*, tables::*};
use crate::primitives::normalize_css_numbers;

/// Shared with declaration validation so parsing and serialization agree.
pub(super) mod content;

mod anchor;
pub(super) mod size;

pub(super) mod clip_path;

fn strings(mut s: &str) -> String {
    let mut out = String::new();
    while let Some(i) = s.find(['\'', '"']) {
        out.push_str(&s[..i]);
        s = &s[i..];
        let Some(body) = quoted(s) else { break };
        out.push('"');
        out.push_str(&body.replace('"', "\\\""));
        out.push('"');
        s = &s[body.len() + 2..];
    }
    out.push_str(s);
    out
}
/// Only none and all are keywords. Preserve custom identifiers, including
/// unknown names and the case of custom properties, in source order.
pub(super) fn transition_property(value: &str) -> Option<String> {
    let items = split(value, |c| c == ',');
    let mut names = Vec::with_capacity(items.len());
    for item in &items {
        let ident = style::custom_ident(item)?;
        if ident.eq_ignore_ascii_case("none") {
            return (items.len() == 1).then(|| "none".into());
        }
        names.push(if ident.eq_ignore_ascii_case("all") {
            "all".into()
        } else {
            escape(&ident)
        });
    }
    Some(names.join(", "))
}

pub(super) fn normalize(v: &str) -> String {
    let lower = v.to_ascii_lowercase();
    if !lower.contains("url(") && !lower.contains("counter(") {
        return normalize_css_numbers(v);
    }
    let mut start = 0;
    let mut out = String::new();
    for (i, _) in lower.match_indices('(') {
        if i < start {
            continue;
        }
        let Some(prefix) = lower.get(..i) else {
            continue;
        };
        let url = prefix.ends_with("url");
        if !url && !prefix.ends_with("counter") {
            continue;
        }
        let begin = i - if url { 3 } else { 7 };
        if begin < start {
            continue;
        }
        let tail = &v[i + 1..];
        let Some(end) = find(tail, ')') else { break };
        let body = tail[..end].trim();
        out.push_str(&v[start..begin]);
        if url {
            let body = quoted(body).unwrap_or(body);
            out.push_str(&format!("url(\"{body}\")"));
        } else if let Some((name, style)) = body
            .split_once(',')
            .filter(|(_, style)| style.trim().eq_ignore_ascii_case("decimal"))
        {
            let _ = style;
            out.push_str(&format!("counter({})", name.trim()));
        } else {
            out.push_str(&v[begin..i + 2 + end]);
        }
        start = i + 2 + end;
    }
    out.push_str(&v[start..]);
    normalize_css_numbers(&out)
}
fn spacing(s: &str) -> String {
    if let Some(expr) = s.strip_prefix("calc(").and_then(|s| s.strip_suffix(')')) {
        let t = words(expr);
        if let [a, op @ ("+" | "-"), b] = t.as_slice() {
            if let Some(n) = b.strip_suffix('%').and_then(number) {
                if let Some(m) = a.strip_suffix('%').and_then(number) {
                    return format!("{}%", if *op == "+" { m + n } else { m - n });
                }
                if *op == "-" {
                    return format!("calc(-{n}% + {a})");
                }
            }
        }
    }
    s.into()
}
/// font-size-adjust accepts the metric before the adjustment. Ex-height
/// is the initial metric and is omitted in the serialized declaration.
pub(super) fn font_size_adjust(value: &str) -> Option<String> {
    let v = value.to_ascii_lowercase();
    let (metric, adjustment) = match words(&v).as_slice() {
        ["none"] => return Some("none".into()),
        [value] | ["ex-height", value] => ("", *value),
        [metric @ ("cap-height" | "ch-width" | "ic-width" | "ic-height"), value] => {
            (*metric, *value)
        }
        _ => return None,
    };
    let serialized = if adjustment == "from-font" {
        adjustment.to_owned()
    } else if let Some(n) = number(adjustment) {
        if n < 0. || !n.is_finite() {
            return None;
        }
        normalize(adjustment)
    } else {
        if !adjustment.ends_with(')') || !adjustment.starts_with(|c: char| c.is_ascii_alphabetic())
        {
            return None;
        }
        calc::number(adjustment)?;
        // A sign that depends on the query container cannot be folded yet.
        canonical_factor(adjustment, !calc::has_sign(adjustment))
    };
    Some(if metric.is_empty() {
        serialized
    } else {
        format!("{metric} {serialized}")
    })
}

pub(super) fn value(name: &str, v: &str) -> String {
    if let Some(value) = style::overflow::value(name, v, None) {
        return value;
    }
    if let Some(value) = style::line_clamp::longhand(name, v) {
        return value;
    }
    if !wide(v) && !substitutions(v) {
        match name {
            "grid-auto-rows" | "grid-auto-columns" => {
                return style::serialize_grid_auto_tracks(v, None).unwrap_or_default()
            }
            "grid-auto-flow" => {
                return style::serialize_grid_auto_flow(v)
                    .unwrap_or_default()
                    .into()
            }
            "grid-template-areas" => return style::serialize_grid_areas(v).unwrap_or_default(),
            "grid-template-columns" | "grid-template-rows"
                if !calc::has_sign(v) && !calc::has_exponential(v) =>
            {
                return style::serialize_grid_template_tracks(v, None).unwrap_or_default()
            }
            _ => {}
        }
    }
    if v.to_ascii_lowercase().starts_with("calc-size(") && !substitutions(v) {
        return size::serialize(name, &v.to_ascii_lowercase()).unwrap_or_default();
    }
    // Normalizing -0 or folding relative lengths here would change the result
    // of a subsequent sign() calculation before font metrics are available.
    if matches!(
        name,
        "z-index"
            | "rotate"
            | "transition-delay"
            | "image-resolution"
            | "grid-template-columns"
            | "grid-template-rows"
            | "margin"
            | "margin-left"
            | "margin-right"
            | "margin-top"
            | "margin-bottom"
    ) && (calc::has_sign(&v.to_ascii_lowercase())
        || calc::has_exponential(&v.to_ascii_lowercase()))
    {
        let unclosed = v
            .matches('(')
            .count()
            .saturating_sub(v.matches(')').count());
        return format!("{v}{}", ")".repeat(unclosed));
    }
    if v.contains("clamp(") {
        if let Some(value) = calc::specified_clamp(v) {
            return value;
        }
    }
    if let Some(value) = calc::specified_progress(v) {
        return value;
    }
    // A pending substitution keeps its original component values until computed-value time.
    if name == "color" && substitutions(v) {
        return v.trim().to_owned();
    }
    if (name == "color" || name.ends_with("-color"))
        && !substitutions(v)
        && v.trim()
            .get(..4)
            .is_some_and(|f| f.eq_ignore_ascii_case("lab("))
    {
        return style::serialize_absolute_color(v.trim()).unwrap_or_default();
    }
    let s = normalize(v);
    if wide(&s) || substitutions(&s) {
        return s;
    }
    if COLOR_LONGHANDS.contains(&name) {
        if let Some(rgb) = style::serialize_legacy_rgb(&s) {
            return rgb;
        }
    }
    if name == "font-size-adjust" {
        return font_size_adjust(&s).unwrap_or_default();
    }
    if matches!(name, "filter" | "backdrop-filter") {
        return style::serialize_filter(v).unwrap_or_default();
    }
    if name == "cursor" {
        return style::serialize_cursor(v).unwrap_or_default();
    }
    if super::image_set::handles(name, v) {
        return super::image_set::serialize(name, v).unwrap_or_default();
    }
    if matches!(
        name,
        "width"
            | "height"
            | "min-width"
            | "max-width"
            | "min-height"
            | "max-height"
            | "inline-size"
            | "block-size"
            | "min-inline-size"
            | "max-inline-size"
            | "min-block-size"
            | "max-block-size"
            | "flex-basis"
    ) {
        if let Some(sum) = dimension_sum(&s) {
            return sum;
        }
    }
    if name == "scale" {
        return calc::scale(v, None).unwrap_or(s);
    }
    if name.starts_with("corner-") && name.ends_with("-shape") {
        return super::shorthand::corner_shape(&s).unwrap_or_default();
    }
    if name.starts_with("scroll-padding") {
        return style::scroll_padding::expand(name, &s, None)
            .unwrap_or_default()
            .join(" ");
    }
    if name == "list-style-type" {
        return style::counter_style_name(&strings(v));
    }
    if name == "content" {
        return content::serialize(&s).unwrap_or_default();
    }
    let ordered = |order: &str| {
        order
            .split_whitespace()
            .filter(|&t| s.split_whitespace().any(|x| x == t))
            .collect::<Vec<_>>()
            .join(" ")
    };
    match name {
        "display" => style::display_value(v).unwrap_or_default().into(),
        "will-change" => split(v, |c| c == ',').join(", "),
        "transition-property" => transition_property(v).unwrap_or_default(),
        "left" | "right" | "top" | "bottom" | "inset-block-start" | "inset-block-end"
        | "inset-inline-start" | "inset-inline-end"
            if s.contains("anchor(") =>
        {
            anchor::serialize(&s, 0).unwrap_or(s)
        }
        "text-decoration-line" => style::text_decoration_line(&s).unwrap_or_default(),
        "grid-row-start" | "grid-row-end" | "grid-column-start" | "grid-column-end" => {
            super::shorthand::grid::line(v.trim()).unwrap_or(s)
        }
        "font-family" => style::serialize_font_family(v).unwrap_or_default(),
        "background-image" if s.contains("-gradient(") => {
            style::serialize_gradient(&s).unwrap_or(s)
        }
        "content" | "quotes" => strings(&s),
        "clip-path" => clip_path::serialize(&s).unwrap_or_default(),
        "shape-outside" => style::shape_outside(&s, None).unwrap_or(s),
        "font" => s.split('/').map(str::trim).collect::<Vec<_>>().join(" / "),
        "flex-grow" | "flex-shrink" => {
            if let Some(n) = number(&s) {
                n.to_string()
            } else {
                canonical_factor(&s, true)
            }
        }
        "color" | "background-color" if s.to_ascii_lowercase().starts_with("color(") => {
            style::serialize_absolute_color(&s).unwrap_or(s)
        }
        "color" => style::serialize_relative_rgb(&s).unwrap_or(s),
        "box-shadow" => style::serialize_box_shadow(&s).unwrap_or_default(),
        "flex-basis" => canonical_factor(&s, false),
        "position-area" => style::position_area(&s, false).unwrap_or_default(),
        "align-self" | "justify-self" | "align-content"
            if s.eq_ignore_ascii_case("first baseline") =>
        {
            "baseline".into()
        }
        "hyphenate-character" if s.starts_with('"') => quoted(&s)
            .map(|q| format!("\"{}\"", unescape(q)))
            .unwrap_or(s),
        "hyphenate-limit-chars" => {
            let mut t: Vec<_> = words(&s)
                .into_iter()
                .map(|v| {
                    v.strip_prefix("calc(")
                        .and_then(|x| x.strip_suffix(')'))
                        .and_then(number)
                        .map_or_else(|| v.to_string(), |n| n.floor().to_string())
                })
                .collect();
            while t.len() > 1 && t.last() == t.get(t.len() - 2) {
                t.pop();
            }
            t.join(" ")
        }
        "text-transform" if !matches!(s.as_str(), "none" | "math-auto") => {
            ordered("capitalize uppercase lowercase full-width full-size-kana")
        }
        "text-autospace" if !matches!(s.as_str(), "normal" | "auto" | "no-autospace") => {
            ordered("ideograph-alpha ideograph-numeric punctuation insert replace")
        }
        "text-justify" if s == "distribute" => "inter-character".into(),
        "text-wrap" => {
            let o = ordered("nowrap balance stable pretty");
            if o.is_empty() {
                "wrap".into()
            } else {
                o
            }
        }
        "letter-spacing" | "word-spacing" => spacing(&s),
        "text-indent" => {
            let mut parts = words(&s);
            parts.sort_by_key(|t| match *t {
                "hanging" => 1,
                "each-line" => 2,
                _ => 0,
            });
            parts.join(" ")
        }
        "text-spacing" if !matches!(s.as_str(), "none" | "auto") => {
            let o = ordered("trim-start space-all no-autospace");
            match o.as_str() {
                "" => "normal".into(),
                "space-all no-autospace" => "none".into(),
                _ => o,
            }
        }
        _ => s,
    }
}
pub(super) fn stored(name: &str, v: String) -> String {
    if LENGTH_VALUED.contains(&name) && number(&v) == Some(0.) {
        return "0px".into();
    }
    if OPACITY_VALUED.contains(&name) {
        if let Some(n) = v.strip_suffix('%').and_then(number) {
            return (n / 100.).to_string();
        }
    }
    if name == "paint-order" && !wide(&v) && !substitutions(&v) {
        return crate::svg_interfaces::members::presentation::paint_order(&v.to_ascii_lowercase());
    }
    if matches!(
        name,
        "stroke-width" | "stroke-dashoffset" | "stroke-dasharray"
    ) {
        return dash(&v)
            .into_iter()
            .map(|t| {
                if let Some(n) = calc::fold(t) {
                    return n;
                }
                if let Some((_, u)) = numeric(t) {
                    return format!("{}{}", &t[..t.len() - u.len()], u.to_ascii_lowercase());
                }
                t.to_owned()
            })
            .collect::<Vec<_>>()
            .join(", ");
    }
    v
}

/// In a sum of lengths, combine compatible absolute units before sorting.
/// Keep relative units distinct until their font, viewport or container is known.
fn dimension_sum(v: &str) -> Option<String> {
    let lower = v.to_ascii_lowercase();
    let terms = words(lower.strip_prefix("calc(")?.strip_suffix(')')?);
    if terms.len() < 3 || terms.len().is_multiple_of(2) {
        return None;
    }
    let mut sums = std::collections::BTreeMap::<&str, f64>::new();
    let mut sign = 1.;
    for (i, word) in terms.into_iter().enumerate() {
        if i % 2 == 1 {
            sign = match word {
                "+" => 1.,
                "-" => -1.,
                _ => return None,
            };
            continue;
        }
        let (mut n, mut unit) = calc::numeric(word)?;
        if !n.is_finite()
            || unit.is_empty()
            || !unit.bytes().all(|c| c.is_ascii_lowercase()) && unit != "%"
        {
            return None;
        }
        if matches!(unit, "cm" | "mm" | "q" | "in" | "pc" | "pt") {
            let calc::TransformValue::Pixels(px) = calc::transform_value(word)? else {
                return None;
            };
            n = px;
            unit = "px";
        }
        *sums.entry(unit).or_default() += sign * n;
    }
    let mut out = String::new();
    // '%' sorts before every ASCII letter.
    for (unit, n) in sums {
        if !out.is_empty() {
            out.push_str(if n < 0. { " - " } else { " + " });
        } else if n < 0. {
            out.push('-');
        }
        let magnitude = (n.abs() * 1e6).round() / 1e6;
        out.push_str(&format!("{magnitude}{unit}"));
    }
    Some(format!("calc({out})"))
}
