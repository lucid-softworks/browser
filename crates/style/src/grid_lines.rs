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

fn computed_line(value: &str, font_size: f32) -> Option<String> {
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
        if let Some(n) = math::Metrics::current(font_size).number(word, None) {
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

/// Reject invalid placement declarations before either CSSOM or layout
/// can apply a partial shorthand. Other grid properties pass through.
pub(crate) fn remember(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    name: &str,
    value: &str,
) -> bool {
    let names = longhands(name);
    let names = if names.is_empty() {
        if !AREA_LINES.contains(&name) {
            return true;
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
        return true;
    }
    let Some(mut fields) = value
        .split('/')
        .map(|word| computed_line(word, style.font_size))
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    if fields.len() > names.len() {
        return false;
    }
    while fields.len() < names.len() {
        let from = usize::from(fields.len() == 3);
        fields.push(omitted(&fields[from]).into());
    }
    for (&key, val) in names.iter().zip(fields) {
        style.extra_properties.insert(key.into(), val);
    }
    true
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
    fn grid_track_division_preserves_relative_units() {
        assert_eq!(
            super::serialize_grid_template_tracks("calc((60% - 9em) / 3)", None).as_deref(),
            Some("calc(20% - 3em)")
        );
    }

    #[test]
    fn grid_lines_omit_only_implied_endpoints() {
        let parent = ComputedStyle::default();
        for (name, value, expected) in [
            (
                "grid-area",
                "auto / header / auto / header",
                "auto / header",
            ),
            ("grid-column", "calc(3 - sign(100em - 1px))", "2"),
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
/// A track list stores one copy of an auto-repeat group. Its used repetition
/// count depends on the space available on the corresponding layout axis.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridPattern {
    boundary: Vec<String>,
    pub names: Vec<Vec<String>>,
    pub repeat: Option<(std::ops::Range<usize>, bool)>,
}

impl GridPattern {
    pub fn expanded_names(&self, count: usize) -> Vec<Vec<String>> {
        let Some((group, _)) = &self.repeat else {
            return self.names.clone();
        };
        let mut result = self.names[..group.start].to_vec();
        for n in 0..count {
            if n == 0 {
                result.push(self.names[group.start].clone());
            } else {
                result.push(self.boundary.clone());
            }
            result.extend_from_slice(&self.names[group.start + 1..group.end]);
        }
        result.extend_from_slice(&self.names[group.end..]);
        result
    }
}

pub(crate) fn tokens(value: &str) -> Option<Vec<&str>> {
    let mut result = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (i, ch) in value.char_indices() {
        // A line-name list delimits itself even when it touches a track
        // breadth. Keep nested lists inside repeat() until its body is parsed.
        if depth == 0 && ch == '[' && i > start {
            result.push(&value[start..i]);
            start = i;
        }
        match ch {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.checked_sub(1)?,
            _ => {}
        }
        if depth == 0 && ch == ']' {
            result.push(&value[start..=i]);
            start = i + 1;
        } else if depth == 0 && ch.is_ascii_whitespace() {
            if i > start {
                result.push(&value[start..i]);
            }
            start = i + 1;
        }
    }
    if depth != 0 {
        return None;
    }
    if start < value.len() {
        result.push(&value[start..]);
    }
    Some(result)
}

pub(crate) fn pattern(value: &str, font: f32) -> Option<(Vec<crate::TrackSize>, GridPattern)> {
    use crate::{parse_track_size_fs, split_first_comma, MAX_GRID_TRACKS};
    let mut tracks = Vec::new();
    let mut data = GridPattern::default();
    data.names.push(Vec::new());
    let mut append = |word: &str| -> Option<()> {
        if let Some(names) = word.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            for name in names.split_whitespace() {
                data.names.last_mut()?.push(custom_ident(name)?);
            }
        } else {
            if tracks.len() >= MAX_GRID_TRACKS {
                return None;
            }
            tracks.push(parse_track_size_fs(&word.to_ascii_lowercase(), font)?);
            data.names.push(Vec::new());
        }
        Some(())
    };
    let mut index = 0usize;
    for token in tokens(value)? {
        if let Some(body) = token
            .strip_prefix("repeat(")
            .and_then(|s| s.strip_suffix(')'))
        {
            let (mode, body) = split_first_comma(body);
            let parts = tokens(body?)?;
            let size = parts.iter().filter(|s| !s.starts_with('[')).count();
            if size == 0 {
                return None;
            }
            let mode = mode.trim();
            let count = if matches!(mode, "auto-fill" | "auto-fit") {
                if data.repeat.is_some() {
                    return None;
                }
                for part in parts
                    .iter()
                    .rev()
                    .take_while(|s| s.starts_with('['))
                    .chain(parts.iter().take_while(|s| s.starts_with('[')))
                {
                    data.boundary.extend(
                        part.trim_matches(['[', ']'])
                            .split_whitespace()
                            .map(str::to_string),
                    );
                }
                data.repeat = Some((index..index + size, mode == "auto-fit"));
                1
            } else {
                let n = math::Metrics::current(font).number(mode, None)?;
                if n < 1. || n.fract() != 0. {
                    return None;
                }
                (n as usize).min(MAX_GRID_TRACKS)
            };
            for _ in 0..count {
                for part in &parts {
                    append(part)?;
                }
                index += size;
            }
        } else {
            append(token)?;
            index += usize::from(!token.starts_with('['));
        }
    }
    (!tracks.is_empty()).then_some((tracks, data))
}

#[test]
fn adjacent_line_names_delimit_track_breadths() {
    let (tracks, data) = pattern("repeat(2,[a]30px[b]) 40px", 16.).unwrap();
    assert_eq!(tracks.len(), 3);
    assert_eq!(data.names[0], ["a"]);
    assert_eq!(data.names[1], ["b", "a"]);
    assert_eq!(data.names[2], ["b"]);
}

#[test]
fn names_merge_at_repeated_boundaries() {
    let (tracks, data) = pattern("[a] repeat(auto-fill, [b] 10px [c] 20px [d]) [e]", 16.).unwrap();
    assert_eq!(tracks.len(), 2);
    let lines = data.expanded_names(2);
    assert_eq!(lines[0], ["a", "b"]);
    assert_eq!(lines[2], ["d", "b"]);
    assert_eq!(lines[4], ["d", "e"]);
}

/// Serialize a specified or computed explicit track list without expanding
/// repeats. Used values on a grid container are supplied by layout instead.
pub fn serialize_grid_template_tracks(value: &str, font: Option<f32>) -> Option<String> {
    fn sequence(
        input: &str,
        font: Option<f32>,
        nested: bool,
        fixed: bool,
        subgrid: bool,
    ) -> Option<String> {
        let mut fields = Vec::new();
        let mut prev_names = false;
        let mut seen_track = false;
        let mut seen_auto = false;
        for part in tokens(input)? {
            if let Some(names) = part.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                if prev_names && !subgrid {
                    return None;
                }
                prev_names = true;
                let mut labels = Vec::new();
                for label in names.split_whitespace() {
                    if label.eq_ignore_ascii_case("auto") || label.eq_ignore_ascii_case("span") {
                        return None;
                    }
                    custom_ident(label)?;
                    labels.push(label);
                }
                if subgrid || !labels.is_empty() {
                    fields.push(format!("[{}]", labels.join(" ")));
                }
                continue;
            }
            prev_names = false;
            seen_track = true;
            if let Some(body) = part
                .strip_prefix("repeat(")
                .and_then(|s| s.strip_suffix(')'))
            {
                if nested {
                    return None;
                }
                let (mode, body) = crate::split_first_comma(body);
                let mode = mode.trim();
                let count = if matches!(mode, "auto-fill" | "auto-fit") {
                    if seen_auto || (subgrid && mode == "auto-fit") {
                        return None;
                    }
                    seen_auto = true;
                    mode.into()
                } else if mode.contains('(') {
                    let n = math::Metrics::current(font.unwrap_or(16.)).number(mode, None)?;
                    if font.is_some() {
                        format!("{}", (n + 0.5).floor().max(1.))
                    } else {
                        mode.into()
                    }
                } else {
                    let n = mode.parse::<usize>().ok()?;
                    if n == 0 {
                        return None;
                    }
                    n.to_string()
                };
                let auto_repeat = matches!(mode, "auto-fill" | "auto-fit");
                let body = body?;
                if auto_repeat && tokens(body)?.iter().any(|token| token.ends_with("fr")) {
                    return None;
                }
                let child = sequence(body, font, true, fixed && !auto_repeat, subgrid)?;
                if child.is_empty() {
                    return None;
                }
                fields.push(format!("repeat({count}, {child})"));
            } else {
                if subgrid {
                    return None;
                }
                let size = crate::serialize_grid_auto_tracks(part, font)?;
                if fixed {
                    let definite = |v: &str| {
                        !matches!(v.trim(), "auto" | "min-content" | "max-content")
                            && !v.trim().ends_with("fr")
                            && !v.starts_with("fit-content(")
                    };
                    if let Some(minmax) = size
                        .strip_prefix("minmax(")
                        .and_then(|v| v.strip_suffix(')'))
                    {
                        let (min, max) = crate::split_first_comma(minmax);
                        if !definite(min) && !definite(max?) {
                            return None;
                        }
                    } else if !definite(&size) {
                        return None;
                    }
                }
                fields.push(size);
            }
        }
        (seen_track || subgrid).then(|| fields.join(" "))
    }
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Some("none".into());
    }
    if let Some(rest) = value.strip_prefix("subgrid") {
        let lines = sequence(rest, font, false, false, true)?;
        return Some(format!("subgrid {lines}").trim_end().into());
    }
    sequence(
        value,
        font,
        false,
        value.contains("auto-fill") || value.contains("auto-fit"),
        false,
    )
}

#[test]
fn explicit_repeat_syntax_and_relative_lengths() {
    assert_eq!(
        serialize_grid_template_tracks("[A] repeat(2, 2em [b c] 1fr) []", Some(10.)).unwrap(),
        "[A] repeat(2, 20px [b c] 1fr)"
    );
    assert!(serialize_grid_template_tracks("repeat(auto-fit, auto)", None).is_some());
    for invalid in [
        "(1fr) auto",
        "minmax((2px), 1fr)",
        "[auto] 1px",
        "1px [a] [b]",
        "auto repeat(auto-fit, auto)",
        "repeat(auto-fit, 1fr)",
        "repeat(2, repeat(2, 1px))",
        "repeat(auto-fill, 1px) repeat(auto-fit, 1px)",
    ] {
        assert!(
            serialize_grid_template_tracks(invalid, None).is_none(),
            "{invalid}"
        );
    }
}
