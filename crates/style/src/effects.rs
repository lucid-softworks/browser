//! Computed values for image geometry, clipping and transitions.
use crate::{
    computed_style::{num, px},
    math, parse_bg_size, parse_length_fs, parse_position, split_top_level_commas,
    tokenize_paren_aware, BgLen, BgSize, ComputedStyle,
};

fn component(value: BgLen) -> String {
    match value {
        BgLen::Auto => "auto".into(),
        BgLen::Px(v) => px(v),
        BgLen::Pct(p) => format!("{}%", num(p * 100.)),
        BgLen::Calc(p, offset) => {
            let op = if offset < 0. { "-" } else { "+" };
            format!("calc({}% {op} {})", num(p * 100.), px(offset.abs()))
        }
    }
}

pub(crate) fn position((x, y): (BgLen, BgLen)) -> String {
    format!("{} {}", component(x), component(y))
}

pub(crate) fn size(value: &BgSize) -> String {
    match value {
        BgSize::Auto => "auto".into(),
        BgSize::Cover => "cover".into(),
        BgSize::Contain => "contain".into(),
        BgSize::Exact(x, BgLen::Auto) => component(*x),
        BgSize::Exact(x, y) => position((*x, *y)),
        BgSize::Calculated(v) => v.axes.join(" "),
    }
}

pub(crate) fn origin(value: &str, font_size: f32) -> Option<String> {
    let tokens = tokenize_paren_aware(value);
    let (xy, z) = match tokens.as_slice() {
        [_, _, z] => (&tokens[..2], parse_length_fs(z, font_size)?),
        [_] | [_, _] => (&tokens[..], 0.),
        _ => return None,
    };
    let mut text = position(parse_position(&xy.join(" "), font_size)?);
    if z != 0. {
        text.push(' ');
        text.push_str(&px(z));
    }
    Some(text)
}

impl ComputedStyle {
    /// CSSOM resolves percentages against the used transform reference box.
    pub fn resolved_transform_origin(&self, width: f32, height: f32) -> String {
        // The client rectangle includes transforms. Recover definite border-box
        // dimensions on transformed elements before resolving percentages.
        let (width, height) = if self.transform.is_some()
            || self.extra_properties.contains_key("scale")
            || self.extra_properties.contains_key("rotate")
        {
            let border_box = self.box_sizing == crate::BoxSizing::BorderBox;
            let extent = |specified: Option<f32>, fallback: f32, edges: f32| {
                specified.map_or(
                    fallback,
                    |n| if border_box { n.max(edges) } else { n + edges },
                )
            };
            (
                extent(
                    self.width,
                    width,
                    self.padding.left + self.padding.right + self.border.left + self.border.right,
                ),
                extent(
                    self.height,
                    height,
                    self.padding.top + self.padding.bottom + self.border.top + self.border.bottom,
                ),
            )
        } else {
            (width, height)
        };
        let text = self.get_property("transform-origin");
        let mut parts = tokenize_paren_aware(&text);
        if parts.len() < 2 {
            return text;
        }
        let Some((x, y)) = parse_position(&parts[..2].join(" "), self.font_size) else {
            return text;
        };
        let resolve = |value, extent| match value {
            BgLen::Px(v) => px(v),
            BgLen::Pct(p) => px(p * extent),
            BgLen::Calc(p, v) => px(p * extent + v),
            BgLen::Auto => px(extent * 0.5),
        };
        parts[0] = resolve(x, width);
        parts[1] = resolve(y, height);
        parts.join(" ")
    }
}

const CORNERS: [&str; 4] = [
    "border-top-left-radius",
    "border-top-right-radius",
    "border-bottom-right-radius",
    "border-bottom-left-radius",
];

fn radius(token: &str, font_size: f32) -> Option<String> {
    if let Some(n) = token.strip_suffix('%') {
        let n = n.parse::<f32>().ok()?;
        return (n.is_finite() && n >= 0.).then(|| format!("{}%", num(n)));
    }
    parse_length_fs(token, font_size)
        .filter(|n| *n >= 0.)
        .map(px)
}

fn radii(value: &str, font_size: f32) -> Option<[String; 4]> {
    let tokens = tokenize_paren_aware(value);
    let values = tokens
        .iter()
        .map(|t| radius(t, font_size))
        .collect::<Option<Vec<_>>>()?;
    let [a, b, c, d] = match values.as_slice() {
        [a] => [a, a, a, a],
        [a, b] => [a, b, a, b],
        [a, b, c] => [a, b, c, b],
        [a, b, c, d] => [a, b, c, d],
        _ => return None,
    };
    Some([a, b, c, d].map(Clone::clone))
}

