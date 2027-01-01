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

/// Serialize one bracketed name list for each inherited grid line. Fixed
/// repeats consume space before an auto-fill repeat gets its share.
pub fn resolved_subgrid(value: &str, tracks: usize) -> String {
    fn lists(text: &str) -> Vec<String> {
        text.split('[')
            .skip(1)
            .filter_map(|part| {
                let (names, _) = part.split_once(']')?;
                Some(format!(
                    "[{}]",
                    names.split_whitespace().collect::<Vec<_>>().join(" ")
                ))
            })
            .collect()
    }
    let limit = tracks.saturating_add(1).min(crate::MAX_GRID_TRACKS + 1);
    let mut lines = Vec::new();
    let mut fill = None;
    let mut rest = value;
    while let Some((prefix, repeat)) = rest.split_once("repeat(") {
        lines.extend(lists(prefix).into_iter().take(limit - lines.len()));
        let Some((body, tail)) = repeat.split_once(')') else {
            break;
        };
        rest = tail;
        let Some((count, pattern)) = body.split_once(',') else {
            continue;
        };
        let names = lists(pattern);
        if names.is_empty() {
            continue;
        }
        if count.trim().eq_ignore_ascii_case("auto-fill") {
            fill = Some((lines.len(), names));
        } else if let Ok(n) = count.trim().parse::<usize>() {
            let count = n.saturating_mul(names.len()).min(limit - lines.len());
            lines.extend(names.iter().cycle().take(count).cloned());
        }
    }
    lines.extend(lists(rest).into_iter().take(limit - lines.len()));
    if let Some((at, names)) = fill {
        let count = (limit - lines.len()) / names.len() * names.len();
        lines.splice(at..at, names.iter().cycle().take(count).cloned());
    }
    lines.resize(limit, "[]".into());
    format!("subgrid {}", lines.join(" "))
}

#[test]
fn subgrid_line_lists_fill_between_fixed_groups() {
    assert_eq!(
        resolved_subgrid("subgrid [a] repeat(auto-fill, [b]) [c]", 3),
        "subgrid [a] [b] [b] [c]"
    );
    assert_eq!(
        resolved_subgrid("subgrid repeat(2, [a] [b])", 2),
        "subgrid [a] [b] [a]"
    );
    assert_eq!(resolved_subgrid("subgrid [a b]", 1), "subgrid [a b] []");
}
