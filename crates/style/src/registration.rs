//! Grammar and initial-value checks shared by @property and CSS.registerProperty.
use crate::{
    custom_ident,
    math::{self, Metrics, Quantity},
};

fn component(s: &str) -> Option<(&str, char)> {
    let s = s.trim();
    let (base, multiplier) = if let Some(base) = s.strip_suffix('+') {
        (base, '+')
    } else if let Some(base) = s.strip_suffix('#') {
        (base, '#')
    } else {
        (s, ' ')
    };
    match base {
        "<transform-list>" if multiplier == ' ' => Some(("<transform-function>", '+')),
        "<angle>"
        | "<color>"
        | "<custom-ident>"
        | "<image>"
        | "<integer>"
        | "<length>"
        | "<length-percentage>"
        | "<number>"
        | "<percentage>"
        | "<resolution>"
        | "<string>"
        | "<time>"
        | "<transform-function>"
        | "<url>" => Some((base, multiplier)),
        _ => custom_ident(base).map(|_| (base, multiplier)),
    }
}
pub fn valid_syntax(syntax: &str) -> bool {
    syntax.trim() == "*"
        || css::split_top_level(syntax, '|')
            .iter()
            .all(|part| component(part).is_some())
}

// Commas inside functions and whitespace inside strings are never separators.
// CSS closes open blocks and strings at EOF, but rejects unmatched closing tokens.
pub(crate) fn values(s: &str, separator: char) -> Option<Vec<&str>> {
    let mut result = vec![];
    let mut stack = vec![];
    let mut quote = None;
    let mut start = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            let mut count = 0;
            while count < 6 && chars.next_if(|(_, c)| c.is_ascii_hexdigit()).is_some() {
                count += 1
            }
            if count == 0 {
                chars.next();
            } else {
                chars.next_if(|(_, c)| c.is_ascii_whitespace());
            }
            continue;
        }
        if let Some(q) = quote {
            if matches!(c, '\n' | '\r' | '\x0c') {
                return None;
            }
            if c == q {
                quote = None
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' => {
                let name = s[..i]
                    .rsplit(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '-' | '_'))
                    .next()
                    .unwrap_or_default();
                if name.eq_ignore_ascii_case("var") {
                    return None;
                }
                stack.push(')')
            }
            '[' => stack.push(']'),
            '{' => stack.push('}'),
            ')' | ']' | '}' if stack.pop() != Some(c) => return None,
            ';' | '!' if stack.is_empty() => return None,
            _ if stack.is_empty()
                && ((separator == '+' && c.is_ascii_whitespace())
                    || (separator == '#' && c == ',')) =>
            {
                let item = s[start..i].trim();
                if separator == '#' || !item.is_empty() {
                    result.push(item)
                }
                start = i + c.len_utf8();
            }
            _ => (),
        }
    }
    result.push(s[start..].trim());
    Some(result)
}

pub(crate) fn string(s: &str) -> bool {
    let mut it = s.char_indices();
    let Some((_, q @ ('"' | '\''))) = it.next() else {
        return false;
    };
    while let Some((i, c)) = it.next() {
        if c == '\\' {
            it.next();
        } else if c == q {
            return i + 1 == s.len();
        }
    }
    true
}
pub(crate) fn url(s: &str) -> bool {
    let Some(body) = s.strip_prefix("url(").and_then(|v| v.strip_suffix(')')) else {
        return false;
    };
    let body = body.trim();
    string(body)
        || !body.contains(|c: char| c.is_ascii_whitespace() || matches!(c, '\'' | '"' | '(' | ')'))
}
fn dimension(kind: &str, value: &str) -> bool {
    let calculated = value.starts_with("calc(");
    if !calculated {
        let Some((n, unit)) = math::numeric(value) else {
            return false;
        };
        if kind == "<integer>" {
            return unit.is_empty() && !value.contains(['.', 'e']);
        }
        if unit.is_empty() && n == 0. && matches!(kind, "<length>" | "<length-percentage>") {
            return true;
        }
        if !unit.bytes().all(|b| b.is_ascii_alphabetic() || b == b'%') {
            return false;
        }
    }
    // Font-dependent dimensions have no context at registration time. A
    // viewport unit is permitted, even though its eventual size can change.
    let metrics = Metrics {
        fs: f64::NAN,
        rfs: f64::NAN,
        ..Metrics::default()
    };
    match math::parse(value, metrics) {
        Some(Quantity::Scalar(_)) => matches!(kind, "<integer>" | "<number>"),
        Some(Quantity::Angle(_)) => kind == "<angle>",
        Some(Quantity::Time(_)) => kind == "<time>",
        Some(Quantity::Resolution(x)) => kind == "<resolution>" && x >= 0.,
        Some(Quantity::Length(x, p)) if x.is_finite() => match kind {
            "<length-percentage>" => true,
            "<length>" => p == 0. && !value.contains('%'),
            "<percentage>" => x == 0. && value.contains('%'),
            _ => false,
        },
        _ => false,
    }
}

