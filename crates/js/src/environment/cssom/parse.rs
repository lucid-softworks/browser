//! CSSOM retains grouping and source order, unlike flattened cascade rules.
use super::syntax::{find, quoted, unescape};
pub(super) struct Rule<'a> {
    pub kind: String,
    pub property: Option<css::PropertyRule>,
    pub prelude: &'a str,
    pub body: &'a str,
    pub scope: Option<Scope>,
}
pub(super) struct Scope {
    pub start: Option<String>,
    pub end: Option<String>,
}
fn scope(s: &str) -> Option<Scope> {
    let s = css::strip_comments(s);
    let mut rest = s.trim();
    let start = if let Some(raw) = rest.strip_prefix('(') {
        let i = find(raw, ')')?;
        rest = raw[i + 1..].trim_start();
        Some(super::selector::Namespaces::scope(&raw[..i], false)?)
    } else {
        None
    };
    let end = if rest.is_empty() {
        None
    } else {
        let (keyword, group) = rest.split_once(char::is_whitespace)?;
        if !keyword.eq_ignore_ascii_case("to") {
            return None;
        }
        let raw = group.trim().strip_prefix('(')?;
        let i = find(raw, ')')?;
        if !raw[i + 1..].trim().is_empty() {
            return None;
        }
        Some(super::selector::Namespaces::scope(&raw[..i], true)?)
    };
    Some(Scope { start, end })
}

