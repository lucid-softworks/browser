//! Parsing and serialization of the CSS Anchor Positioning position-area property.

#[derive(Clone, Copy, PartialEq)]
enum Axis {
    Horizontal,
    Vertical,
    Block(bool),
    Inline(bool),
    Logical(bool),
    Either,
}

fn axis(keyword: &str) -> Option<Axis> {
    use Axis::*;
    if matches!(keyword, "center" | "span-all") {
        return Some(Either);
    }
    let word = keyword.strip_prefix("span-").unwrap_or(keyword);
    let own = word.starts_with("self-");
    Some(match word.strip_prefix("self-").unwrap_or(word) {
        "left" | "right" if !own => Horizontal,
        "top" | "bottom" if !own => Vertical,
        "x-start" | "x-end" => Horizontal,
        "y-start" | "y-end" => Vertical,
        "block-start" | "block-end" => Block(own),
        "inline-start" | "inline-end" => Inline(own),
        "start" | "end" => Logical(own),
        _ => return None,
    })
}

fn expand_logical(keyword: &str, axis: &str) -> String {
    let (prefix, side) = keyword
        .rsplit_once('-')
        .map_or(("", keyword), |(prefix, side)| {
            (&keyword[..=prefix.len()], side)
        });
    format!("{prefix}{axis}-{side}")
}

/// Serialize a valid value in specified or computed form. Physical pairs
/// use horizontal-first order and explicit logical pairs use block-first.
pub fn position_area(value: &str, computed: bool) -> Option<String> {
    use Axis::*;
    let lower = value.to_ascii_lowercase();
    let mut words = lower.split_ascii_whitespace();
    let mut a = words.next()?;
    let Some(mut b) = words.next() else {
        return (a == "none" || axis(a).is_some()).then(|| a.to_string());
    };
    if words.next().is_some() {
        return None;
    }
    let (x, y) = (axis(a)?, axis(b)?);
    match (x, y) {
        (Horizontal, Vertical | Either)
        | (Either, Vertical)
        | (Block(_), Either)
        | (Either, Inline(_)) => {}
        (Vertical, Horizontal | Either)
        | (Either, Horizontal)
        | (Inline(_), Either)
        | (Either, Block(_)) => std::mem::swap(&mut a, &mut b),
        (Block(s), Inline(t)) if s == t => {}
        (Inline(s), Block(t)) if s == t => std::mem::swap(&mut a, &mut b),
        (Logical(s), Logical(t)) if s == t => {}
        (Logical(_), Either) | (Either, Logical(_)) | (Either, Either) => {}
        _ => return None,
    }
    // An explicit axis spans the entire other axis by default. For
    // ambiguous logical keywords, span-all identifies the axis instead.
    if (a == "span-all" || b == "span-all") && (x != Either || y != Either) {
        let (word, axis_name) = if b == "span-all" {
            (a, "block")
        } else {
            (b, "inline")
        };
        if !matches!(axis(word), Some(Logical(_))) {
            return Some(word.to_string());
        }
        if computed {
            return Some(expand_logical(word, axis_name));
        }
    }
    let shorten = |word: &str| {
        if computed {
            word.replace("block-", "").replace("inline-", "")
        } else {
            word.to_string()
        }
    };
    let (a, b) = (shorten(a), shorten(b));
    Some(if a == b { a } else { format!("{a} {b}") })
}
