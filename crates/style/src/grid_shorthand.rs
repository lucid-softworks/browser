//! Grid shorthands share the same expansion in the cascade and CSSOM.
use crate::{serialize_grid_areas, serialize_grid_auto_tracks, serialize_grid_template_tracks};

pub const GRID_KEYS: [&str; 6] = [
    "grid-template-rows",
    "grid-template-columns",
    "grid-template-areas",
    "grid-auto-rows",
    "grid-auto-columns",
    "grid-auto-flow",
];

/// Split at top-level delimiters only. Quoted area strings, bracketed line
/// names and track-size functions can each contain whitespace.
fn parts(value: &str) -> Option<Vec<&str>> {
    let mut fields = Vec::new();
    let mut rest = value.trim();
    while !rest.is_empty() {
        let mut depth = 0usize;
        let mut end = rest.len();
        if rest.starts_with(['"', '\'']) {
            end = rest[1..].find(rest.chars().next()?)? + 2;
        } else if rest.starts_with('[') {
            end = rest.find(']')? + 1;
        } else {
            for (i, c) in rest.char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => depth = depth.checked_sub(1)?,
                    _ if depth == 0 && (c.is_whitespace() || matches!(c, '[' | '"' | '\'')) => {
                        end = i;
                        break;
                    }
                    _ => {}
                }
            }
        }
        if end == 0 || depth != 0 {
            return None;
        }
        fields.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
    Some(fields)
}

fn area_rows(input: &str) -> Option<(String, String)> {
    let mut areas = Vec::new();
    let mut rows = Vec::new();
    let mut fields = parts(input)?.into_iter().peekable();
    while fields.peek().is_some() {
        let mut labels = Vec::new();
        let mut groups = 0;
        while fields.peek().is_some_and(|f| f.starts_with('[')) {
            groups += 1;
            labels.extend(fields.next()?.trim_matches(['[', ']']).split_whitespace());
        }
        if groups > 2 || groups == 2 && (areas.is_empty() || fields.peek().is_none()) {
            return None;
        }
        if !labels.is_empty() {
            rows.push(format!("[{}]", labels.join(" ")));
        }
        let Some(area) = fields.next() else { break };
        if !area.starts_with(['"', '\'']) {
            return None;
        }
        areas.push(area);
        let track = fields
            .next_if(|f| !f.starts_with(['[', '"', '\'']))
            .unwrap_or("auto");
        rows.push(serialize_grid_auto_tracks(track, None)?);
    }
    Some((
        serialize_grid_template_tracks(&rows.join(" "), None)?,
        serialize_grid_areas(&areas.join(" "))?,
    ))
}

pub fn expand_grid(name: &str, input: &str) -> Option<Vec<String>> {
    let mut out = ["none", "none", "none", "auto", "auto", "row"].map(String::from);
    let input = input.trim();
    if !input.eq_ignore_ascii_case("none") {
        let (left, right) = input
            .split_once('/')
            .map_or((input, None), |(a, b)| (a.trim(), Some(b.trim())));
        if left.contains(['"', '\'']) {
            (out[0], out[2]) = area_rows(left)?;
            if let Some(columns) = right {
                if columns.contains("repeat(")
                    || columns == "none"
                    || columns.starts_with("subgrid")
                {
                    return None;
                }
                out[1] = serialize_grid_template_tracks(columns, None)?;
            }
        } else {
            for (i, side) in [left, right?].into_iter().enumerate() {
                let mut parts = side.split_whitespace().peekable();
                if !matches!(parts.peek(), Some(&"auto-flow" | &"dense")) {
                    out[i] = serialize_grid_template_tracks(side, None)?;
                    continue;
                }
                if name != "grid" || out[5] != "row" || (i == 1 && left.contains("auto-flow")) {
                    return None;
                }
                let dense = parts.next_if_eq(&"dense").is_some();
                if parts.next()? != "auto-flow" {
                    return None;
                }
                let dense = dense || parts.next_if_eq(&"dense").is_some();
                out[5] = match (i, dense) {
                    (0, false) => "row",
                    (0, true) => "dense",
                    (_, false) => "column",
                    _ => "column dense",
                }
                .into();
                let sizes = parts.collect::<Vec<_>>().join(" ");
                if !sizes.is_empty() {
                    out[3 + i] = serialize_grid_auto_tracks(&sizes, None)?;
                }
            }
        }
    }
    Some(out[..if name == "grid" { 6 } else { 3 }].to_vec())
}

