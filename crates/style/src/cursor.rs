//! Cursor images form an ordered fallback chain ending in one keyword.
use crate::{
    math,
    registration::{string, url, values},
    resolve_css_url, unescape_content_string,
};

fn image_url(token: &str, base: Option<&str>) -> Option<String> {
    let raw = if string(token) {
        token
    } else {
        if !url(token) {
            return None;
        }
        token[4..token.len() - 1].trim()
    };
    let raw = if string(raw) {
        &raw[1..raw.len() - 1]
    } else {
        raw
    };
    let resolved = resolve_css_url(&unescape_content_string(raw), base);
    Some(format!(
        "url(\"{}\")",
        resolved.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}
fn image(
    value: &str,
    base: Option<&str>,
    dark: Option<bool>,
    allow_scheme: bool,
) -> Option<String> {
    let (name, body) = value.strip_suffix(')')?.split_once('(')?;
    match name.to_ascii_lowercase().as_str() {
        "url" => image_url(&format!("url({body})"), base),
        "image-set" | "-webkit-image-set" => {
            let mut options = vec![];
            for option in values(body, '#')? {
                let fields = values(option, '+')?;
                let mut text = image_url(fields.first()?, base)?;
                let mut resolution = None;
                let mut mime = None;
                for token in &fields[1..] {
                    if token
                        .strip_prefix("type(")
                        .and_then(|s| s.strip_suffix(')'))
                        .is_some_and(string)
                    {
                        if mime.replace(*token).is_some() {
                            return None;
                        }
                    } else if resolution.replace(math::image_resolution(token)?).is_some() {
                        return None;
                    }
                }
                for suffix in [resolution.as_deref(), mime].into_iter().flatten() {
                    text.push(' ');
                    text.push_str(suffix);
                }
                options.push(text);
            }
            Some(format!("image-set({})", options.join(", ")))
        }
        "light-dark" if allow_scheme => {
            let parts = values(body, '#')?;
            let &[a, b] = parts.as_slice() else {
                return None;
            };
            let light = image(a, base, dark, false)?;
            let night = image(b, base, dark, false)?;
            Some(match dark {
                Some(false) => light,
                Some(true) => night,
                None => format!("light-dark({light}, {night})"),
            })
        }
        _ => None,
    }
}

pub fn serialize_cursor(input: &str) -> Option<String> {
    compute(input, None, None)
}
pub(crate) fn compute(input: &str, base: Option<&str>, dark: Option<bool>) -> Option<String> {
    let parts = values(input.trim(), '#')?;
    let (keyword, images) = parts.split_last()?;
    let keyword = keyword.to_ascii_lowercase();
    if !matches!(
        keyword.as_str(),
        "auto"
            | "default"
            | "none"
            | "context-menu"
            | "help"
            | "pointer"
            | "progress"
            | "wait"
            | "cell"
            | "crosshair"
            | "text"
            | "vertical-text"
            | "alias"
            | "copy"
            | "move"
            | "no-drop"
            | "not-allowed"
            | "grab"
            | "grabbing"
            | "e-resize"
            | "n-resize"
            | "ne-resize"
            | "nw-resize"
            | "s-resize"
            | "se-resize"
            | "sw-resize"
            | "w-resize"
            | "ew-resize"
            | "ns-resize"
            | "nesw-resize"
            | "nwse-resize"
            | "col-resize"
            | "row-resize"
            | "all-scroll"
            | "zoom-in"
            | "zoom-out"
    ) {
        return None;
    }
    let mut out = vec![];
    for item in images {
        let words = values(item, '+')?;
        if !matches!(words.len(), 1 | 3) {
            return None;
        }
        let mut text = image(words[0], base, dark, true)?;
        for coord in &words[1..] {
            let n = math::number(coord)?;
            if !n.is_finite() {
                return None;
            }
            text.push(' ');
            text.push_str(&math::fmt(n))
        }
        out.push(text);
    }
    out.push(keyword);
    Some(out.join(", "))
}
