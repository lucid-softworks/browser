//! Shorthand expansion and CSSOM value serialization use identical longhand order.
pub(super) mod grid;
use super::{calc, syntax::*, tables::*};
pub(super) mod background;
pub(super) mod mask;

const IMAGE: [&str; 5] = ["none", "100%", "1", "0", "stretch"];
pub(super) fn longhands(name: &str) -> &'static [&'static str] {
    if name == "all" {
        ALL_LONGHANDS
    } else {
        shorthand(name)
    }
}
pub(super) fn corner_shape(token: &str) -> Option<String> {
    let lower = token.to_ascii_lowercase();
    match lower.as_str() {
        "round" | "scoop" | "bevel" | "notch" | "squircle" | "square" => Some(lower),
        _ => {
            let inner = lower
                .strip_prefix("superellipse(")?
                .strip_suffix(')')?
                .trim();
            let exponent = match inner {
                "infinity" | "-infinity" => inner.to_owned(),
                _ => number(inner)
                    .filter(|v| v.is_finite())
                    .map(|v| v.to_string())
                    .or_else(|| calc::fold(inner))?,
            };
            Some(format!("superellipse({exponent})"))
        }
    }
}

fn four(v: &str) -> Option<[&str; 4]> {
    Some(match words(v).as_slice() {
        [a] => [*a; 4],
        [a, b] => [*a, *b, *a, *b],
        [a, b, c] => [*a, *b, *c, *b],
        [a, b, c, d] => [*a, *b, *c, *d],
        _ => return None,
    })
}
fn compress(v: &[&str]) -> String {
    let n = if v[1] != v[3] {
        4
    } else if v[0] != v[2] {
        3
    } else if v[0] != v[1] {
        2
    } else {
        1
    };
    v[..n].join(" ")
}
fn border(v: &str) -> [&str; 3] {
    let mut parts = [None; 3];
    for t in words(v) {
        let lower = t.to_ascii_lowercase();
        let i = if BORDER_STYLE_KW.contains(&lower.as_str()) {
            1
        } else if matches!(lower.as_str(), "thin" | "medium" | "thick")
            || numeric(t).is_some()
            || function(t, "calc")
        {
            0
        } else {
            2
        };
        parts[i].get_or_insert(t);
    }
    [
        parts[0].unwrap_or("medium"),
        parts[1].unwrap_or("none"),
        parts[2].unwrap_or("currentcolor"),
    ]
}
pub(super) fn canonical_factor(s: &str, fold: bool) -> String {
    if fold {
        if let Some(n) = calc::fold(s) {
            return n;
        }
    }
    if let Some((before, tail)) = s.split_once("sign(") {
        if let Some((inner, after)) = tail.split_once(')') {
            if let Some(rhs) = after.trim_start().strip_prefix('*').map(str::trim_start) {
                if let Some((_, rest)) = numeric(rhs) {
                    let suffix =
                        rest.trim_start_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
                    return format!(
                        "{before}{} * sign({inner}){suffix}",
                        &rhs[..rhs.len() - suffix.len()]
                    );
                }
            }
        }
    }
    s.into()
}
pub(super) fn flex(v: &str) -> Option<Vec<String>> {
    if matches!(v, "none" | "auto") {
        let n = if v == "none" { "0" } else { "1" };
        return Some(vec![n.into(), "auto".into(), n.into()]);
    }
    let mut factors = Vec::new();
    let mut basis = None;
    for t in words(v) {
        let calc = function(t, "calc");
        let is_num = if calc {
            let mut rest = t;
            let mut dim = false;
            while let Some((before, tail)) = rest.split_once("sign(") {
                dim |= dimensioned(before);
                rest = tail.split_once(')').map_or("", |(_, s)| s);
            }
            !dim && !dimensioned(rest)
        } else {
            number(t).is_some()
        };
        if is_num && factors.len() < 2 {
            factors.push(canonical_factor(t, true))
        } else if basis.is_none() && (!is_num || number(t) == Some(0.)) {
            basis = Some(if is_num {
                "0px".into()
            } else {
                canonical_factor(t, false)
            })
        } else {
            return None;
        }
    }
    if factors.is_empty() && basis.is_none() {
        return None;
    }
    factors.resize(2, "1".to_owned());
    factors.insert(1, basis.unwrap_or_else(|| "0%".into()));
    Some(factors)
}
fn dimensioned(s: &str) -> bool {
    s.as_bytes()
        .windows(2)
        .any(|w| w[0].is_ascii_digit() && (w[1].is_ascii_alphabetic() || w[1] == b'%'))
}
pub(super) fn intrinsic(s: &str) -> Option<Vec<String>> {
    let mut it = words(s).into_iter();
    let mut parts = vec![];
    while let Some(t) = it.next() {
        parts.push(if t.eq_ignore_ascii_case("auto") {
            format!("auto {}", it.next()?)
        } else {
            t.into()
        });
    }
    if parts.len() == 1 {
        parts.push(parts[0].clone())
    }
    (parts.len() == 2).then_some(parts)
}
fn variant(s: &str) -> Option<Vec<String>> {
    let mut vals = vec![String::new(); 7];
    if s == "none" {
        vals[0] = "none".into()
    } else if s != "normal" {
        let sets = [
            FV_LIGATURES,
            FV_CAPS,
            FV_ALTERNATES,
            FV_NUMERIC,
            FV_EAST_ASIAN,
            FV_POSITION,
            FV_EMOJI,
        ];
        for t in words(s) {
            let i = sets.iter().position(|set| set.contains(&t))?;
            if !vals[i].is_empty() {
                vals[i].push(' ')
            }
            vals[i].push_str(t);
        }
    }
    for v in &mut vals {
        if v.is_empty() {
            *v = "normal".into()
        }
    }
    Some(vals)
}
pub(super) fn expand(name: &str, v: &str) -> Option<Vec<String>> {
    let keys = longhands(name);
    if keys.is_empty() {
        return None;
    }
    let lower = v.to_ascii_lowercase();
    if wide(v) {
        return Some(vec![lower; keys.len()]);
    }
    if substitutions(&lower) {
        return None;
    }
    let s = lower.as_str();
    let parts = match name {
        "line-clamp" | "-webkit-line-clamp" => {
            return style::line_clamp::expand(name, v).map(Vec::from)
        }
        "place-content" => return style::parse_place_content(v).map(Vec::from),
        "background" => return background::expand(v),
        "mask" => return mask::expand(v),
        "flex" => return flex(if matches!(s, "none" | "auto") { s } else { v }),
        "font" => {
            let f = style::parse_font_shorthand(v)?;
            return Some(
                keys.iter()
                    .map(|&key| match key {
                        "font-style" => f.style.clone(),
                        "font-variant-caps" => f.caps.clone(),
                        "font-weight" => f.weight.clone(),
                        "font-stretch" => f.stretch.clone(),
                        "font-size" => f.size.clone(),
                        "line-height" => f.line_height.clone(),
                        "font-family" => f.family.clone(),
                        _ => "normal".into(),
                    })
                    .collect(),
            );
        }
        "grid-lanes" => return style::expand_lanes(v),
        "grid" | "grid-template" => return style::expand_grid(name, v),
        "grid-row" | "grid-column" | "grid-area" => return grid::expand(name, v),
        "font-variant" => return variant(s),
        "scroll-padding" | "scroll-padding-inline" | "scroll-padding-block" => {
            return style::scroll_padding::expand(name, v, None)
        }
        "contain-intrinsic-size" => return intrinsic(v),
        "marker" => vec![v; 3],
        "border-image" if s == "none" => IMAGE.to_vec(),
        "border" => {
            let mut out: Vec<_> = border(v).into_iter().flat_map(|t| [t; 4]).collect();
            out.extend(IMAGE);
            out
        }
        "border-top" | "border-right" | "border-bottom" | "border-left" | "column-rule"
        | "outline" => {
            let mut values = border(v);
            if name == "outline" {
                values.reverse()
            }
            values.to_vec()
        }
        "border-radius" => {
            let (h, vert) = v.split_once('/').unwrap_or((v, v));
            return Some(
                four(h)?
                    .into_iter()
                    .zip(four(vert)?)
                    .map(|(a, b)| if a == b { a.into() } else { format!("{a} {b}") })
                    .collect(),
            );
        }
        "list-style" => {
            let (mut pos, mut image, mut kind) = ("outside", "none", None);
            for t in words(v) {
                match t.to_ascii_lowercase().as_str() {
                    "inside" => pos = "inside",
                    "outside" => pos = "outside",
                    "none" if kind.is_some() => image = "none",
                    _ if function(t, "url") => image = t,
                    _ => kind = Some(t),
                }
            }
            return Some(vec![
                pos.into(),
                image.into(),
                style::counter_style_name(kind.unwrap_or("disc")),
            ]);
        }
        "white-space" => {
            let (mut collapse, mut wrap) = ("collapse", "wrap");
            for t in words(s) {
                match t {
                    "nowrap" => wrap = t,
                    "pre" => {
                        collapse = "preserve";
                        wrap = "nowrap"
                    }
                    "pre-wrap" => collapse = "preserve",
                    "pre-line" => collapse = "preserve-breaks",
                    "preserve" | "break-spaces" | "preserve-breaks" => collapse = t,
                    _ => {}
                }
            }
            vec![collapse, wrap]
        }
        "flex-flow" => {
            let (mut direction, mut wrap) = ("row", "nowrap");
            for t in words(s) {
                if matches!(t, "wrap" | "nowrap" | "wrap-reverse") {
                    wrap = t
                } else {
                    direction = t
                }
            }
            vec![direction, wrap]
        }
        _ if keys.len() == 4 => four(v)?.to_vec(),
        _ if pair(name) => match words(v).as_slice() {
            [a] => vec![*a, *a],
            [a, b] => vec![*a, *b],
            _ => return None,
        },
        _ => return None,
    };
    if name.starts_with("corner-") {
        return parts.into_iter().map(corner_shape).collect();
    }
    Some(parts.into_iter().map(str::to_owned).collect())
}
fn pair(name: &str) -> bool {
    name.starts_with("corner-") && shorthand(name).len() == 2
        || matches!(
            name,
            "contain-intrinsic-size"
                | "overflow"
                | "overscroll-behavior"
                | "gap"
                | "margin-inline"
                | "margin-block"
                | "scroll-padding-block"
                | "scroll-padding-inline"
                | "padding-inline"
                | "padding-block"
                | "inset-inline"
                | "inset-block"
        )
}
fn omit(v: &[&str], defaults: &[&str], fallback: &str) -> String {
    let parts: Vec<_> = v
        .iter()
        .zip(defaults)
        .filter_map(|(a, b)| (a != b).then_some(*a))
        .collect();
    if parts.is_empty() {
        fallback.into()
    } else {
        parts.join(" ")
    }
}
pub(super) fn serialize(name: &str, v: &[&str]) -> String {
    if v.is_empty() || v.contains(&"") {
        return String::new();
    }
    if v.iter().any(|s| wide(s)) {
        return if v.iter().all(|s| *s == v[0]) {
            v[0].to_ascii_lowercase()
        } else {
            String::new()
        };
    }
    match name {
        "line-clamp" | "-webkit-line-clamp" => style::line_clamp::serialize(name, v),
        "background" => background::serialize(v),
        "mask" => mask::serialize(v),
        "border-radius" => {
            let mut x = vec![];
            let mut y = vec![];
            for s in v {
                let t = words(s);
                let Some(a) = t.first() else {
                    return String::new();
                };
                x.push(*a);
                y.push(*t.get(1).unwrap_or(a));
            }
            if x == y {
                compress(&x)
            } else {
                format!("{} / {}", compress(&x), compress(&y))
            }
        }
        "border"
            if v[12..] == IMAGE
                && v[..12]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|a| a.iter().all(|s| *s == a[0])) =>
        {
            omit(
                &[v[0], v[4], v[8]],
                &["medium", "none", "currentcolor"],
                "medium",
            )
        }
        "grid-lanes" => style::serialize_lanes(v),
        "grid" | "grid-template" => style::serialize_grid(v),
        "grid-row" | "grid-column" | "grid-area" => grid::serialize(name, v),
        "border-image" if v == IMAGE => "none".into(),
        "border-top" | "border-right" | "border-bottom" | "border-left" | "column-rule" => {
            omit(v, &["medium", "none", "currentcolor"], "medium")
        }
        "outline" => omit(v, &["currentcolor", "none", "medium"], "medium"),
        "font" => {
            let [font_style, ligatures, caps, other @ .., weight, stretch, size, line_height, family] =
                v
            else {
                return String::new();
            };
            if *ligatures != "normal"
                || !matches!(*caps, "normal" | "small-caps")
                || other.iter().any(|&v| v != "normal")
            {
                return String::new();
            }
            style::FontShorthand {
                style: (*font_style).into(),
                caps: (*caps).into(),
                weight: (*weight).into(),
                stretch: (*stretch).into(),
                size: (*size).into(),
                line_height: (*line_height).into(),
                family: (*family).into(),
            }
            .serialize()
        }
        "font-variant" => {
            let value = omit(v, &["normal"; 7], "normal");
            if v.contains(&"none") && (v[0] != "none" || value != "none") {
                String::new()
            } else {
                value
            }
        }
        "list-style" => omit(&[v[0], v[2], v[1]], &["outside", "disc", "none"], "disc"),
        "flex" => format!("{} {} {}", v[0], v[2], v[1]),
        "place-content" if v[0] == v[1] => v[0].to_string(),
        "place-content" => v.join(" "),
        "flex-flow" => omit(v, &["row", "nowrap"], "row"),
        "white-space" => match v {
            ["collapse", "wrap"] => "normal".into(),
            ["collapse", "nowrap"] => "nowrap".into(),
            ["preserve", "nowrap"] => "pre".into(),
            ["preserve", "wrap"] => "pre-wrap".into(),
            ["preserve-breaks", "wrap"] => "pre-line".into(),
            ["break-spaces", "wrap"] => "break-spaces".into(),
            _ => v.join(" "),
        },
        "marker" if v[0] == v[1] && v[1] == v[2] => v[0].into(),
        _ if pair(name) => {
            if v[0] == v[1] {
                v[0].into()
            } else {
                v.join(" ")
            }
        }
        _ if v.len() == 4 => compress(v),
        _ => String::new(),
    }
}
