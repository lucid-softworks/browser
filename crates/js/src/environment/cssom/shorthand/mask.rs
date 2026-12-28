//! A mask has eight layered longhands. Its six mask-border longhands are
//! reset once, independently of the number of layers.
use super::*;

const BORDER: [&str; 6] = ["none", "alpha", "0", "stretch", "0", "auto"];
const INITIAL: [&str; 8] = [
    "none",
    "0% 0%",
    "auto",
    "repeat",
    "border-box",
    "border-box",
    "add",
    "match-source",
];

fn length(s: &str) -> bool {
    numeric(s).is_some_and(|(n, u)| u == "%" || calc::unit(u) || n == 0. && u.is_empty())
        || function(s, "calc")
}
fn position(tokens: &[&str]) -> Option<String> {
    let x = |s: &str| matches!(s, "left" | "right");
    let y = |s: &str| matches!(s, "top" | "bottom");
    Some(match tokens {
        [] => INITIAL[1].into(),
        [a] if y(a) => format!("center {a}"),
        [a] => format!("{a} center"),
        [a, b] if y(a) && (x(b) || *b == "center") || *a == "center" && x(b) => format!("{b} {a}"),
        [a, b] if !y(a) && !x(b) => format!("{a} {b}"),
        [a, b, c] if x(a) && length(b) && (y(c) || *c == "center") => tokens.join(" "),
        [a, b, c] if (x(a) || *a == "center") && y(b) && length(c) => tokens.join(" "),
        [a, b, c, d] if x(a) && length(b) && y(c) && length(d) => tokens.join(" "),
        [a, b, c, d] if y(a) && length(b) && x(c) && length(d) => format!("{c} {d} {a} {b}"),
        _ => return None,
    })
}
/// Both layered shorthands share image, position, size, repeat, origin and
/// clip grammar. Their last two slots and initial boxes differ.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Mask,
    Background,
    FinalBackground,
}
pub(super) fn layer(input: &str, kind: Kind) -> Option<[String; 8]> {
    let mask = kind == Kind::Mask;
    if input.is_empty() {
        return None;
    }
    let mut fields = if mask { INITIAL } else { background::INITIAL }.map(str::to_owned);
    let tokens = if let Some(i) = find(input, '/') {
        let mut tokens = words(&input[..i]);
        tokens.push("/");
        tokens.extend(words(&input[i + 1..]));
        tokens
    } else {
        words(input)
    };
    let mut position_tokens = Vec::new();
    let mut repeats = Vec::new();
    let mut boxes = Vec::new();
    let mut seen = [false; 8];
    // Keywords are ASCII-insensitive, but URL contents are not.
    let tokens = tokens
        .into_iter()
        .map(|word| match word.split_once('(') {
            Some((name, body)) => format!("{}({body}", name.to_ascii_lowercase()),
            None => word.to_ascii_lowercase(),
        })
        .collect::<Vec<_>>();
    let mut it = tokens.iter().map(String::as_str).peekable();
    let is_position =
        |s: &str| matches!(s, "top" | "bottom" | "left" | "right" | "center") || length(s);
    let mut after_position = false;
    while let Some(token) = it.next() {
        let size_allowed = after_position;
        after_position = false;
        let index = match token {
            "none" => 0,
            "match-source" | "alpha" | "luminance" if mask => 7,
            "add" | "subtract" | "intersect" | "exclude" if mask => 6,
            "fixed" | "scroll" | "local" if !mask => 6,
            _ if kind == Kind::FinalBackground
                && !wide(token)
                && super::super::validation::color(token) =>
            {
                7
            }
            "border-area" | "text" if !mask => {
                boxes.push(token);
                continue;
            }
            "repeat" | "no-repeat" | "repeat-x" | "repeat-y" | "round" | "space" => {
                if !repeats.is_empty() {
                    return None;
                }
                repeats.push(token);
                if let Some(next) =
                    it.next_if(|&s| matches!(s, "repeat" | "no-repeat" | "space" | "round"))
                {
                    repeats.push(next)
                }
                continue;
            }
            "border-box" | "padding-box" | "content-box" | "fill-box" | "stroke-box"
            | "view-box" | "no-clip" => {
                if !mask && !matches!(token, "border-box" | "padding-box" | "content-box") {
                    return None;
                }
                boxes.push(token);
                continue;
            }
            "/" if size_allowed => {
                seen[2] = true;
                let size = it.next()?;
                fields[2] = size.into();
                if !matches!(size, "cover" | "contain") {
                    if size != "auto" && !length(size) {
                        return None;
                    }
                    if let Some(second) = it.next_if(|&s| s == "auto" || length(s)) {
                        if second != "auto" {
                            fields[2] = format!("{size} {second}")
                        }
                    }
                }
                continue;
            }
            _ if position_tokens.is_empty() && is_position(token) => {
                position_tokens.push(token);
                while let Some(next) = it.next_if(|s| is_position(s)) {
                    position_tokens.push(next)
                }
                after_position = true;
                continue;
            }
            _ if token.ends_with(')')
                && token.split_once('(').is_some_and(|(name, _)| {
                    matches!(
                        name,
                        "url"
                            | "image"
                            | "image-set"
                            | "cross-fade"
                            | "element"
                            | "paint"
                            | "light-dark"
                    ) || name.ends_with("-gradient")
                }) =>
            {
                0
            }
            _ => return None,
        };
        if seen[index] {
            return None;
        }
        seen[index] = true;
        fields[index] = token.into();
    }
    fields[1] = position(&position_tokens)?;
    fields[3] = match repeats.as_slice() {
        [] => INITIAL[3].into(),
        [a] => (*a).into(),
        ["repeat", "no-repeat"] => "repeat-x".into(),
        ["no-repeat", "repeat"] => "repeat-y".into(),
        [a, b] if !a.contains("repeat-") && !b.contains("repeat-") => {
            if a == b {
                (*a).into()
            } else {
                repeats.join(" ")
            }
        }
        _ => return None,
    };
    if !mask {
        let (origin, clip) = match boxes.as_slice() {
            [] => ("padding-box", "border-box"),
            ["border-area", "text"] | ["text", "border-area"] => ("border-box", "border-area text"),
            [a @ ("border-area" | "text")] => ("border-box", *a),
            [a] => (*a, *a),
            [a, b] if !matches!(*a, "text" | "border-area") => (*a, *b),
            _ => return None,
        };
        fields[4] = origin.into();
        fields[5] = clip.into();
        return Some(fields);
    }
    let (origin, clip) = match boxes.as_slice() {
        [] => ("border-box", "border-box"),
        ["no-clip"] => ("border-box", "no-clip"),
        [a] => (*a, *a),
        ["no-clip", b] if *b != "no-clip" => (*b, "no-clip"),
        [a, b] if *a != "no-clip" => (*a, *b),
        _ => return None,
    };
    fields[4] = origin.into();
    fields[5] = clip.into();
    Some(fields)
}

