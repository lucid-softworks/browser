//! Gradient CSSOM serialization keeps the authored color space and stop
//! positions separate from the renderer's resolved, distributed stops.
use crate::{parse_rgba_ctx, px, rgba_str, split_top_level_commas, tokenize_paren_aware};

type Rgb = (u8, u8, u8);

fn color_space(word: &str) -> bool {
    matches!(
        word,
        "srgb"
            | "srgb-linear"
            | "display-p3"
            | "a98-rgb"
            | "prophoto-rgb"
            | "rec2020"
            | "lab"
            | "oklab"
            | "xyz"
            | "xyz-d50"
            | "xyz-d65"
            | "hsl"
            | "hwb"
            | "lch"
            | "oklch"
    )
}

// The interpolation method may precede or follow the gradient geometry.
fn interpolation(words: &mut Vec<String>, legacy: bool) -> Option<String> {
    let Some(i) = words.iter().position(|s| s == "in") else {
        return Some(String::new());
    };
    let space = words.get(i + 1)?.as_str();
    if !color_space(space) {
        return None;
    }
    let polar = matches!(space, "hsl" | "hwb" | "lch" | "oklch");
    let mut end = i + 2;
    let mut method = if space == "xyz" { "xyz-d65" } else { space }.to_owned();
    if let Some(hue) = words
        .get(end)
        .map(String::as_str)
        .filter(|s| matches!(*s, "longer" | "shorter" | "increasing" | "decreasing"))
    {
        if !polar || words.get(end + 1)?.as_str() != "hue" {
            return None;
        }
        if hue != "shorter" {
            method.push_str(&format!(" {hue} hue"));
        }
        end += 2;
    }
    if i != 0 && end != words.len() {
        return None;
    }
    words.drain(i..end);
    Some(if method == if legacy { "srgb" } else { "oklab" } {
        String::new()
    } else {
        format!("in {method}")
    })
}

fn length(token: &str, em: f32) -> String {
    if token.starts_with("calc(") || token.ends_with("rad") || token.ends_with("turn") {
        let metrics = crate::math::Metrics::current(em);
        match crate::math::parse_with_container(token, metrics, None, None) {
            Some(crate::math::Quantity::Angle(a)) => {
                return format!("{}deg", crate::num(a.to_degrees() as f32))
            }
            Some(crate::math::Quantity::Length(..)) => {
                if let Some(length) = crate::math::compute(token, metrics) {
                    return length;
                }
            }
            _ => {}
        }
    }
    if let Some(value) = token.strip_suffix("em").and_then(|n| n.parse::<f32>().ok()) {
        return px(value * em);
    }
    token.into()
}

fn geometry(kind: &str, mut words: Vec<String>, em: Option<f32>) -> Option<String> {
    if words.is_empty() {
        return Some(String::new());
    }
    if words.iter().any(|t| {
        color_space(t)
            || matches!(
                t.as_str(),
                "hue" | "in" | "shorter" | "longer" | "increasing" | "decreasing" | "specified"
            )
    }) {
        return None;
    }
    match kind {
        "linear-gradient" if words[0] != "to" && crate::parse_angle_deg(&words[0]).is_none() => {
            return None
        }
        "conic-gradient" if !matches!(words[0].as_str(), "at" | "from") => return None,
        "radial-gradient" if words[0] == "ellipse" => {
            words.remove(0);
        }
        _ => {}
    }
    if let Some(em) = em {
        if kind == "linear-gradient"
            && words.len() == 3
            && words[0] == "to"
            && matches!(words[1].as_str(), "top" | "bottom")
            && matches!(words[2].as_str(), "left" | "right")
        {
            words.swap(1, 2);
        }
        for word in &mut words {
            *word = length(word, em);
        }
        if let Some(i) = words.iter().position(|s| s == "at") {
            let pos = words.split_off(i + 1);
            let mut iter = pos.iter().peekable();
            while let Some(token) = iter.next() {
                let resolved = match token.as_str() {
                    "left" | "top"
                        if pos.len() > 2
                            && iter
                                .peek()
                                .is_some_and(|s| s.ends_with("px") || s.ends_with('%')) =>
                    {
                        continue
                    }
                    "left" | "top" => "0%",
                    "center" => "50%",
                    "right" | "bottom" => "100%",
                    other => other,
                };
                words.push(resolved.to_owned());
            }
        }
    }
    Some(words.join(" "))
}

