//! Specified calc-size() values keep the intrinsic basis and relative units.
//! The size keyword is scoped to a single calculation, not its nested basis.
use super::{calc, split, words};

pub(in crate::environment::cssom) fn serialize(name: &str, value: &str) -> Option<String> {
    let dimension = name
        .strip_prefix("min-")
        .or_else(|| name.strip_prefix("max-"))
        .unwrap_or(name);
    if name != "flex-basis"
        && !matches!(dimension, "width" | "height" | "inline-size" | "block-size")
    {
        return None;
    }
    parse(name, value, 0)
}
fn parse(name: &str, value: &str, depth: u8) -> Option<String> {
    if depth >= 32 {
        return None;
    }
    let body = value.strip_prefix("calc-size(")?.strip_suffix(')')?;
    let args = split(body, |c| c == ',');
    let &[base, expression] = args.as_slice() else {
        return None;
    };
    let basis = match base {
        "auto" if !name.starts_with("max-") => base.into(),
        "content" if name == "flex-basis" => base.into(),
        "min-content" | "max-content" | "fit-content" | "any" => base.into(),
        nested if nested.starts_with("calc-size(") => parse(name, nested, depth + 1)?,
        _ => term(base, false)?,
    };
    let result = term(expression, base != "any")?;
    Some(format!("calc-size({basis}, {result})"))
}
fn canonical_dimension(word: &str) -> String {
    if let Some((n, unit)) = calc::numeric(word) {
        if matches!(unit, "cm" | "mm" | "q" | "in" | "pc" | "pt") {
            if let Some(value) = calc::compute(word, calc::Metrics::default()) {
                return value;
            }
        }
        return format!("{n}{unit}");
    }
    word.into()
}
fn product(terms: &[&str]) -> String {
    if let [value, op, factor] = terms {
        if let Ok(n) = factor.parse::<f64>() {
            if *op == "*" || (*op == "/" && n != 0.) {
                let k = if *op == "/" { 1. / n } else { n };
                return format!("{k} * {}", canonical_dimension(value));
            }
        }
    }
    terms
        .iter()
        .map(|v| canonical_dimension(v))
        .collect::<Vec<_>>()
        .join(" ")
}
fn term(expression: &str, allow_size: bool) -> Option<String> {
    if !calc::valid_size_term(expression, allow_size) {
        return None;
    }
    let terms = words(expression);
    let mut parts = vec![];
    let mut op = "+";
    let mut start = 0;
    for i in 0..=terms.len() {
        if i < terms.len() && !matches!(terms[i], "+" | "-") {
            continue;
        }
        let value = product(&terms[start..i]);
        let rank = match calc::numeric(&value) {
            Some((_, "%")) => 0,
            Some((_, unit)) if calc::unit(unit) => 1,
            _ => 2,
        };
        parts.push((rank, op, value));
        if i < terms.len() {
            op = terms[i];
        }
        start = i + 1;
    }
    if parts.len() == 1 {
        return Some(parts.pop()?.2);
    }
    if parts.iter().all(|(_, op, _)| *op == "+") {
        parts.sort_by_key(|p| p.0);
    }
    let mut out = String::new();
    for (_, op, value) in parts {
        if !out.is_empty() {
            out.push_str(&format!(" {op} "));
        }
        if words(&value).len() > 1 {
            out.push_str(&format!("({value})"))
        } else {
            out.push_str(&value)
        }
    }
    Some(out)
}