pub fn serialize_grid(v: &[&str]) -> String {
    let [rows, cols, areas, implicit @ ..] = v else {
        return String::new();
    };
    if !implicit.is_empty() && implicit != ["auto", "auto", "row"] {
        let [auto_rows, auto_cols, flow] = implicit else {
            return String::new();
        };
        if *areas != "none" {
            return String::new();
        }
        let mut auto = "auto-flow".to_owned();
        if flow.ends_with("dense") {
            auto.push_str(" dense");
        }
        let column = flow.starts_with("column");
        let (empty, other, sizes) = if column {
            (cols, auto_rows, auto_cols)
        } else {
            (rows, auto_cols, auto_rows)
        };
        if *empty != "none" || *other != "auto" {
            return String::new();
        }
        if *sizes != "auto" {
            auto.push(' ');
            auto.push_str(sizes);
        }
        return if column {
            format!("{rows} / {auto}")
        } else {
            format!("{auto} / {cols}")
        };
    }
    if *areas == "none" {
        return if *rows == "none" && *cols == "none" {
            "none".into()
        } else {
            format!("{rows} / {cols}")
        };
    }
    if *rows == "none"
        || rows.contains("repeat(")
        || cols.contains("repeat(")
        || rows.starts_with("subgrid")
        || cols.starts_with("subgrid")
    {
        return String::new();
    }
    let (Some(tracks), Some(names)) = (parts(rows), parts(areas)) else {
        return String::new();
    };
    let mut result = Vec::new();
    let mut names = names.into_iter();
    for track in tracks {
        if !track.starts_with('[') {
            let Some(area) = names.next() else {
                return String::new();
            };
            result.push(area);
        }
        if track != "auto" {
            result.push(track);
        }
    }
    if names.next().is_some() {
        return String::new();
    }
    if *cols != "none" {
        result.extend(["/", *cols]);
    }
    result.join(" ")
}

#[test]
fn canonical_grid_shorthands() {
    for (value, expected) in [
        ("none / none", "none"),
        ("dense auto-flow 1fr / 10px", "auto-flow dense 1fr / 10px"),
        ("auto-flow auto / 100px", "none / 100px"),
        (
            "[a] 'a a' auto [b] [c] 'd e' 1fr / auto 0",
            r#"[a] "a a" [b c] "d e" 1fr / auto 0px"#,
        ),
    ] {
        let values = expand_grid("grid", value).unwrap();
        assert_eq!(
            serialize_grid(&values.iter().map(String::as_str).collect::<Vec<_>>()),
            expected
        );
    }
    for invalid in [
        "auto-flow / auto-flow",
        "auto-flow",
        "'a' / none",
        "'a' [a] [b]",
        "10px",
    ] {
        assert!(expand_grid("grid", invalid).is_none(), "{invalid}");
    }
}

pub const LANE_KEYS: [&str; 4] = [
    "grid-template-rows",
    "grid-template-columns",
    "grid-template-areas",
    "grid-lanes-direction",
];

pub fn expand_lanes(input: &str) -> Option<Vec<String>> {
    let mut area = None;
    let mut tracks = Vec::new();
    let mut direction = Vec::new();
    for part in parts(input)? {
        if part.starts_with(['"', '\'']) {
            if area.replace(serialize_grid_areas(part)?).is_some() {
                return None;
            }
        } else if matches!(
            part,
            "normal" | "column" | "row" | "fill-reverse" | "track-reverse"
        ) {
            direction.push(part);
        } else {
            tracks.push(part);
        }
    }
    if direction.is_empty() {
        direction.push("column");
    }
    let direction = direction.join(" ");
    crate::parse_grid_lanes_direction(&direction)?;
    let row = direction.starts_with("row");
    let mut areas = area.unwrap_or_else(|| "none".into());
    if row && areas != "none" {
        areas = areas
            .trim_matches('"')
            .split_whitespace()
            .map(|word| format!("\"{word}\""))
            .collect::<Vec<_>>()
            .join(" ");
    }
    let mut values = vec!["none".to_string(), "none".to_string(), areas, direction];
    if !tracks.is_empty() {
        values[usize::from(!row)] = serialize_grid_template_tracks(&tracks.join(" "), None)?;
    }
    Some(values)
}

pub fn serialize_lanes(values: &[&str]) -> String {
    let &[rows, columns, areas, direction] = values else {
        return String::new();
    };
    let row = direction.starts_with("row");
    let tracks = if row { rows } else { columns };
    let mut parts = Vec::new();
    if areas != "none" {
        if row {
            parts.push(format!(
                "\"{}\"",
                areas
                    .split_whitespace()
                    .map(|a| a.trim_matches('"'))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
        } else {
            parts.push(areas.to_owned());
        }
    }
    if tracks != "none" {
        parts.push(tracks.to_owned());
    }
    parts.push(direction.to_owned());
    parts.join(" ")
}

#[test]
fn lane_shorthand_maps_area_names_to_the_track_axis() {
    let v = expand_lanes(r#"row track-reverse "a b" 1fr 2fr"#).unwrap();
    assert_eq!(v, ["1fr 2fr", "none", r#""a" "b""#, "row track-reverse"]);
    assert_eq!(
        serialize_lanes(&v.iter().map(String::as_str).collect::<Vec<_>>()),
        r#""a b" 1fr 2fr row track-reverse"#
    );
    assert!(expand_lanes(r#""a" "b" row"#).is_none());
}
