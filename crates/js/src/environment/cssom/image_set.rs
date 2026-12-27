//! CSS Images 4 image-set options share one grammar across both spellings.
use super::syntax::{quote, quoted, split, unescape, words};

fn string(token: &str) -> Option<String> {
    let inner = quoted(token)?;
    (inner.len() + 2 == token.len()).then(|| quote(&unescape(inner)))
}

fn image(token: &str) -> Option<String> {
    if let Some(url) = string(token) {
        return Some(format!("url({url})"));
    }
    let (name, body) = token.strip_suffix(')')?.split_once('(')?;
    let name = name.to_ascii_lowercase();
    let body = body.trim();
    if name == "url" {
        let url = if let Some(url) = string(body) {
            url
        } else {
            let mut chars = body.chars();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    chars.next()?;
                } else if ch.is_ascii_whitespace() || matches!(ch, '"' | '\'' | '(' | ')') {
                    return None;
                }
            }
            quote(&unescape(body))
        };
        return Some(format!("url({url})"));
    }
    if !matches!(
        name.strip_prefix("repeating-").unwrap_or(&name),
        "linear-gradient" | "radial-gradient" | "conic-gradient"
    ) || body.to_ascii_lowercase().contains("image-set(")
    {
        return None;
    }
    // A gradient with a single color stop is a valid <image>.
    if style::parse_rgba_ctx(body, (0, 0, 0), (0, 0, 0)).is_some() && !body.contains(',') {
        return Some(format!("{name}({body})"));
    }
    style::serialize_gradient(token)
}

fn option(s: &str) -> Option<String> {
    let mut tokens = words(s).into_iter();
    let image = image(tokens.next()?)?;
    let mut resolution = None;
    let mut mime = None;
    for token in tokens {
        let lower = token.to_ascii_lowercase();
        if lower.starts_with("type(") && mime.is_none() {
            mime = Some(string(token[5..].strip_suffix(')')?.trim())?);
        } else if resolution.is_none() {
            resolution = Some(style::math::image_resolution(&lower)?);
        } else {
            return None;
        }
    }
    let mut result = format!("{image} {}", resolution.as_deref().unwrap_or("1x"));
    if let Some(mime) = mime {
        result.push_str(&format!(" type({mime})"));
    }
    Some(result)
}

// Leave comma-separated layer lists and cursor fallback lists to the enclosing property grammar.
pub(super) fn handles(name: &str, value: &str) -> bool {
    matches!(
        name,
        "background-image"
            | "border-image-source"
            | "content"
            | "cursor"
            | "list-style-image"
            | "mask-image"
    ) && value.split_once('(').is_some_and(|(name, _)| {
        name.eq_ignore_ascii_case("image-set") || name.eq_ignore_ascii_case("-webkit-image-set")
    }) && split(value, |c| c == ',').len() == 1
}

pub(super) fn serialize(name: &str, value: &str) -> Option<String> {
    if name == "cursor" {
        // Cursor images require a fallback keyword.
        return None;
    }
    let (_, body) = value.strip_suffix(')')?.split_once('(')?;
    let options = split(body, |c| c == ',')
        .into_iter()
        .map(option)
        .collect::<Option<Vec<_>>>()?;
    Some(format!("image-set({})", options.join(", ")))
}
