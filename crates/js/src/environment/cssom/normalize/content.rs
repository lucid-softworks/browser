//! The alternative-text list after a slash accepts strings and counters,
//! while images and quote keywords belong only to the generated content.
use super::super::{selector::ident, syntax::*};

fn string(token: &str) -> bool {
    quoted(token).is_some_and(|s| s.len() + 2 == token.len())
}

fn counter_style(value: &str) -> Option<String> {
    if let Some(body) = value
        .strip_prefix("symbols(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let mut items = words(body);
        let system = match items.first().copied()? {
            "cyclic" | "numeric" | "alphabetic" | "symbolic" | "fixed" => items.remove(0),
            _ => "symbolic",
        };
        if items.is_empty()
            || (items.len() < 2 && matches!(system, "numeric" | "alphabetic"))
            || items.iter().any(|s| !string(s) && !function(s, "url"))
        {
            return None;
        }
        if system != "symbolic" {
            items.insert(0, system);
        }
        return Some(format!("symbols({})", items.join(" ")));
    }
    let name = style::counter_style_name(value);
    (name != "none" && ident(value) == Some(value)).then_some(name)
}

fn counter(name: &str, body: &str) -> Option<String> {
    let required = if name == "counters" { 2 } else { 1 };
    let args = split(body, |c| c == ',');
    if !(required..=required + 1).contains(&args.len())
        || args.iter().any(|a| a.is_empty())
        || ident(args[0]) != Some(args[0])
        || (required == 2 && !string(args[1]))
    {
        return None;
    }
    let mut text = args[..required].join(", ");
    if let Some(kind) = args.get(required) {
        let kind = counter_style(kind)?;
        if kind != "decimal" {
            text.push_str(", ");
            text.push_str(&kind);
        }
    }
    Some(format!("{name}({text})"))
}

fn item(token: &str, alt: bool) -> Option<String> {
    if string(token) {
        return Some(token.into());
    }
    let lower = token.to_ascii_lowercase();
    if !alt
        && matches!(
            lower.as_str(),
            "open-quote" | "close-quote" | "no-open-quote" | "no-close-quote"
        )
    {
        return Some(lower);
    }
    let (name, args) = token.split_once('(')?;
    let name = name.to_ascii_lowercase();
    if !alt && name.ends_with("-gradient") {
        // CSS automatically closes an open function at the end of the value.
        let missing = token
            .matches('(')
            .count()
            .saturating_sub(token.matches(')').count());
        return style::serialize_gradient(&format!("{token}{}", ")".repeat(missing)));
    }
    let body = args.strip_suffix(')')?.trim();
    match name.as_str() {
        "counter" | "counters" => counter(&name, body),
        "attr" if ident(body).is_some() => Some(token.into()),
        "url" | "image" | "image-set" | "cross-fade" | "element" if !alt => Some(token.into()),
        _ => None,
    }
}

pub(in crate::environment::cssom) fn serialize(value: &str) -> Option<String> {
    let lower = value.trim().to_ascii_lowercase();
    if matches!(lower.as_str(), "normal" | "none") {
        return Some(lower);
    }
    let mut parts = Vec::new();
    for (i, list) in split(value, |c| c == '/').into_iter().enumerate() {
        if i > 1 || list.is_empty() {
            return None;
        }
        let tokens = words(list)
            .into_iter()
            .map(|t| item(t, i == 1))
            .collect::<Option<Vec<_>>>()?;
        parts.push(tokens.join(" "));
    }
    Some(super::strings(&parts.join(" / ")))
}
