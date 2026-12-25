//! Shared CSS token boundaries for declarations, selectors and rule lists.
pub(super) fn split(s: &str, sep: impl Fn(char) -> bool) -> Vec<&str> {
    let mut result = Vec::new();
    let mut start = 0;
    scan(s, |i, c| {
        if sep(c) {
            result.push(s[start..i].trim());
            start = i + c.len_utf8();
        }
        true
    });
    result.push(s[start..].trim());
    result
}
pub(super) fn find(s: &str, needle: char) -> Option<usize> {
    let mut found = None;
    scan(s, |i, c| {
        if c == needle {
            found = Some(i);
            false
        } else {
            true
        }
    });
    found
}
fn scan(s: &str, mut visit: impl FnMut(usize, char) -> bool) {
    let mut depth = 0usize;
    let mut quote = None;
    let mut escape = false;
    for (i, c) in s.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if c == '\\' {
            escape = true;
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None
            }
            continue;
        }
        if matches!(c, '"' | '\'') {
            quote = Some(c);
            continue;
        }
        if depth == 0 && !visit(i, c) {
            break;
        }
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
}
pub(super) fn words(s: &str) -> Vec<&str> {
    split(s, char::is_whitespace)
        .into_iter()
        .filter(|v| !v.is_empty())
        .collect()
}
pub(super) fn dash(s: &str) -> Vec<&str> {
    split(s, |c| c == ',' || c.is_whitespace())
        .into_iter()
        .filter(|v| !v.is_empty())
        .collect()
}
pub(super) fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let mut cp = 0;
        let mut count = 0;
        while count < 6 {
            let Some(n) = it.peek().and_then(|c| c.to_digit(16)) else {
                break;
            };
            cp = cp * 16 + n;
            count += 1;
            it.next();
        }
        if count == 0 {
            out.push(it.next().unwrap_or('\\'));
        } else {
            it.next_if(|c| c.is_whitespace());
            out.push(
                char::from_u32(cp)
                    .filter(|&c| c != '\0')
                    .unwrap_or('\u{fffd}'),
            );
        }
    }
    out
}
pub(super) fn escape(s: &str) -> String {
    let mut out = String::new();
    for (i, c) in s.char_indices() {
        if c == '\0' {
            out.push('\u{fffd}')
        } else if c.is_ascii_control()
            || c.is_ascii_digit() && (i == 0 || i == 1 && s.starts_with('-'))
        {
            out.push_str(&format!("\\{:x} ", c as u32))
        } else {
            if s == "-" || c.is_ascii() && !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_') {
                out.push('\\')
            }
            out.push(c);
        }
    }
    out
}
pub(super) fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}
pub(super) fn quoted(s: &str) -> Option<&str> {
    let q = s.chars().next()?;
    if !matches!(q, '"' | '\'') {
        return None;
    }
    let mut it = s.char_indices().skip(1);
    while let Some((i, c)) = it.next() {
        if c == '\\' {
            it.next();
        } else if c == q {
            return Some(&s[1..i]);
        }
    }
    None
}
pub(super) fn wide(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "inherit" | "initial" | "unset" | "revert" | "revert-layer"
    )
}
pub(super) fn property(s: &str) -> String {
    if s.starts_with("--") {
        return s.to_owned();
    }
    let mut name = crate::computed::kebab(s);
    if ["webkit-", "moz-", "ms-", "o-"]
        .iter()
        .any(|p| name.starts_with(p))
    {
        name.insert(0, '-')
    }
    if let Some(short) = name.strip_prefix("-webkit-") {
        if matches!(
            short,
            "align-content"
                | "align-items"
                | "align-self"
                | "flex"
                | "flex-basis"
                | "flex-direction"
                | "flex-flow"
                | "flex-grow"
                | "flex-shrink"
                | "flex-wrap"
                | "justify-content"
                | "order"
        ) {
            return short.to_owned();
        }
    }
    name
}
pub(super) fn numeric(s: &str) -> Option<(f64, &str)> {
    let bytes = s.as_bytes();
    let mut i = usize::from(s.starts_with(['+', '-']));
    let start = i;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 1;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    if i == start {
        return None;
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(bytes.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        if bytes.get(j).is_some_and(u8::is_ascii_digit) {
            while bytes.get(j).is_some_and(u8::is_ascii_digit) {
                j += 1;
            }
            i = j;
        }
    }
    Some((s[..i].parse().ok()?, &s[i..]))
}
pub(super) fn number(s: &str) -> Option<f64> {
    numeric(s).and_then(|(n, r)| r.is_empty().then_some(n))
}
pub(super) fn function(s: &str, name: &str) -> bool {
    s.split_once('(')
        .is_some_and(|(n, _)| n.trim_end().eq_ignore_ascii_case(name))
}
pub(super) fn substitutions(s: &str) -> bool {
    s.split('(').take(s.matches('(').count()).any(|part| {
        matches!(
            part.trim_end()
                .rsplit(|c: char| !c.is_ascii_alphabetic() && c != '-')
                .next(),
            Some("var" | "env")
        )
    })
}
