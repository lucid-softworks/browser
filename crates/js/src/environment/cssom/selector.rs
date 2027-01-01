//! CSSOM selector serialization. Namespace bindings are local to a stylesheet.
use super::{syntax::*, tables::*};
use std::collections::HashMap;
#[derive(Default, PartialEq)]
enum Context {
    #[default]
    Ordinary,
    ScopeStart,
    ScopeEnd,
}
#[derive(Default)]
pub(super) struct Namespaces {
    context: Context,
    pub default: Option<String>,
    pub prefixes: HashMap<String, String>,
    strict: bool,
}
pub(super) fn namespace(s: &str) -> (&str, &str) {
    let s = s.trim();
    let (prefix, uri) = if words(s).len() > 1 {
        s.split_once(char::is_whitespace).unwrap_or(("", s))
    } else {
        ("", s)
    };
    let uri = uri.trim();
    let uri = uri
        .strip_prefix("url(")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(uri)
        .trim();
    (prefix, quoted(uri).unwrap_or(uri))
}
pub(super) fn dashed_ident(s: &str) -> bool {
    s.starts_with("--") && s.len() > 2 && ident(s) == Some(s)
}
pub(super) fn ident(s: &str) -> Option<&str> {
    let mut end = 0;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if c == '\\' {
            let (j, ch) = it.next()?;
            end = j + ch.len_utf8();
            if ch.is_ascii_hexdigit() {
                for _ in 1..6 {
                    let Some((j, _)) = it.next_if(|(_, c)| c.is_ascii_hexdigit()) else {
                        break;
                    };
                    end = j + 1;
                }
                if let Some((j, c)) = it.next_if(|(_, c)| c.is_whitespace()) {
                    end = j + c.len_utf8()
                }
            }
        } else if !c.is_ascii()
            || matches!(c, '_' | '-')
            || c.is_ascii_alphabetic()
            || i > 0 && c.is_ascii_digit()
        {
            end = i + c.len_utf8()
        } else {
            break;
        }
    }
    let id = &s[..end];
    (!matches!(id, "" | "-")).then_some(id)
}
/// Drop malformed structural pseudo-classes even when a sheet was parsed
/// from text, without requiring support for every surrounding selector.
pub(super) fn valid_nth(selector: &str) -> bool {
    let clean = css::strip_comments(selector);
    let mut rest = clean.as_ref();
    while let Some(i) = find(rest, ':') {
        rest = &rest[i + 1..];
        let Some(name) = ident(rest) else { continue };
        let name = name.to_ascii_lowercase();
        if !matches!(
            name.as_str(),
            "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type"
        ) {
            continue;
        }
        let Some(raw) = rest[name.len()..].strip_prefix('(') else {
            return false;
        };
        let Some(end) = find(raw, ')') else {
            return false;
        };
        let arg = &raw[..end];
        let formula = if matches!(name.as_str(), "nth-child" | "nth-last-child") {
            // Preserve a following selector list, which is not part of An+B.
            arg.split_ascii_whitespace()
                .find(|word| word.eq_ignore_ascii_case("of"))
                .and_then(|word| arg.split_once(word))
                .map_or(arg, |(formula, _)| formula)
        } else {
            arg
        };
        if style::parse_nth(formula).is_none() {
            return false;
        }
        rest = &raw[end + 1..];
    }
    true
}
fn attribute(s: &str) -> Option<String> {
    let mut name = s.trim();
    let mut tail = String::new();
    if let Some(i) = find(name, '=') {
        let (value, flag) = style::attribute_selector_value(&name[i + 1..])?;
        name = name[..i].trim_end();
        if name.ends_with(['~', '|', '^', '$', '*']) {
            tail.push(name.chars().last()?);
            name = &name[..name.len() - 1];
        }
        tail.push('=');
        tail.push_str(&quote(&value));
        if let Some(flag) = flag {
            tail.push(' ');
            tail.push(flag);
        }
    }
    let (pre, local) = name.split_once('|').unwrap_or(("", name));
    if local.is_empty() || local.contains('|') || local.contains(char::is_whitespace) {
        return None;
    }
    let mut out = String::new();
    if !pre.is_empty() {
        if pre != "*" && ident(pre) != Some(pre) {
            return None;
        }
        out.push_str(pre);
        out.push('|');
    }
    out.push_str(&escape(&unescape(local)));
    out.push_str(&tail);
    Some(out)
}
/// Check attribute blocks without imposing the serializer's supported
/// pseudo-classes or namespace bindings on stylesheet rule parsing.
pub(super) fn valid_attributes(selector: &str) -> bool {
    let selector = css::strip_comments(selector);
    let mut rest = selector.as_ref();
    while let Some(start) = find(rest, '[') {
        let raw = &rest[start + 1..];
        let Some(end) = find(raw, ']') else {
            return false;
        };
        if attribute(&raw[..end]).is_none() {
            return false;
        }
        rest = &raw[end + 1..];
        if ident(rest).is_some() {
            return false;
        }
    }
    true
}
fn part(s: &str) -> Option<&str> {
    if s.starts_with('*') {
        Some("*")
    } else {
        ident(s)
    }
}
impl Namespaces {
    pub(super) fn scope(s: &str, limit: bool) -> Option<String> {
        Self {
            context: if limit {
                Context::ScopeEnd
            } else {
                Context::ScopeStart
            },
            ..Self::default()
        }
        .normalize(s)
    }
    pub fn normalize(&self, s: &str) -> Option<String> {
        self.list(css::strip_comments(s).trim(), 0)
    }
    pub(super) fn supported(s: &str) -> bool {
        Self {
            strict: true,
            ..Self::default()
        }
        .normalize(s)
        .is_some()
    }
    fn list(&self, s: &str, depth: usize) -> Option<String> {
        if depth > 48 {
            return None;
        }
        Some(
            split(s, |c| c == ',')
                .into_iter()
                .map(|sel| self.complex(sel, depth))
                .collect::<Option<Vec<_>>>()?
                .join(", "),
        )
    }
    fn complex(&self, mut s: &str, depth: usize) -> Option<String> {
        let mut out = String::new();
        while let Some(c) = s.chars().next() {
            if c.is_whitespace() {
                s = s.trim_start();
                if !s.starts_with(['>', '+', '~']) {
                    out.push(' ')
                }
                continue;
            }
            if matches!(c, '>' | '+' | '~') {
                if out.is_empty() && self.context == Context::ScopeEnd && depth == 0 {
                    out.push(c);
                    out.push(' ');
                    s = s[1..].trim_start();
                    continue;
                }
                if out.is_empty() || out.ends_with(' ') {
                    return None;
                }
                out.push(' ');
                out.push(c);
                out.push(' ');
                s = s[1..].trim_start();
                continue;
            }
            match c {
                '&' if self.context == Context::ScopeEnd => {
                    out.push('&');
                    s = &s[1..];
                }
                '.' | '#' => {
                    let name = ident(&s[1..])?;
                    out.push(c);
                    out.push_str(name);
                    s = &s[1 + name.len()..];
                }
                '[' => {
                    let raw = &s[1..];
                    let i = find(raw, ']')?;
                    out.push('[');
                    out.push_str(&attribute(&raw[..i])?);
                    out.push(']');
                    s = &raw[i + 1..];
                }
                ':' => {
                    let double = s.starts_with("::");
                    s = &s[if double { 2 } else { 1 }..];
                    let name = ident(s)?.to_ascii_lowercase();
                    s = &s[name.len()..];
                    let functional = s.starts_with('(');
                    let arg = if let Some(raw) = s.strip_prefix('(') {
                        let i = find(raw, ')')?;
                        s = &raw[i + 1..];
                        raw[..i].trim()
                    } else {
                        ""
                    };
                    if self.context != Context::Ordinary
                        && (double || PSEUDO_ELEMENTS.contains(&name.as_str()))
                    {
                        return None;
                    }
                    if double && name == "scroll-button" && functional && depth == 0 {
                        out.push_str("::");
                        out.push_str(&style::overflow::scroll_button(arg)?);
                        continue;
                    }
                    if double
                        && !functional
                        && matches!(
                            name.as_str(),
                            "scroll-marker" | "scroll-marker-group" | "column"
                        )
                    {
                        out.push_str("::");
                        out.push_str(&name);
                        continue;
                    }
                    if name.starts_with("view-transition") {
                        if !double || depth != 0 {
                            return None;
                        }
                        out.push_str("::");
                        out.push_str(&style::view_transition_pseudo(
                            &name,
                            functional.then_some(arg),
                            s,
                        )?);
                        break;
                    }
                    if name == "slotted" {
                        if !double || !functional || depth != 0 {
                            return None;
                        }
                        out.push_str("::");
                        out.push_str(&style::slotted_pseudo(arg, s, self.strict)?);
                        break;
                    }
                    if PSEUDO_ELEMENTS.contains(&name.as_str()) && arg.is_empty() {
                        out.push_str("::");
                        out.push_str(&name);
                        continue;
                    }
                    if double || !PSEUDO_CLASSES.contains(&name.as_str()) {
                        return None;
                    }
                    out.push(':');
                    out.push_str(&name);
                    let arg = match name.as_str() {
                        "not" | "is" | "where" | "has" => self.list(arg, depth + 1)?,
                        "host" if functional => {
                            // :host() takes one compound selector, not a selector list.
                            if split(arg, |c| {
                                c.is_whitespace() || matches!(c, ',' | '>' | '+' | '~')
                            })
                            .len()
                                != 1
                            {
                                return None;
                            }
                            self.list(arg, depth + 1)?
                        }
                        "heading" if functional => style::heading_levels(arg)?
                            .iter()
                            .map(i32::to_string)
                            .collect::<Vec<_>>()
                            .join(", "),
                        n if n.starts_with("nth-") => style::parse_nth(arg)?.to_string(),
                        _ => arg.to_string(),
                    };
                    if !arg.is_empty() {
                        out.push('(');
                        out.push_str(&arg);
                        out.push(')')
                    }
                }
                _ => {
                    let first = if c == '|' { "" } else { part(s)? };
                    s = &s[first.len()..];
                    let (prefix, local) = if let Some(rest) = s.strip_prefix('|') {
                        let local = part(rest)?;
                        s = &rest[local.len()..];
                        let pre = match first {
                            "" => "|".to_owned(),
                            "*" if self.default.is_none() => String::new(),
                            "*" => "*|".into(),
                            p if Some(self.prefixes.get(p)?) == self.default.as_ref() => {
                                String::new()
                            }
                            p => format!("{p}|"),
                        };
                        (pre, local)
                    } else {
                        (String::new(), first)
                    };
                    out.push_str(&prefix);
                    if local != "*" || !prefix.is_empty() || !s.starts_with(['.', '#', '[', ':']) {
                        out.push_str(local)
                    }
                }
            }
        }
        (!out.is_empty() && !out.ends_with(' ')).then_some(out)
    }
}
#[test]
fn serialize() {
    let ns = Namespaces::default();
    assert_eq!(
        ns.normalize("*.a > [lang=en I]:is(:nth-child(odd), .b)")
            .as_deref(),
        Some(".a > [lang=\"en\" i]:is(:nth-child(2n+1), .b)")
    );
    assert!(ns.normalize("unknown|div").is_none());
    assert!(ns.normalize(".a >").is_none());
}

#[test]
fn shadow_host_selectors() {
    let ns = Namespaces::default();
    for valid in [":host", ":host(.ready) img", ":host([title=\"a b\"])"] {
        assert_eq!(ns.normalize(valid).as_deref(), Some(valid));
    }
    for invalid in [":host()", ":host(a,b)", ":host(a > b)", "::host"] {
        assert_eq!(ns.normalize(invalid), None);
    }
}
