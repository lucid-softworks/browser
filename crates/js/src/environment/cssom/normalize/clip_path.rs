//! Validate and serialize clip sources and basic shapes before CSSOM writes.
use super::{calc, quoted, split, unescape, words};

fn length(v: &str, negative: bool, percent: bool) -> Option<String> {
    if v.contains('(') {
        return (calc::Metrics::default()
            .length(v, percent.then_some(100.))
            .is_some()
            && (percent || !v.contains('%')))
        .then(|| v.into());
    }
    let (n, unit) = calc::numeric(v)?;
    if !n.is_finite() || !negative && n < 0. {
        return None;
    }
    if unit.is_empty() && n == 0. {
        return Some("0px".into());
    }
    (calc::unit(unit) || percent && unit == "%").then(|| format!("{n}{unit}"))
}

fn polygon(body: &str) -> Option<String> {
    let points = split(body, |c| c == ',');
    let mut out = vec![];
    let tokens = words(points.first()?);
    let (rule, radius) = match tokens.as_slice() {
        [rule @ ("nonzero" | "evenodd"), tail @ ..] => (Some(*rule), tail),
        tokens => (None, tokens),
    };
    let rounded = radius.first() == Some(&"round");
    if rounded || rule.is_some() {
        let mut header = vec![];
        if rule == Some("evenodd") {
            header.push("evenodd".into());
        }
        if !radius.is_empty() {
            let ["round", r] = radius else {
                return None;
            };
            let r = length(r, false, false)?;
            if r != "0px" {
                header.push(format!("round {r}"));
            }
        }
        if !header.is_empty() {
            out.push(header.join(" "));
        }
    }
    let coords = &points[usize::from(rounded || rule.is_some())..];
    if coords.is_empty() {
        return None;
    }
    for point in coords {
        let parts = words(point);
        let [x, y] = parts.as_slice() else {
            return None;
        };
        out.push(format!(
            "{} {}",
            length(x, true, true)?,
            length(y, true, true)?
        ));
    }
    Some(format!("polygon({})", out.join(", ")))
}

fn path(body: &str) -> Option<String> {
    let args = split(body, |c| c == ',');
    let (rule, s) = match args.as_slice() {
        [s] | ["nonzero", s] => ("", *s),
        ["evenodd", s] => ("evenodd, ", *s),
        _ => return None,
    };
    let data = quoted(s)?;
    if data.len() + 2 != s.len() {
        return None;
    }
    let mut out = vec![];
    for segment in layout::svg::geometry::css_path_segments(&unescape(data))? {
        let command = match segment.command {
            b'z' => 'Z',
            c => c as char,
        };
        out.push(command.to_string());
        out.extend(segment.values.iter().map(ToString::to_string));
    }
    Some(format!("path({rule}\"{}\")", out.join(" ")))
}

fn shape(value: &str) -> Option<String> {
    let (name, body) = value.strip_suffix(')')?.split_once('(')?;
    if name.eq_ignore_ascii_case("path") {
        return path(body);
    }
    let lower = value.to_ascii_lowercase();
    let (name, body) = lower.strip_suffix(')')?.split_once('(')?;
    match name {
        "polygon" => polygon(body),
        "inset" => style::shape_outside(&lower, None),
        "circle" | "ellipse" => {
            let tokens = words(body);
            let n = tokens
                .iter()
                .position(|&s| s == "at")
                .unwrap_or(tokens.len());
            if n > if name == "circle" { 1 } else { 2 } {
                return None;
            }
            let mut radii = vec![];
            for &r in &tokens[..n] {
                radii.push(match r {
                    "closest-side" | "farthest-side" => r.into(),
                    _ => length(r, false, true)?,
                });
            }
            if radii.iter().all(|r| r == "closest-side") {
                radii.clear();
            }
            if n < tokens.len() {
                let position =
                    style::shape_outside(&format!("circle({})", tokens[n..].join(" ")), None)?;
                radii.push(
                    position
                        .strip_prefix("circle(")?
                        .strip_suffix(')')?
                        .to_owned(),
                );
            }
            Some(format!("{name}({})", radii.join(" ")))
        }
        "xywh" | "rect" => {
            let tokens = words(body);
            let (coords, tail) = tokens.split_at_checked(4)?;
            let mut result = vec![];
            for (i, &v) in coords.iter().enumerate() {
                result.push(if name == "rect" && v == "auto" {
                    "auto".into()
                } else {
                    length(v, name == "rect" || i < 2, true)?
                });
            }
            if !tail.is_empty() {
                if tail.first() != Some(&"round") {
                    return None;
                }
                let corners = style::shape_outside(&format!("inset(0 {})", tail.join(" ")), None)?;
                let corners = corners.strip_prefix("inset(0px ")?.strip_suffix(')')?;
                if corners != "round 0px" {
                    result.push(corners.into());
                }
            }
            Some(format!("{name}({})", result.join(" ")))
        }
        _ => None,
    }
}

pub(in super::super) fn serialize(v: &str) -> Option<String> {
    let v = v.trim();
    if v.eq_ignore_ascii_case("none") {
        return Some("none".into());
    }
    if let Some((name, body)) = v.strip_suffix(')').and_then(|s| s.split_once('(')) {
        if name.eq_ignore_ascii_case("url") {
            let s = body.trim();
            return (quoted(s).is_some_and(|q| q.len() + 2 == s.len())
                || !s.contains(['(', ')', '"', '\'', ' ', '\n', '\t']))
            .then(|| v.into());
        }
    }
    let mut geometry = None;
    let mut basic = None;
    for token in words(v) {
        let lower = token.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "border-box"
                | "padding-box"
                | "content-box"
                | "margin-box"
                | "fill-box"
                | "stroke-box"
                | "view-box"
        ) {
            if geometry.replace(lower).is_some() {
                return None;
            }
        } else if basic.replace(shape(token)?).is_some() {
            return None;
        }
    }
    match (basic, geometry) {
        (Some(s), Some(b)) if b != "border-box" => Some(format!("{s} {b}")),
        (Some(s), _) | (_, Some(s)) => Some(s),
        _ => None,
    }
}