fn ellipse(x: &str, y: &str) -> String {
    if x == y {
        x.into()
    } else {
        format!("{x} {y}")
    }
}

fn transition(style: &mut ComputedStyle, value: &str) -> Option<()> {
    let mut properties = Vec::new();
    let mut easings = Vec::new();
    let mut durations = Vec::new();
    let mut delays = Vec::new();
    let mut behaviors = Vec::new();
    for layer in split_top_level_commas(value) {
        let mut duration = None;
        let mut delay = None;
        let mut behavior = None;
        let mut property = None;
        let mut easing = None;
        if layer.trim().is_empty() {
            return None;
        }
        for token in tokenize_paren_aware(&layer) {
            if matches!(token.as_str(), "normal" | "allow-discrete") {
                if behavior.replace(token).is_some() {
                    return None;
                }
            } else if let Some(time) =
                math::Metrics::current(style.font_size).dimension("transition-delay", &token, None)
            {
                if duration.is_none() {
                    if time.starts_with('-') {
                        return None;
                    }
                    duration = Some(time);
                } else if delay.replace(time).is_some() {
                    return None;
                }
            } else if matches!(
                token.as_str(),
                "linear"
                    | "ease"
                    | "ease-in"
                    | "ease-out"
                    | "ease-in-out"
                    | "step-start"
                    | "step-end"
            ) || ["steps(", "cubic-bezier(", "linear("]
                .iter()
                .any(|fn_name| token.starts_with(fn_name) && token.ends_with(')'))
            {
                if easing.replace(token).is_some() {
                    return None;
                }
            } else {
                if property.is_some()
                    || token.starts_with(|c: char| c.is_ascii_digit() || c == '.')
                    || !token
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
                {
                    return None;
                }
                property = Some(token);
            }
        }
        properties.push(property.unwrap_or_else(|| "all".into()));
        easings.push(easing.unwrap_or_else(|| "ease".into()));
        durations.push(duration.unwrap_or_else(|| "0s".into()));
        delays.push(delay.unwrap_or_else(|| "0s".into()));
        behaviors.push(behavior.unwrap_or_else(|| "normal".into()));
    }
    for (name, values) in [
        ("transition-property", properties),
        ("transition-timing-function", easings),
        ("transition-duration", durations),
        ("transition-delay", delays),
        ("transition-behavior", behaviors),
    ] {
        style
            .extra_properties
            .insert(name.into(), values.join(", "));
    }
    Some(())
}

