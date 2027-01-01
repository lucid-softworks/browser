//! CSS Overflow 4 line clamping. Both shorthands reset the same three longhands.
use crate::ComputedStyle;

pub const LONGHANDS: &[&str] = &["max-lines", "block-ellipsis", "continue"];

fn count(value: &str) -> Option<u32> {
    value.parse::<u32>().ok().filter(|&n| n > 0)
}

fn marker(value: &str) -> Option<String> {
    if value.eq_ignore_ascii_case("ellipsis") || value.eq_ignore_ascii_case("no-ellipsis") {
        return Some(value.to_ascii_lowercase());
    }
    crate::overflow::quoted_marker(value)
}

fn components(value: &str, shorthand: bool) -> Option<(String, Option<String>)> {
    let mut lines = None;
    let mut auto = false;
    let mut ellipsis = None;
    for part in css::split_top_level(value, ' ')
        .iter()
        .filter(|s| !s.is_empty())
    {
        if part.eq_ignore_ascii_case("auto") && !auto {
            auto = true;
        } else if let Some(n) = count(part).filter(|_| lines.is_none()) {
            lines = Some(n);
        } else if shorthand && ellipsis.is_none() {
            ellipsis = Some(marker(part)?);
        } else {
            return None;
        }
    }
    let max = match (lines, auto) {
        (Some(n), true) => format!("{n} auto"),
        (Some(n), false) => n.to_string(),
        (None, _) if auto || ellipsis.is_some() => "auto".into(),
        _ => return None,
    };
    Some((max, ellipsis))
}

pub fn longhand(name: &str, value: &str) -> Option<String> {
    match name {
        "max-lines" => Some(components(value.trim(), false)?.0),
        "block-ellipsis" => marker(value.trim()),
        "continue" => match value.trim().to_ascii_lowercase().as_str() {
            v @ ("normal" | "collapse" | "discard" | "-webkit-legacy") => Some(v.into()),
            _ => None,
        },
        _ => None,
    }
}

pub fn expand(name: &str, value: &str) -> Option<[String; 3]> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Some(["auto".into(), "no-ellipsis".into(), "normal".into()]);
    }
    if name == "-webkit-line-clamp" {
        return Some([
            count(value)?.to_string(),
            "ellipsis".into(),
            "-webkit-legacy".into(),
        ]);
    }
    let (value, mode) = match value.rsplit_once(char::is_whitespace) {
        Some((prefix, suffix)) if suffix.eq_ignore_ascii_case("-webkit-legacy") => {
            (prefix.trim_end(), "-webkit-legacy")
        }
        _ => (value, "collapse"),
    };
    let (max, ellipsis) = components(value, true)?;
    Some([
        max,
        ellipsis.unwrap_or_else(|| "ellipsis".into()),
        mode.into(),
    ])
}

pub fn serialize(name: &str, values: &[&str]) -> String {
    match values {
        ["auto", "no-ellipsis", "normal"] => "none".into(),
        [max, "ellipsis", "-webkit-legacy"]
            if name == "-webkit-line-clamp" && count(max).is_some() =>
        {
            (*max).into()
        }
        [max, marker, mode @ ("collapse" | "-webkit-legacy")] if name == "line-clamp" => {
            let mut parts = Vec::new();
            if *max != "auto" || *marker != "no-ellipsis" {
                parts.push(*max);
            }
            if *marker != "ellipsis" {
                parts.push(*marker);
            }
            if *mode == "-webkit-legacy" {
                parts.push(*mode);
            }
            parts.join(" ")
        }
        _ => String::new(),
    }
}

pub(crate) fn apply(style: &mut ComputedStyle, parent: &ComputedStyle, name: &str, value: &str) {
    let wide = |key: &str| match value {
        "inherit" => Some(parent.get_property(key)),
        "unset" if key == "block-ellipsis" => Some(parent.get_property(key)),
        "initial" | "unset" => Some(
            match key {
                "max-lines" => "auto",
                "block-ellipsis" => "no-ellipsis",
                _ => "normal",
            }
            .into(),
        ),
        _ => None,
    };
    if LONGHANDS.contains(&name) {
        if let Some(v) = wide(name).or_else(|| longhand(name, value)) {
            style.extra_properties.insert(name.into(), v);
        }
    } else if let Some(values) = expand(name, value) {
        for (&key, v) in LONGHANDS.iter().zip(values) {
            style.extra_properties.insert(key.into(), v);
        }
    } else {
        for &key in LONGHANDS {
            if let Some(v) = wide(key) {
                style.extra_properties.insert(key.into(), v);
            }
        }
    }
}

impl ComputedStyle {
    pub fn auto_line_clamp(&self) -> bool {
        self.extra_properties
            .get("continue")
            .is_some_and(|mode| matches!(mode.as_str(), "collapse" | "discard"))
            && self
                .extra_properties
                .get("max-lines")
                .is_none_or(|max| max.ends_with("auto"))
    }

    pub fn clamp_marker(&self) -> String {
        match self
            .extra_properties
            .get("block-ellipsis")
            .map(String::as_str)
        {
            None if self.extra_properties.contains_key("continue") => String::new(),
            Some("no-ellipsis") => String::new(),
            Some(value) if value.starts_with('"') => {
                crate::parse_props::parse_content(value).unwrap_or_default()
            }
            _ => "…".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_clamp_components() {
        for (input, expected) in [
            ("ellipsis auto 3", "3 auto"),
            ("'Read More' 2", "2 \"Read More\""),
            ("no-ellipsis -webkit-legacy", "no-ellipsis -webkit-legacy"),
        ] {
            let v = expand("line-clamp", input).unwrap();
            assert_eq!(
                serialize("line-clamp", &v.each_ref().map(String::as_str)),
                expected
            );
        }
        for invalid in [
            "0",
            "2 3",
            "none 1",
            "auto auto",
            "'a' 'b'",
            "-webkit-legacy",
        ] {
            assert!(expand("line-clamp", invalid).is_none());
        }
        assert!(expand("-webkit-line-clamp", "2 auto").is_none());
    }
}
