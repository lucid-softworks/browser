//! Specified-value serialization for anchor() inside inset values.
use super::{find, number, words};

fn arguments(body: &str, depth: usize) -> Option<String> {
    let (first, fallback) = match find(body, ',') {
        Some(i) => (&body[..i], Some(body[i + 1..].trim())),
        None => (body, None),
    };
    // Only split top-level tokens. The side itself can be a math function
    // with internal spaces and commas, and the fallback can nest anchor().
    let (name, side) = match words(first).as_slice() {
        [side] => (None, *side),
        [name, side] if name.starts_with("--") => (Some(*name), *side),
        [side, name] if name.starts_with("--") => (Some(*name), *side),
        _ => return None,
    };
    let mut result = String::from("anchor(");
    if let Some(name) = name {
        result.push_str(name);
        result.push(' ');
    }
    result.push_str(side);
    if let Some(fallback) = fallback {
        result.push_str(", ");
        if number(fallback) == Some(0.) {
            result.push_str("0px");
        } else {
            result.push_str(&serialize(fallback, depth + 1)?);
        }
    }
    result.push(')');
    Some(result)
}

fn calc(body: &str) -> Option<String> {
    // These reductions keep the anchor unevaluated until layout.
    match words(body).as_slice() {
        [term]
            if term
                .strip_prefix("anchor(")
                .is_some_and(|inner| find(inner, ')') == Some(inner.len().saturating_sub(1))) =>
        {
            Some(term.to_string())
        }
        [term, "/", divisor] => {
            let factor = number(divisor)?.recip();
            factor
                .is_finite()
                .then(|| format!("calc({factor} * {term})"))
        }
        [term, "+", percent]
            if term.starts_with("anchor(")
                && percent.strip_suffix('%').and_then(number).is_some() =>
        {
            Some(format!("calc({percent} + {term})"))
        }
        _ => None,
    }
}

pub(super) fn serialize(mut input: &str, depth: usize) -> Option<String> {
    if depth > 48 {
        return None;
    }
    let mut result = String::new();
    while let Some(start) = input.find("anchor(") {
        result.push_str(&input[..start]);
        let tail = &input[start + "anchor(".len()..];
        let end = find(tail, ')')?;
        result.push_str(&arguments(&tail[..end], depth)?);
        input = &tail[end + 1..];
    }
    result.push_str(input);
    if let Some(body) = result
        .strip_prefix("calc(")
        .and_then(|s| s.strip_suffix(')'))
    {
        if let Some(simplified) = calc(body.trim()) {
            return Some(simplified);
        }
    }
    Some(result)
}
