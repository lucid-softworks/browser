//! Parse and serialize a MIME type following MIME Sniffing. Parameter
//! values preserve case, and the first valid duplicate wins.
use std::collections::HashSet;

pub(super) fn token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}
const WHITESPACE: &[char] = &[' ', '\r', '\n', '\t'];

pub(super) fn serialize(input: &str) -> Option<String> {
    let (kind, tail) = input.trim_matches(WHITESPACE).split_once('/')?;
    let (subtype, mut params) = tail.split_once(';').unwrap_or((tail, ""));
    let subtype = subtype.trim_end_matches(WHITESPACE);
    if !token(kind) || !token(subtype) {
        return None;
    }
    let mut out = format!("{kind}/{subtype}").to_ascii_lowercase();
    let mut seen = HashSet::new();
    while !params.is_empty() {
        params = params.trim_start_matches(WHITESPACE);
        let Some(stop) = params.find([';', '=']) else {
            break;
        };
        let name = params[..stop].to_ascii_lowercase();
        let has_value = params.as_bytes()[stop] == b'=';
        params = &params[stop + 1..];
        if !has_value {
            continue;
        }
        let value = if let Some(rest) = params.strip_prefix('"') {
            let mut input = rest.chars();
            let mut value = String::new();
            while let Some(c) = input.next() {
                match c {
                    '"' => break,
                    '\\' => value.push(input.next().unwrap_or('\\')),
                    _ => value.push(c),
                }
            }
            params = input.as_str().split_once(';').map_or("", |(_, s)| s);
            value
        } else {
            let (raw, rest) = params.split_once(';').unwrap_or((params, ""));
            params = rest;
            let raw = raw.trim_end_matches(WHITESPACE);
            if raw.is_empty() {
                continue;
            }
            raw.to_owned()
        };
        if !token(&name)
            || !value
                .chars()
                .all(|c| matches!(c,'\t'|' '..='~'|'\u{80}'..='\u{ff}'))
            || !seen.insert(name.clone())
        {
            continue;
        }
        out.push(';');
        out.push_str(&name);
        out.push('=');
        if token(&value) {
            out.push_str(&value);
        } else {
            out.push('"');
            for c in value.chars() {
                if matches!(c, '"' | '\\') {
                    out.push('\\');
                }
                out.push(c);
            }
            out.push('"');
        }
    }
    Some(out)
}

#[test]
fn mime_serialization_preserves_quoted_data() {
    assert_eq!(
        serialize(r#" Text/PLAIN; a="one;two"; A=three; B=""; invalid name=no"#).as_deref(),
        Some(r#"text/plain;a="one;two";b="""#)
    );
    assert_eq!(serialize("text /plain"), None);
    assert_eq!(
        serialize("text/html; Charset=GBK").as_deref(),
        Some("text/html;charset=GBK")
    );
}