fn boundary(s: &str, body: bool) -> usize {
    let mut quote = None;
    let mut depth = 0usize;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if c == '\\' {
            it.next();
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '/' if it.next_if(|(_, c)| *c == '*').is_some() => {
                while let Some((_, ch)) = it.next() {
                    if ch == '*' && it.next_if(|(_, c)| *c == '/').is_some() {
                        break;
                    }
                }
            }
            '{' | ';' if !body && depth == 0 => return i,
            '}' if body && depth == 0 => return i,
            '{' | '(' | '[' => depth += 1,
            '}' | ')' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    s.len()
}
pub(super) fn rules(mut s: &str) -> Vec<Rule<'_>> {
    let mut result = vec![];
    loop {
        s = s.trim_start();
        if s.is_empty() {
            break;
        }
        if let Some(rest) = s.strip_prefix("/*") {
            s = rest.split_once("*/").map_or("", |(_, s)| s);
            continue;
        }
        let i = boundary(s, false);
        let mut prelude = s[..i].trim();
        let block = s.as_bytes().get(i) == Some(&b'{');
        s = s.get(i + 1..).unwrap_or_default();
        let body = if block {
            let j = boundary(s, true);
            let body = &s[..j];
            s = s.get(j + 1..).unwrap_or_default();
            body
        } else {
            ""
        };
        if prelude.is_empty() {
            continue;
        }
        let mut parsed_scope = None;
        let kind = if prelude.starts_with('@') {
            let end = prelude[1..]
                .find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-'))
                .map_or(prelude.len(), |i| i + 1);
            let name = prelude[..end].to_ascii_lowercase();
            if name == "@font-feature-values"
                && (!block || super::features::families(prelude[end..].trim()).is_none())
            {
                continue;
            }
            if name == "@charset" {
                continue;
            }
            prelude = prelude[end..].trim();
            if name == "@scope" {
                let Some(parsed) = block.then(|| scope(prelude)).flatten() else {
                    continue;
                };
                parsed_scope = Some(parsed);
            }
            if name == "@position-try" && (!block || !super::selector::dashed_ident(prelude)) {
                continue;
            }
            name
        } else {
            if prelude.contains('[') && !super::selector::valid_attributes(prelude) {
                continue;
            }
            let lower = prelude.to_ascii_lowercase();
            if lower.contains(":nth-") && !super::selector::valid_nth(prelude) {
                continue;
            }
            if lower.contains("::view-transition")
                && super::selector::Namespaces::default()
                    .normalize(prelude)
                    .is_none()
            {
                continue;
            }
            if lower.contains("::slotted")
                && super::selector::Namespaces::default()
                    .normalize(prelude)
                    .is_none()
            {
                continue;
            }
            if ["::part", "::highlight"].iter().any(|n| {
                lower.match_indices(n).any(|(i, _)| {
                    let rest = &lower[i + n.len()..];
                    !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                        && !rest.trim_start().starts_with('(')
                })
            }) {
                continue;
            }
            "style".into()
        };
        let property = if kind == "@property" {
            if !block || !super::selector::dashed_ident(prelude) {
                continue;
            }
            let raw = css::parse_property_body(prelude, &css::strip_comments(body));
            let Some(rule) = style::property_descriptors(&raw) else {
                continue;
            };
            Some(rule)
        } else {
            None
        };
        result.push(Rule {
            property,
            kind,
            prelude,
            body,
            scope: parsed_scope,
        });
    }
    result
}
pub(super) fn page(s: &str) -> Option<String> {
    let mut parts = s.trim().split(':');
    let name = parts.next()?;
    if name.starts_with(|c: char| c.is_ascii_digit())
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return None;
    }
    let mut out = name.to_string();
    for p in parts {
        let p = p.to_ascii_lowercase();
        if !matches!(p.as_str(), "left" | "right" | "first" | "blank") {
            return None;
        }
        out.push(':');
        out.push_str(&p);
    }
    Some(out)
}
pub(super) fn container(s: &str) -> (&str, &str) {
    if let Some((name, query)) = s.split_once(char::is_whitespace) {
        if !matches!(
            name.to_ascii_lowercase().as_str(),
            "not" | "and" | "or" | "style" | "scroll-state"
        ) && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        {
            return (name, query.trim());
        }
    }
    ("", s)
}
pub(super) struct Import<'a> {
    pub href: String,
    pub layer: Option<&'a str>,
    pub supports: Option<&'a str>,
    pub media: &'a str,
}
fn take_fn<'a>(s: &mut &'a str, name: &str) -> Option<&'a str> {
    let (f, rest) = s.split_once('(')?;
    if !f.eq_ignore_ascii_case(name) {
        return None;
    }
    let i = find(rest, ')')?;
    *s = rest[i + 1..].trim_start();
    Some(rest[..i].trim())
}
pub(super) fn import(mut s: &str) -> Import<'_> {
    let href = if let Some(url) = take_fn(&mut s, "url") {
        unescape(quoted(url).unwrap_or(url))
    } else if let Some(url) = quoted(s) {
        s = s[url.len() + 2..].trim_start();
        unescape(url)
    } else {
        String::new()
    };
    let layer = take_fn(&mut s, "layer").or_else(|| {
        if s.split_whitespace().next()?.eq_ignore_ascii_case("layer") {
            s = s[5..].trim_start();
            Some("")
        } else {
            None
        }
    });
    let supports = take_fn(&mut s, "supports");
    Import {
        href,
        layer,
        supports,
        media: s,
    }
}
pub(super) fn key(s: &str) -> String {
    s.split(',')
        .map(|s| match s.trim().to_ascii_lowercase().as_str() {
            "from" => "0%".into(),
            "to" => "100%".into(),
            k => k.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}
pub(super) fn animation_name(s: &str) -> String {
    let n = quoted(s).unwrap_or(s);
    let bare = n.strip_prefix('-').unwrap_or(n);
    if super::syntax::wide(n)
        || matches!(n.to_ascii_lowercase().as_str(), "none" | "default")
        || !bare.starts_with(|c: char| c.is_alphabetic() || c == '_')
        || !bare
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
    {
        super::syntax::quote(n)
    } else {
        n.to_string()
    }
}
#[test]
fn boundaries() {
    let v = rules("/* x */ @import 'a;b'; @media (color) { a { content: '}'; } } b { color:red }");
    assert_eq!(v.len(), 3);
    assert_eq!(v[1].body.trim(), "a { content: '}'; }");
    assert_eq!(import(v[0].prelude).href, "a;b");
}