fn gradient(value: &str, context: Option<(f32, Rgb, Rgb)>) -> Option<(String, String)> {
    let Some((function, rest)) = value.split_once('(') else {
        return Some((value.into(), value.into()));
    };
    let function = function.to_ascii_lowercase();
    let kind = function.strip_prefix("repeating-").unwrap_or(&function);
    if !matches!(
        kind,
        "linear-gradient" | "radial-gradient" | "conic-gradient"
    ) || split_top_level_commas(value).len() != 1
    {
        return Some((value.into(), value.into()));
    }
    let parts = split_top_level_commas(rest.strip_suffix(')')?);
    if parts.iter().any(|s| s.trim().is_empty()) {
        return None;
    }
    let mut first = tokenize_paren_aware(&parts[0].to_ascii_lowercase());
    let prelude = first.iter().any(|s| s == "in")
        || matches!(
            first[0].as_str(),
            "to" | "at"
                | "from"
                | "circle"
                | "ellipse"
                | "closest-side"
                | "closest-corner"
                | "farthest-side"
                | "farthest-corner"
        )
        || first[0].starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '.' | '+'));
    let stops = &parts[usize::from(prelude)..];
    if stops.len() < 2 {
        return None;
    }
    let mut legacy = true;
    let mut out = Vec::new();
    let mut paint = Vec::new();
    for stop in stops {
        let mut tokens = tokenize_paren_aware(stop);
        let color = tokens[0].to_ascii_lowercase();
        if color_space(&color) || tokens.iter().any(|t| matches!(t.as_str(), "in" | "hue")) {
            return None;
        }
        legacy &= !["color(", "lab(", "oklab(", "lch(", "oklch(", "color-mix("]
            .iter()
            .any(|prefix| color.starts_with(prefix));
        let mut painted = stop.trim().to_owned();
        if let Some((em, current, inherited)) = context {
            let computed = crate::relative_rgb::compute(&color, current, inherited).or_else(|| {
                parse_rgba_ctx(&color, current, inherited)
                    .map(|c| (c, rgba_str((c.r, c.g, c.b), c.a)))
            });
            if let Some((rgba, text)) = computed {
                for pos in &mut tokens[1..] {
                    *pos = length(pos, em);
                }
                tokens[0] = rgba_str((rgba.r, rgba.g, rgba.b), rgba.a);
                painted = tokens.join(" ");
                tokens[0] = text;
            }
        }
        paint.push(painted);
        out.push(tokens.join(" "));
    }
    if prelude {
        let method = interpolation(&mut first, legacy)?;
        let spec = geometry(kind, first, context.map(|c| c.0))?;
        if !spec.is_empty() {
            paint.insert(0, spec.clone());
        }
        let header = format!("{spec} {method}");
        if !header.trim().is_empty() {
            out.insert(0, header.trim().to_owned());
        }
    }
    Some((
        format!("{function}({})", out.join(", ")),
        format!("{function}({})", paint.join(", ")),
    ))
}

/// Validate and canonicalize a specified single-gradient background image.
pub fn serialize_gradient(value: &str) -> Option<String> {
    gradient(value, None).map(|(text, _)| text)
}

pub(crate) fn computed_gradient(
    value: &str,
    em: f32,
    current: Rgb,
    inherited: Rgb,
) -> Option<(String, String)> {
    let (text, paint) = gradient(value, Some((em, current, inherited)))?;
    (value.contains("-gradient(") && split_top_level_commas(value).len() == 1)
        .then_some((text, paint))
}