// A typed transform must be computationally independent. Check argument
// dimensions before any conversion to a layout-dependent affine transform.
fn transform(value: &str) -> bool {
    let Some((name, body)) = value.strip_suffix(')').and_then(|s| s.split_once('(')) else {
        return false;
    };
    let parts = css::split_top_level(body, ',');
    let args: Vec<_> = parts.iter().map(|s| s.trim()).collect();
    let scalar = |s: &str| dimension("<number>", s);
    let scale = |s: &str| scalar(s) || dimension("<percentage>", s);
    let length = |s: &str| dimension("<length-percentage>", s);
    let angle = |s: &str| dimension("<angle>", s) || math::numeric(s) == Some((0., ""));
    match (name, args.as_slice()) {
        ("matrix", [_, _, _, _, _, _])
        | ("matrix3d", [_, _, _, _, _, _, _, _, _, _, _, _, _, _, _, _]) => {
            args.iter().all(|x| scalar(x))
        }
        ("translate" | "translatex" | "translatey", [x]) => length(x),
        ("translate", [x, y]) => length(x) && length(y),
        ("translatez" | "perspective", [z]) => dimension("<length>", z),
        ("translate3d", [x, y, z]) => length(x) && length(y) && dimension("<length>", z),
        ("scale" | "scalex" | "scaley" | "scalez", [x]) => scale(x),
        ("scale", [x, y]) => scale(x) && scale(y),
        ("scale3d", [x, y, z]) => scale(x) && scale(y) && scale(z),
        ("rotate" | "rotatex" | "rotatey" | "rotatez" | "skew" | "skewx" | "skewy", [x]) => {
            angle(x)
        }
        ("rotate3d", [x, y, z, a]) => scalar(x) && scalar(y) && scalar(z) && angle(a),
        ("skew", [x, y]) => angle(x) && angle(y),
        _ => false,
    }
}

fn accepts(kind: &str, s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    match kind {
        "<string>" => string(s),
        "<custom-ident>" => custom_ident(s).is_some(),
        "<url>" => url(&lower),
        "<image>" => {
            url(&lower)
                || lower
                    .split_once('(')
                    .is_some_and(|(function, body)| match function {
                        "linear-gradient"
                        | "radial-gradient"
                        | "conic-gradient"
                        | "repeating-linear-gradient"
                        | "repeating-radial-gradient"
                        | "repeating-conic-gradient" => crate::serialize_gradient(&lower).is_some(),
                        "light-dark" => body.strip_suffix(')').is_some_and(|body| {
                            let arms = css::split_top_level(body, ',');
                            arms.len() == 2 && arms.iter().all(|arm| !arm.trim().is_empty())
                        }),
                        _ => false,
                    })
        }
        "<color>" => crate::parse_rgba_ctx(s, (0, 0, 0), (0, 0, 0)).is_some(),
        "<transform-function>" => transform(&lower),
        _ if kind.starts_with('<') => dimension(kind, &lower),
        _ => custom_ident(kind) == custom_ident(s),
    }
}
pub fn valid(syntax: &str, initial: Option<&str>) -> bool {
    if !valid_syntax(syntax) {
        return false;
    }
    let Some(initial) = initial else { return true };
    let clean = css::strip_comments(initial);
    let s = clean.trim();
    let lower = s.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "inherit" | "initial" | "unset" | "revert" | "revert-layer" | "revert-rule"
    ) {
        return false;
    }
    if syntax.trim() == "*" {
        return values(initial, ' ').is_some() && (!lower.starts_with("url(") || url(&lower));
    }
    css::split_top_level(syntax, '|').iter().any(|part| {
        let Some((kind, separator)) = component(part) else {
            return false;
        };
        values(s, separator).is_some_and(|items| {
            items.iter().all(|item| {
                (separator == '+' || values(item, '+').is_some_and(|tokens| tokens.len() == 1))
                    && accepts(kind, item)
            })
        })
    })
}

#[test]
fn transforms_require_context_independent_arguments() {
    assert!(valid(
        "<transform-list>",
        Some("rotateX(0deg) translateX(10px)")
    ));
    for x in [
        "translateX(1em)",
        "translateY(1lh)",
        "rotate(10deg) translateX(1em)",
        "scale()",
    ] {
        assert!(!valid("<transform-list>", Some(x)), "{x}");
    }
}