pub(crate) fn expand(value: &str) -> Option<Vec<String>> {
    let layers = split(value, |c| c == ',')
        .into_iter()
        .map(|s| layer(s, Kind::Mask))
        .collect::<Option<Vec<_>>>()?;
    let mut out: Vec<String> = (0..8)
        .map(|i| {
            layers
                .iter()
                .map(|l| l[i].as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .collect();
    out.extend(BORDER.map(str::to_owned));
    Some(out)
}

pub(super) fn serialize(values: &[&str]) -> String {
    if values[8..] != BORDER {
        return String::new();
    }
    let columns = values[..8]
        .iter()
        .map(|v| split(v, |c| c == ','))
        .collect::<Vec<_>>();
    let count = columns[0].len();
    if !columns.iter().all(|c| c.len() == count) {
        return String::new();
    }
    let mut layers = Vec::new();
    for i in 0..count {
        let v = |index: usize| columns[index][i];
        let mut parts = vec![];
        if v(0) != INITIAL[0] {
            parts.push(v(0))
        }
        if v(1) != INITIAL[1] || v(2) != INITIAL[2] {
            parts.push(v(1))
        }
        if v(2) != INITIAL[2] {
            parts.extend(["/", v(2)])
        }
        if v(3) != INITIAL[3] {
            parts.push(v(3))
        }
        if v(4) == v(5) {
            if v(4) != INITIAL[4] {
                parts.push(v(4))
            }
        } else if v(4) == INITIAL[4] && v(5) == "no-clip" {
            parts.push("no-clip")
        } else {
            parts.extend([v(4), v(5)])
        }
        for j in [6, 7] {
            if v(j) != INITIAL[j] {
                parts.push(v(j))
            }
        }
        layers.push(if parts.is_empty() {
            "none".into()
        } else {
            parts.join(" ")
        });
    }
    layers.join(", ")
}