pub(crate) fn apply(style: &mut ComputedStyle, parent: &ComputedStyle, prop: &str, value: &str) {
    let original = value;
    let lower = value.trim().to_ascii_lowercase();
    let value = lower.as_str();
    if matches!(value, "inherit" | "initial" | "unset") {
        let keys: &[&str] = match prop {
            "border-radius" => &CORNERS,
            "transition" => &[
                "transition-property",
                "transition-timing-function",
                "transition-duration",
                "transition-delay",
                "transition-behavior",
            ],
            _ => std::slice::from_ref(&prop),
        };
        for &key in keys {
            if value == "inherit" {
                style
                    .extra_properties
                    .insert(key.into(), parent.get_property(key));
            } else {
                style.extra_properties.remove(key);
            }
        }
        return;
    }
    let font = style.font_size;
    let computed = match prop {
        "transition" => {
            transition(style, value);
            return;
        }
        "transition-duration" | "transition-behavior" | "mask-size" => {
            let values = split_top_level_commas(value)
                .iter()
                .map(|token| match prop {
                    "transition-duration" => math::Metrics::current(font)
                        .dimension("transition-delay", token, None)
                        .filter(|s| !s.starts_with('-')),
                    "transition-behavior" => matches!(token.trim(), "normal" | "allow-discrete")
                        .then(|| token.trim().to_owned()),
                    _ => {
                        let parsed = parse_bg_size(token, font);
                        (parsed != BgSize::Auto || matches!(token.trim(), "auto" | "auto auto"))
                            .then(|| size(&parsed))
                    }
                })
                .collect::<Option<Vec<_>>>();
            values.map(|list| list.join(", "))
        }
        "clip-path" if value == "none" => Some(value.into()),
        "clip-path" => crate::shapes::clip_shape(original, style),
        "scroll-snap-type" => match value.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["none"] => Some("none".into()),
            [axis @ ("x" | "y" | "both" | "inline" | "block")]
            | [axis @ ("x" | "y" | "both" | "inline" | "block"), "proximity"] => {
                Some(axis.to_string())
            }
            [axis @ ("x" | "y" | "both" | "inline" | "block"), "mandatory"] => {
                Some(format!("{axis} mandatory"))
            }
            _ => None,
        },
        "perspective" if value == "none" => Some(value.into()),
        "perspective" | "shape-margin" | "outline-offset" => parse_length_fs(value, font)
            .filter(|v| prop == "outline-offset" || *v >= 0.)
            .map(px),
        "border-radius" => {
            let (x, y) = value.split_once('/').unwrap_or((value, value));
            if let (Some(x), Some(y)) = (radii(x, font), radii(y, font)) {
                for (i, name) in CORNERS.iter().enumerate() {
                    style
                        .extra_properties
                        .insert((*name).into(), ellipse(&x[i], &y[i]));
                }
            }
            return;
        }
        _ => match tokenize_paren_aware(value).as_slice() {
            [x] => radius(x, font),
            [x, y] => radius(x, font)
                .zip(radius(y, font))
                .map(|(a, b)| ellipse(&a, &b)),
            _ => None,
        },
    };
    if let Some(v) = computed {
        style.extra_properties.insert(prop.into(), v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compute(css_text: &str) -> ComputedStyle {
        let mut doc = dom::Document::new();
        let id = doc.append_element(doc.root(), "div");
        crate::cascade(
            &doc,
            &[css::parse(&format!("div {{ font-size:20px; {css_text} }}"))],
        )
        .remove(&id)
        .unwrap()
    }

    #[test]
    fn background_and_mask_geometry_use_the_local_font() {
        let style = compute("background:linear-gradient(red,blue) center / 1.5em 2em no-repeat padding-box content-box;
            background-position:25% 1em; object-position:1em 50%; mask-size:cover, 3em 40%");
        assert_eq!(style.get_property("background-size"), "30px 40px");
        assert_eq!(style.get_property("background-position"), "25% 20px");
        assert_eq!(style.get_property("background-clip"), "content-box");
        assert_eq!(style.get_property("object-position"), "20px 50%");
        assert_eq!(style.get_property("mask-size"), "cover, 60px 40%");
        assert_eq!(
            style.background_position,
            (BgLen::Pct(0.25), BgLen::Px(20.))
        );
    }

    #[test]
    fn computed_effect_lengths_and_elliptical_corners() {
        let style = compute(
            "clip-path:inset(1em 4px); shape-margin:.5em; outline-offset:-.25em;
            perspective:12em; border-radius:1em 5% / .5em 5% 2px;
            transform-origin:25% 50% 1em",
        );
        for (name, expected) in [
            ("clip-path", "inset(20px 4px)"),
            ("shape-margin", "10px"),
            ("outline-offset", "-5px"),
            ("perspective", "240px"),
            ("border-top-left-radius", "20px 10px"),
            ("border-top-right-radius", "5%"),
            ("border-bottom-right-radius", "20px 2px"),
            ("border-bottom-left-radius", "5%"),
        ] {
            assert_eq!(style.get_property(name), expected, "{name}");
        }
        assert_eq!(style.resolved_transform_origin(160., 80.), "40px 40px 20px");
    }

    #[test]
    fn single_axis_and_transform_reference_box() {
        let style =
            compute("overflow:auto clip; transform:scale(2); width:40px; height:20px; padding:5px");
        assert_eq!(style.get_property("overflow"), "auto clip");
        assert_eq!(style.resolved_transform_origin(100., 60.), "25px 15px");
    }

    #[test]
    fn scrolling_and_transition_longhands() {
        let style = compute(
            "overflow:clip auto; scroll-snap-type:y mandatory;
            transition:opacity 250ms linear, display .5s -100ms allow-discrete",
        );
        assert_eq!(style.get_property("overflow-x"), "clip");
        assert_eq!(style.get_property("overflow-y"), "auto");
        assert_eq!(style.get_property("scroll-snap-type"), "y mandatory");
        assert_eq!(style.get_property("transition-duration"), "0.25s, 0.5s");
        assert_eq!(style.get_property("transition-delay"), "0s, -0.1s");
        assert_eq!(
            style.get_property("transition-behavior"),
            "normal, allow-discrete"
        );
        assert_eq!(
            compute("overflow:visible scroll").get_property("overflow-x"),
            "auto"
        );
    }
}
