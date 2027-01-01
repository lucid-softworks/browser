//! Grid line identifiers and occurrences must survive numeric layout resolution.
use crate::{custom_ident, math, tokenize_paren_aware, ComputedStyle};

pub(crate) const AREA_LINES: [&str; 4] = [
    "grid-row-start",
    "grid-column-start",
    "grid-row-end",
    "grid-column-end",
];
const ROW_LINES: [&str; 2] = [AREA_LINES[0], AREA_LINES[2]];
const COLUMN_LINES: [&str; 2] = [AREA_LINES[1], AREA_LINES[3]];

fn longhands(name: &str) -> &[&str] {
    match name {
        "grid-area" => &AREA_LINES,
        "grid-row" => &ROW_LINES,
        "grid-column" => &COLUMN_LINES,
        _ => &[],
    }
}

fn omitted(start: &str) -> &str {
    if custom_ident(start).is_some() && !start.eq_ignore_ascii_case("span") {
        start
    } else {
        "auto"
    }
}

fn computed_line(value: &str) -> Option<String> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("auto") {
        return Some("auto".into());
    }
    if custom_ident(value).is_some() && !value.eq_ignore_ascii_case("span") {
        return Some(value.into());
    }
    let words = tokenize_paren_aware(value);
    let span = words.iter().any(|s| s.eq_ignore_ascii_case("span"));
    let mut integer = None;
    let mut ident = None;
    for word in &words {
        if word.eq_ignore_ascii_case("span") {
            continue;
        }
        if let Some(n) = math::number(word) {
            let n = if word.contains('(') {
                (n + 0.5).floor()
            } else if n.fract() == 0. {
                n
            } else {
                return None;
            };
            let n = if span && word.contains('(') {
                n.max(1.)
            } else {
                n
            };
            if n == 0. || span && n < 0. || integer.replace(n as i32).is_some() {
                return None;
            }
        } else if custom_ident(word).is_none() || ident.replace(word.as_str()).is_some() {
            return None;
        }
    }
    if integer.is_none() && ident.is_none() {
        return None;
    }
    let mut fields = Vec::new();
    if span {
        fields.push("span".to_owned());
    }
    if let Some(n) = integer {
        if !span || n != 1 || ident.is_none() {
            fields.push(n.to_string());
        }
    }
    if let Some(name) = ident {
        fields.push(name.into());
    }
    Some(fields.join(" "))
}

pub(crate) fn remember(style: &mut ComputedStyle, parent: &ComputedStyle, name: &str, value: &str) {
    let names = longhands(name);
    let names = if names.is_empty() {
        if !AREA_LINES.contains(&name) {
            return;
        }
        std::slice::from_ref(&name)
    } else {
        names
    };
    if matches!(
        value,
        "inherit" | "initial" | "unset" | "revert" | "revert-layer"
    ) {
        for &key in names {
            let val = if value == "inherit" {
                parent.get_property(key)
            } else {
                "auto".into()
            };
            style.extra_properties.insert(key.into(), val);
        }
        return;
    }
    let Some(mut fields) = value
        .split('/')
        .map(computed_line)
        .collect::<Option<Vec<_>>>()
    else {
        return;
    };
    if fields.len() > names.len() {
        return;
    }
    while fields.len() < names.len() {
        let from = usize::from(fields.len() == 3);
        fields.push(omitted(&fields[from]).into());
    }
    for (&key, val) in names.iter().zip(fields) {
        style.extra_properties.insert(key.into(), val);
    }
}

pub(crate) fn shorthand(style: &ComputedStyle, name: &str) -> String {
    let values = longhands(name)
        .iter()
        .map(|key| {
            style
                .extra_properties
                .get(*key)
                .map_or("auto", String::as_str)
        })
        .collect::<Vec<_>>();
    let mut end = values.len();
    while end > 1 && values[end - 1] == omitted(values[usize::from(end == 4)]) {
        end -= 1;
    }
    values[..end].join(" / ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_lines_omit_only_implied_endpoints() {
        let parent = ComputedStyle::default();
        for (name, value, expected) in [
            (
                "grid-area",
                "auto / header / auto / header",
                "auto / header",
            ),
            ("grid-column", "header / header", "header"),
            ("grid-row", "2 foo / auto", "2 foo"),
            ("grid-row", "span 1 foo / auto", "span foo"),
            ("grid-column", "span calc(-1) / auto", "span 1"),
            (
                "grid-area",
                "sidebar / auto / auto / auto",
                "sidebar / auto / auto",
            ),
        ] {
            let mut style = ComputedStyle::default();
            remember(&mut style, &parent, name, value);
            assert_eq!(style.get_property(name), expected, "{value}");
        }
    }
}
