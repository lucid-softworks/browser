//! Grid placement shorthands inherit an omitted endpoint only from a
//! single named line, never from a numbered occurrence or a span.
use super::{calc, escape, split, words};

fn named(value: &str) -> Option<String> {
    let ident = style::custom_ident(value)?;
    (!ident.eq_ignore_ascii_case("span") && !ident.eq_ignore_ascii_case("auto"))
        .then(|| escape(&ident))
}

fn integer(word: &str, span: bool) -> Option<String> {
    if let Ok(n) = word.parse::<i64>() {
        return (n != 0 && (!span || n > 0)).then(|| n.to_string());
    }
    // Range limits on a calculation apply at computed-value time.
    if !word.contains('(') {
        return None;
    }
    let lower = word.to_ascii_lowercase();
    if let Some(body) = lower
        .strip_prefix("calc(")
        .and_then(|s| s.strip_suffix(')'))
    {
        if let ["sibling-index()", op, n] = words(body).as_slice() {
            let value = n.parse::<i64>().ok()?;
            let delta = match *op {
                "-" => value.checked_neg()?,
                "+" => value,
                _ => return None,
            };
            return Some(format!("calc({delta} + sibling-index())"));
        }
        if body.contains("sibling-index()") {
            calc::number(&lower.replace("sibling-index()", "1"))?;
            return Some(lower);
        }
    }
    let n = calc::number(&lower)?;
    n.is_finite().then(|| format!("calc({n})"))
}

pub(crate) fn line(value: &str) -> Option<String> {
    if value.eq_ignore_ascii_case("auto") {
        return Some("auto".into());
    }
    if let Some(ident) = named(value) {
        return Some(ident);
    }
    let tokens = words(value);
    let span = |s: &&str| s.eq_ignore_ascii_case("span");
    let (has_span, items) = if tokens.first().is_some_and(span) {
        (true, &tokens[1..])
    } else if tokens.last().is_some_and(span) {
        (true, &tokens[..tokens.len() - 1])
    } else {
        (false, &tokens[..])
    };
    if !(1..=2).contains(&items.len()) {
        return None;
    }
    let mut name = None;
    let mut number = None;
    for token in items {
        if let Some(ident) = named(token) {
            if name.replace(ident).is_some() {
                return None;
            }
        } else if number.replace(integer(token, has_span)?).is_some() {
            return None;
        }
    }
    if has_span && name.is_some() && number.as_deref() == Some("1") {
        number = None
    }
    let mut out = vec![];
    if has_span {
        out.push("span".to_owned())
    }
    out.extend(number);
    out.extend(name);
    Some(out.join(" "))
}

pub(crate) fn expand(name: &str, value: &str) -> Option<Vec<String>> {
    let count = if name == "grid-area" { 4 } else { 2 };
    let mut values = split(value, |c| c == '/')
        .into_iter()
        .map(line)
        .collect::<Option<Vec<_>>>()?;
    if values.len() > count {
        return None;
    }
    while values.len() < count {
        // The omitted column end refers to column start. All other
        // omitted lines refer to the first explicit line.
        let index = usize::from(values.len() == 3);
        let next = named(&values[index]).unwrap_or_else(|| "auto".into());
        values.push(next);
    }
    Some(values)
}

pub(super) fn serialize(name: &str, values: &[&str]) -> String {
    for end in 1..values.len() {
        let candidate = values[..end].join(" / ");
        if expand(name, &candidate).is_some_and(|v| v == values) {
            return candidate;
        }
    }
    values.join(" / ")
}
