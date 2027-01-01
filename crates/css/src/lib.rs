//! Hand-written CSS parsing.
//!
//! Parses a CSS string into a [`Stylesheet`] of [`Rule`]s. Each rule is a list of raw
//! selector strings (interpreted by the `style` crate) plus a list of `(property, value)`
//! declarations. Comments are stripped, at-rules (`@media`, `@font-face`, …) are consumed
//! gracefully (including any balanced `{ … }` block) without emitting bogus rules, and
//! malformed input never panics.

/// Only these properties are descriptors in a named `@position-try` block.
pub fn position_try_descriptor(name: &str) -> bool {
    matches!(
        name,
        "margin"
            | "margin-top"
            | "margin-right"
            | "margin-bottom"
            | "margin-left"
            | "margin-block"
            | "margin-block-start"
            | "margin-block-end"
            | "margin-inline"
            | "margin-inline-start"
            | "margin-inline-end"
            | "inset"
            | "top"
            | "right"
            | "bottom"
            | "left"
            | "inset-block"
            | "inset-block-start"
            | "inset-block-end"
            | "inset-inline"
            | "inset-inline-start"
            | "inset-inline-end"
            | "width"
            | "height"
            | "min-width"
            | "max-width"
            | "min-height"
            | "max-height"
            | "block-size"
            | "min-block-size"
            | "max-block-size"
            | "inline-size"
            | "min-inline-size"
            | "max-inline-size"
            | "place-self"
            | "align-self"
            | "justify-self"
            | "position-anchor"
            | "position-area"
    )
}

/// A parsed CSS stylesheet: an ordered list of rules, plus the structured at-rules the cascade
/// needs (registered custom properties from `@property`, and namespace prefix bindings from
/// `@namespace`).
#[derive(Debug, Clone, Default)]
pub struct Stylesheet {
    pub layers: Vec<String>,
    pub functions: Vec<CustomFunction>,
    /// Owning shadow tree, or None for a document sheet.
    pub shadow_root: Option<usize>,
    /// Media list on the owning HTML style or link element, independent of nested @media.
    pub owner_media: Option<String>,
    /// Media lists on the import path. Each list must match independently.
    pub import_media: Vec<std::sync::Arc<str>>,
    /// Immutable rule bodies shared by layout and script-side style queries.
    pub rules: std::sync::Arc<[Rule]>,
    /// Keyframe selectors are offsets, never selectors in the document cascade.
    pub keyframes: Vec<(String, Vec<Rule>)>,
    /// `@property --name { … }` registrations, in source order.
    pub property_rules: Vec<PropertyRule>,
    /// Named descriptors for position-try-fallbacks, in source order.
    pub position_try_rules: Vec<PositionTryRule>,
    /// `@namespace [prefix] url(...)` bindings, in source order. An empty `prefix` is the default
    /// namespace.
    pub namespace_rules: Vec<NamespaceRule>,
    /// `@font-face { font-family: …; src: url(…) }` rules, in source order. The engine fetches each
    /// `src` URL and registers the font under `family` so elements naming that family render with it.
    pub font_face_rules: Vec<FontFaceRule>,
}

/// An `@font-face` rule: a family name and its candidate source URLs (in declared order).
#[derive(Debug, Clone, Default)]
pub struct FontFaceRule {
    /// The `font-family` descriptor, with surrounding quotes stripped (e.g. `Ahem`).
    pub family: String,
    /// Inclusive declared weight range. An omitted descriptor means normal.
    pub weight: Option<(u16, u16)>,
    /// Slanted faces are fallback candidates for upright text.
    pub slanted: bool,
    /// Inclusive unicode-range intervals. Empty means unrestricted coverage.
    pub unicode_ranges: Vec<(u32, u32)>,
    /// The `src` URLs in declared order (each `url(...)` token; `local(...)` and `format(...)` are
    /// dropped). The engine tries them in turn and uses the first it can fetch and parse.
    pub src: Vec<String>,
    /// The absolute URL of the stylesheet this rule came from, to resolve relative `src` URLs
    /// (per CSS, against the stylesheet, not the document). `None` for sheets parsed via [`parse`].
    pub base_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PositionTryRule {
    pub name: String,
    pub declarations: Vec<(String, String)>,
}

/// A registered custom property from an `@property` rule.
#[derive(Debug, Clone, Default)]
pub struct PropertyRule {
    /// The property name including the leading `--`.
    pub name: String,
    /// The declared `syntax` string with surrounding quotes stripped (e.g. `<length>`, `*`).
    pub syntax: String,
    /// The `inherits` flag (defaults to true if absent / unparseable).
    pub inherits: bool,
    /// The `initial-value`, if declared. `None` when omitted.
    pub initial_value: Option<String>,
}

/// An `@namespace [prefix] <url>` binding.
#[derive(Debug, Clone, Default)]
pub struct NamespaceRule {
    /// The prefix (empty string = default namespace).
    pub prefix: String,
    /// The namespace URI.
    pub uri: String,
}

/// A single rule: a group of selectors and the declarations they apply.
#[derive(Debug, Clone, Default)]
pub struct Rule {
    pub layer: Option<String>,
    pub scope: Option<String>,
    pub selectors: Vec<String>,
    pub declarations: Vec<(String, String)>,
    /// The raw `@media` query this rule lives under (`None` if not inside any `@media`).
    /// Nested `@media` queries are joined with `" and "`. `@layer`/`@supports` wrappers do
    /// not contribute to this (their inner rules surface with the surrounding media context).
    pub media: Option<String>,
    /// The raw `@container` condition this rule lives under (`None` if not inside any
    /// `@container`). Keep the optional name for ancestor selection during cascade.
    pub container: Option<String>,
    /// The absolute URL of the stylesheet that contains this rule, used to resolve relative
    /// `url(...)` values (`mask-image`, `background-image`, …) against the *stylesheet's* own URL
    /// rather than the document URL (per CSS, a relative `url()` is resolved against the stylesheet
    /// it appears in). `None` for sheets parsed via [`parse`] (base unknown); set by
    /// [`parse_with_base`] for `<link>`/`@import`'d sheets and inline `<style>` (document URL).
    pub base_url: Option<String>,
}

/// Parse a CSS string into a [`Stylesheet`].
pub fn parse(css: &str) -> Stylesheet {
    parse_inner(css, None)
}

/// Parse a CSS string, stamping every rule with `base_url` (the absolute URL of the stylesheet this
/// text came from) so relative `url(...)` values can later be resolved against the stylesheet's own
/// URL. See [`Rule::base_url`].
pub fn parse_with_base(css: &str, base_url: &str) -> Stylesheet {
    parse_inner(css, Some(base_url))
}

#[derive(Debug, Clone)]
pub struct CustomFunction {
    pub name: String,
    pub parameters: Vec<String>,
    pub result: String,
}

fn parse_inner(css: &str, base_url: Option<&str>) -> Stylesheet {
    let stripped = strip_comments(css);
    let bytes: Vec<char> = stripped.chars().collect();
    let mut rules = Vec::new();
    parse_rules(&bytes, 0, bytes.len(), None, None, &mut rules);
    if let Some(base) = base_url {
        for rule in &mut rules {
            rule.base_url = Some(base.to_string());
        }
    }
    let mut sheet = Stylesheet {
        rules: rules.into(),
        ..Default::default()
    };
    extract_top_level_at_rules(&bytes, &mut sheet);
    for ff in &mut sheet.font_face_rules {
        ff.base_url = base_url.map(|b| b.to_string());
    }
    sheet
}

/// Scan the comment-stripped source for structured top-level at-rules.
fn extract_top_level_at_rules(bytes: &[char], sheet: &mut Stylesheet) {
    let end = bytes.len();
    let mut pos = 0usize;
    while pos < end {
        match bytes[pos] {
            '@' => {
                let name_start = pos + 1;
                let mut i = name_start;
                while i < end
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == '-' || bytes[i] == '_')
                {
                    i += 1;
                }
                let name: String = bytes[name_start..i].iter().collect();
                let name = name.to_ascii_lowercase();
                let prelude_end = scan_to_block_or_semi(bytes, i, end);
                if prelude_end >= end {
                    break;
                }
                if name == "layer" {
                    let prelude: String = bytes[i..prelude_end].iter().collect();
                    for layer in prelude.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        if !sheet.layers.iter().any(|v| v == layer) {
                            sheet.layers.push(layer.into());
                        }
                    }
                }
                if name == "namespace" && bytes[prelude_end] == ';' {
                    let prelude: String = bytes[i..prelude_end].iter().collect();
                    if let Some(ns) = parse_namespace_prelude(prelude.trim()) {
                        sheet.namespace_rules.push(ns);
                    }
                    pos = prelude_end + 1;
                    continue;
                }
                if bytes[prelude_end] == ';' {
                    pos = prelude_end + 1;
                    continue;
                }
                // Block at-rule.
                let body_start = prelude_end + 1;
                let body_end = scan_balanced_block_end(bytes, body_start, end);
                if name == "property" {
                    let prelude: String = bytes[i..prelude_end].iter().collect();
                    let pname = prelude.trim().to_string();
                    if pname.starts_with("--") {
                        let body: String = bytes[body_start..body_end].iter().collect();
                        sheet
                            .property_rules
                            .push(parse_property_body(&pname, &body));
                    }
                } else if name == "function" {
                    let head: String = bytes[i..prelude_end].iter().collect();
                    let body: String = bytes[body_start..body_end].iter().collect();
                    if let Some((name, params)) = head.trim().split_once('(') {
                        if let Some((params, _)) = params.split_once(')') {
                            let parameters: Vec<String> = params
                                .split(',')
                                .filter_map(|p| p.split_whitespace().next().map(String::from))
                                .collect();
                            if let Some((_, result)) = parse_declarations(&body)
                                .into_iter()
                                .rev()
                                .find(|(p, _)| p == "result")
                            {
                                if name.starts_with("--")
                                    && parameters.iter().all(|p| p.starts_with("--"))
                                {
                                    sheet.functions.push(CustomFunction {
                                        name: name.into(),
                                        parameters,
                                        result,
                                    });
                                }
                            }
                        }
                    }
                } else if name == "position-try" {
                    let prelude: String = bytes[i..prelude_end].iter().collect();
                    let name = prelude.trim();
                    if name.starts_with("--") && name.len() > 2 {
                        let body: String = bytes[body_start..body_end].iter().collect();
                        let declarations = parse_declarations(&body)
                            .into_iter()
                            .filter(|(prop, _)| position_try_descriptor(prop))
                            .collect();
                        sheet.position_try_rules.push(PositionTryRule {
                            name: name.to_string(),
                            declarations,
                        });
                    }
                } else if name == "keyframes" {
                    let prelude: String = bytes[i..prelude_end].iter().collect();
                    let mut frames = Vec::new();
                    parse_rules(bytes, body_start, body_end, None, None, &mut frames);
                    sheet.keyframes.push((prelude.trim().to_owned(), frames));
                } else if name == "font-face" {
                    let body: String = bytes[body_start..body_end].iter().collect();
                    if let Some(ff) = parse_font_face_body(&body) {
                        sheet.font_face_rules.push(ff);
                    }
                }
                pos = if body_end < end {
                    body_end + 1
                } else {
                    body_end
                };
            }
            '\\' => pos = (pos + 2).min(end),
            '"' => pos = skip_string(bytes, pos, end, '"'),
            '\'' => pos = skip_string(bytes, pos, end, '\''),
            '{' => pos = scan_balanced_block_end(bytes, pos + 1, end).saturating_add(1),
            _ => pos += 1,
        }
    }
}

fn unicode_range(value: &str) -> Option<(u32, u32)> {
    let s = value
        .trim()
        .strip_prefix("U+")
        .or_else(|| value.trim().strip_prefix("u+"))?;
    let hex = |v: &str| {
        if v.len() > 6 || !v.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(v, 16).ok()
    };
    let (lo, hi) = if let Some((a, b)) = s.split_once('-') {
        (hex(a)?, hex(b)?)
    } else {
        let prefix = s.trim_end_matches('?');
        if prefix.contains('?') || s.len() > 6 {
            return None;
        }
        (hex(&s.replace('?', "0"))?, hex(&s.replace('?', "f"))?)
    };
    (lo <= hi && hi <= 0x10ffff).then_some((lo, hi))
}

fn unicode_ranges(value: &str) -> Option<Vec<(u32, u32)>> {
    // Comments may separate the tokens of a range. Literal whitespace
    // within a range is invalid and must survive comment removal.
    strip_comments_inner(value, true)
        .split(',')
        .map(unicode_range)
        .collect()
}

/// CSSOM serialization of an entire @font-face unicode-range descriptor.
/// Reject the declaration atomically if any interval is malformed.
pub fn serialize_unicode_ranges(value: &str) -> Option<String> {
    let ranges = unicode_ranges(value)?;
    Some(
        ranges
            .into_iter()
            .map(|(lo, hi)| {
                if lo == hi {
                    format!("U+{lo:X}")
                } else {
                    format!("U+{lo:X}-{hi:X}")
                }
            })
            .collect::<Vec<_>>()
            .join(", "),
    )
}

pub fn face_weight(value: &str) -> Option<(u16, u16)> {
    let parse = |word: &str| match word.to_ascii_lowercase().as_str() {
        "normal" => Some(400),
        "bold" => Some(700),
        _ => word.parse::<u16>().ok().filter(|n| (1..=1000).contains(n)),
    };
    let mut words = value.split_whitespace();
    let a = parse(words.next()?)?;
    let b = match words.next() {
        Some(w) => parse(w)?,
        None => a,
    };
    words.next().is_none().then_some((a.min(b), a.max(b)))
}

#[test]
fn font_face_weight_descriptors() {
    let rule = parse_font_face_body(
        "font-family: Demo; font-weight: 300 750; font-style: italic; src: url(a.ttf)",
    )
    .unwrap();
    assert_eq!(rule.weight, Some((300, 750)));
    assert!(rule.slanted);
    assert_eq!(face_weight("bold"), Some((700, 700)));
    assert_eq!(face_weight("1001"), None);
}

#[test]
fn font_face_uses_last_source_list() {
    let face = parse_font_face_body(
        "font-family: Demo; src: url(old.eot); src: local(Demo), url(new.woff), url(new.ttf); src: invalid",
    ).unwrap();
    assert_eq!(face.src, ["new.woff", "new.ttf"]);
    assert!(
        parse_font_face_body("font-family: Demo; src: url(old.eot); src: local(Demo)").is_none()
    );
}

#[test]
fn font_face_unicode_intervals() {
    let f =
        parse_font_face_body("font-family:test;src:url(a);unicode-range:U+??, u+2000-206F,U+FFFD")
            .unwrap();
    assert_eq!(f.unicode_ranges, [(0, 255), (8192, 8303), (65533, 65533)]);
    for bad in ["U+?1", "U+110000", "U+bb-aa", "U+", "U+1234567"] {
        assert_eq!(unicode_range(bad), None);
    }
}

/// Ordered URL candidates shared by @font-face and the FontFace constructor.
pub fn font_sources(v: &str) -> Vec<String> {
    font_source_list(v).unwrap_or_default()
}

// Distinguish a valid list with no usable URLs from an invalid descriptor.
// The former still supersedes an earlier src declaration.
fn font_source_list(v: &str) -> Option<Vec<String>> {
    let mut src = Vec::new();
    let mut valid = false;
    for part in split_top_level_commas(v) {
        let part = part.trim();
        if part
            .get(..6)
            .is_some_and(|p| p.eq_ignore_ascii_case("local("))
        {
            valid |= part.contains(')');
            continue;
        }
        let Some(rest) = part.strip_prefix("url(") else {
            continue;
        };
        let Some((url, tail)) = rest.split_once(')') else {
            continue;
        };
        let Some(u) = strip_url_or_string(&format!("url({url})")).filter(|u| !u.is_empty()) else {
            continue;
        };
        valid = true;
        let tail = tail.trim_start();
        if tail
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("format("))
        {
            if let Some((hint, _)) = tail[7..].split_once(')') {
                // The font loader cannot decode EOT or SVG font containers.
                // Without a hint, try the bytes regardless of file extension.
                let format = hint.trim().trim_matches(['\'', '"']);
                if format.eq_ignore_ascii_case("embedded-opentype")
                    || format.eq_ignore_ascii_case("svg")
                {
                    continue;
                }
            }
        }
        src.push(u);
    }
    valid.then_some(src)
}

#[test]
fn unsupported_font_formats_skip_only_marked_candidates() {
    assert_eq!(
        font_sources(
            r#"url(legacy) format("embedded-opentype"), url(a) FORMAT('WOFF'), url(b) format(SVG), url(c.eot)"#
        ),
        ["a", "c.eot"]
    );
    assert!(parse_font_face_body(
        "font-family: Demo; src: url(old.ttf); src: url(legacy) format('embedded-opentype')"
    )
    .is_none());
}

/// Parse a family and its usable URL sources in fallback order.
/// Keep separators and newlines inside an escape opaque to structural scans.
/// Even a six-digit hex escape consumes one optional whitespace character.
#[derive(Default)]
enum EscapeState {
    #[default]
    Plain,
    Backslash,
    Hex(u8),
    CarriageReturn,
}

impl EscapeState {
    fn consumes(&mut self, c: char) -> bool {
        *self = match std::mem::take(self) {
            Self::Backslash if c.is_ascii_hexdigit() => Self::Hex(1),
            Self::Hex(n) if n < 6 && c.is_ascii_hexdigit() => Self::Hex(n + 1),
            Self::Backslash | Self::Hex(_) if c == '\r' => Self::CarriageReturn,
            Self::Backslash => Self::Plain,
            Self::Hex(_) if c.is_ascii_whitespace() => Self::Plain,
            Self::CarriageReturn if c == '\n' => Self::Plain,
            _ if c == '\\' => Self::Backslash,
            _ => return false,
        };
        true
    }
}

/// Consume one escape, including the optional whitespace terminating a hex escape.
pub fn consume_escape(chars: &[char], i: &mut usize) -> Option<char> {
    *i += 1;
    let first = *chars.get(*i)?;
    if !first.is_ascii_hexdigit() {
        *i += 1;
        return match first {
            '\n' | '\r' | '\x0c' => None,
            '\0' => Some(char::REPLACEMENT_CHARACTER),
            c => Some(c),
        };
    }
    let mut code = 0;
    for _ in 0..6 {
        let Some(digit) = chars.get(*i).and_then(|c| c.to_digit(16)) else {
            break;
        };
        code = code * 16 + digit;
        *i += 1;
    }
    if chars.get(*i..*i + 2) == Some(&['\r', '\n']) {
        *i += 2;
    } else if chars.get(*i).is_some_and(char::is_ascii_whitespace) {
        *i += 1;
    }
    Some(
        char::from_u32(code)
            .filter(|&c| c != '\0')
            .unwrap_or(char::REPLACEMENT_CHARACTER),
    )
}

// Validate token starts before decoding escapes. An escaped digit may begin
// an identifier, but a literal leading digit would start a number or dimension.
pub fn family_words(chars: &[char]) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let mut word = String::new();
        let start = i;
        while i < chars.len() && !chars[i].is_ascii_whitespace() {
            let c = chars[i];
            if c == '\\' {
                word.push(consume_escape(chars, &mut i)?);
            } else {
                let digit_allowed = i > start && !(i == start + 1 && chars[start] == '-');
                if c.is_ascii()
                    && !(c.is_ascii_alphabetic()
                        || matches!(c, '-' | '_')
                        || digit_allowed && c.is_ascii_digit())
                {
                    return None;
                }
                word.push(c);
                i += 1;
            }
        }
        if chars[start..i] == ['-'] {
            return None;
        }
        words.push(word);
    }
    Some(words)
}

/// Decode the interior of a quoted family name, preserving literal spaces.
pub fn decode_family_string(chars: &[char]) -> Option<String> {
    let mut name = String::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' {
            if matches!(chars.get(i + 1), Some('\n' | '\r' | '\x0c')) {
                i += if chars[i + 1..].starts_with(&['\r', '\n']) {
                    3
                } else {
                    2
                };
            } else {
                name.push(consume_escape(chars, &mut i)?);
            }
        } else {
            name.push(chars[i]);
            i += 1;
        }
    }
    Some(name)
}

fn face_family(value: &str) -> Option<String> {
    let chars: Vec<_> = value.trim().chars().collect();
    let name = match chars.as_slice() {
        [quote @ ('\'' | '"'), body @ .., end] if quote == end => decode_family_string(body)?,
        _ => family_words(&chars)?.join(" "),
    };
    (!name.is_empty()).then_some(name)
}

#[test]
fn face_families_match_decoded_css_names() {
    for (value, expected) in [
        (r"Icon   Family\ 7 Free", "Icon Family 7 Free"),
        (r"Source Sans\20 3", "Source Sans 3"),
        (r#" "A  B\20 C" "#, "A  B C"),
        (r"\31 23", "123"),
    ] {
        let sheet = parse(&format!(
            "@font-face {{font-family:{value};src:url(face.woff2)}}"
        ));
        assert_eq!(sheet.font_face_rules[0].family, expected);
    }
}

fn parse_font_face_body(body: &str) -> Option<FontFaceRule> {
    let mut family: Option<String> = None;
    let mut weight = None;
    let mut slanted = false;
    let mut unicode_ranges = Vec::new();
    let mut src: Vec<String> = Vec::new();
    for (k, v) in parse_declarations(body) {
        match k.as_str() {
            "font-weight" => {
                if let Some(parsed) = face_weight(&v) {
                    weight = Some(parsed);
                }
            }
            "font-style" => {
                slanted = matches!(
                    v.to_ascii_lowercase().split_whitespace().next(),
                    Some("italic" | "oblique")
                );
            }
            "unicode-range" => {
                if let Some(ranges) = self::unicode_ranges(&v) {
                    unicode_ranges = ranges;
                }
            }
            "font-family" => {
                if let Some(name) = face_family(&v) {
                    family = Some(name);
                }
            }
            "src" => {
                // A later source list replaces the legacy descriptor. Only
                // candidates within that list are fallbacks for one another.
                if let Some(candidates) = font_source_list(&v) {
                    src = candidates;
                }
            }
            _ => {}
        }
    }
    let family = family?;
    if src.is_empty() {
        return None;
    }
    Some(FontFaceRule {
        weight,
        slanted,
        unicode_ranges,
        family,
        src,
        base_url: None,
    })
}

/// Check the outer grammar of one media query. A parenthesized condition
/// may be unknown without making the whole query syntactically invalid.
pub fn valid_media_query_structure(query: &str) -> bool {
    let normalized = query
        .trim()
        .to_ascii_lowercase()
        .replace(['\r', '\n', '\t', '\x0c'], " ")
        .replace(")and ", ") and ")
        .replace(")or ", ") or ");
    let words = split_top_level(&normalized, ' ');
    let mut tokens = words.iter().map(String::as_str).filter(|s| !s.is_empty());
    let Some(first) = tokens.next() else {
        return false;
    };
    let modifier = matches!(first, "not" | "only");
    let head = if modifier {
        tokens.next().unwrap_or_default()
    } else {
        first
    };
    let condition = |s: &str| s.contains('(') && s.ends_with(')');
    let typed = !condition(head);
    if typed {
        if head.is_empty()
            || matches!(head, "only" | "not" | "and" | "or")
            || !head.starts_with(|c: char| c.is_alphabetic() || matches!(c, '-' | '_' | '\\'))
        {
            return false;
        }
    } else if modifier {
        // "not (condition)" is a complete media condition. "only" requires a type.
        return first == "not" && tokens.next().is_none();
    }
    let mut join = typed.then_some("and");
    while let Some(op) = tokens.next() {
        if !matches!(op, "and" | "or") || join.is_some_and(|j| j != op) {
            return false;
        }
        let mut term = tokens.next().unwrap_or_default();
        if typed && term == "not" {
            term = tokens.next().unwrap_or_default();
            return condition(term) && tokens.next().is_none();
        }
        if !condition(term) {
            return false;
        }
        join = Some(op);
    }
    true
}

/// Invalid members of a media list recover independently as the never-matching query.
pub fn recover_media_query_list(input: &str) -> String {
    if input.trim().is_empty() {
        return input.to_owned();
    }
    split_top_level(input, ',')
        .into_iter()
        .map(|part| {
            if valid_media_query_structure(&part) {
                part
            } else {
                "not all".into()
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// Split a declaration value on top-level commas (ignoring commas inside `(...)` or strings).
fn split_top_level_commas(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;
    let mut i = 0usize;
    let mut quote: Option<char> = None;
    while i < chars.len() {
        let c = chars[i];
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => quote = Some(c),
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    parts.push(chars[start..i].iter().collect());
                    start = i + 1;
                }
                _ => {}
            },
        }
        i += 1;
    }
    parts.push(chars[start..].iter().collect());
    parts
}

/// Parse a `@namespace` prelude: an optional prefix followed by a `url(...)` or string URI.
fn parse_namespace_prelude(prelude: &str) -> Option<NamespaceRule> {
    let p = prelude.trim();
    // Split into an optional prefix token and the URI part.
    let (prefix, uri_part) = match p.find(|c: char| c.is_whitespace()) {
        Some(idx) => {
            let first = p[..idx].trim();
            let rest = p[idx..].trim();
            // If the first token looks like a url()/string, there's no prefix.
            if first.starts_with("url(") || first.starts_with('"') || first.starts_with('\'') {
                ("", p)
            } else {
                (first, rest)
            }
        }
        None => ("", p),
    };
    let uri = strip_url_or_string(uri_part)?;
    Some(NamespaceRule {
        prefix: prefix.to_string(),
        uri,
    })
}

/// Strip a `url(...)` wrapper or string quotes to get the raw URI.
fn strip_url_or_string(s: &str) -> Option<String> {
    let s = s.trim();
    if let Some(inner) = s.strip_prefix("url(").and_then(|r| r.strip_suffix(')')) {
        let inner = inner.trim();
        let inner = inner
            .strip_prefix('"')
            .and_then(|r| r.strip_suffix('"'))
            .or_else(|| inner.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')))
            .unwrap_or(inner);
        return Some(inner.trim().to_string());
    }
    if let Some(inner) = s.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        return Some(inner.to_string());
    }
    if let Some(inner) = s.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) {
        return Some(inner.to_string());
    }
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

/// Parse the descriptor body of an `@property --x { … }` rule.
pub fn parse_property_body(name: &str, body: &str) -> PropertyRule {
    let mut rule = PropertyRule {
        name: name.to_string(),
        inherits: true,
        syntax: "*".into(),
        initial_value: None,
    };
    for (k, v) in parse_declarations(body) {
        match k.as_str() {
            "syntax" => {
                let v = v.trim();
                if let Some(q) = v.chars().next().filter(|c| matches!(c, '"' | '\'')) {
                    if let Some(s) = v[1..].strip_suffix(q) {
                        rule.syntax = s.into();
                    }
                }
            }
            "inherits" if v.eq_ignore_ascii_case("true") => rule.inherits = true,
            "inherits" if v.eq_ignore_ascii_case("false") => rule.inherits = false,
            "initial-value" => rule.initial_value = Some(v.trim().to_string()),
            _ => {}
        }
    }
    rule
}

/// Combine an existing at-rule context (`media` or `container`) with a newly entered query,
/// joining nested conditions with `" and "`.
fn combine_query(existing: Option<&str>, new: &str) -> String {
    match existing {
        Some(m) if !m.is_empty() => format!("{m} and {new}"),
        _ => new.to_string(),
    }
}

fn starts_identifier(input: &[char]) -> bool {
    match input {
        ['-', rest @ ..] if !rest.starts_with(&['-']) => starts_name(rest),
        _ => starts_name(input),
    }
}

fn starts_name(input: &[char]) -> bool {
    match input {
        ['\\', next, ..] => !matches!(next, '\n' | '\r' | '\x0c'),
        [c, ..] => c.is_ascii_alphabetic() || !c.is_ascii() || matches!(c, '_' | '-'),
        _ => false,
    }
}

/// At stylesheet level only, HTML comment markers are ignored as individual
/// tokens. They need not occur in pairs or enclose the entire stylesheet.
fn skip_rule_space(bytes: &[char], mut pos: usize, end: usize, top_level: bool) -> usize {
    while pos < end {
        let tail = &bytes[pos..end];
        if bytes[pos].is_ascii_whitespace() {
            pos += 1;
        } else if top_level && tail.starts_with(&['<', '!', '-', '-']) {
            pos += 4;
        } else if top_level && tail.starts_with(&['-', '-', '>']) {
            pos += 3;
        } else {
            break;
        }
    }
    pos
}

/// Parse the rules within `bytes[start..end]`, appending them to `out`. `media` is the media
/// query currently in scope (from enclosing `@media` blocks). At-rules with blocks (`@media`,
/// `@supports`, `@layer name { … }`) recurse; other at-rules are consumed/skipped.
fn parse_rules(
    bytes: &[char],
    start: usize,
    end: usize,
    media: Option<&str>,
    container: Option<&str>,
    out: &mut Vec<Rule>,
) {
    let mut pos = start;
    while pos < end {
        pos = skip_rule_space(bytes, pos, end, start == 0);
        if pos >= end {
            break;
        }

        if bytes[pos] == '@' && starts_identifier(&bytes[pos + 1..end]) {
            pos = parse_at_rule(bytes, pos, end, media, container, out);
            continue;
        }

        // Read the selector prelude up to the next top-level `{` (or end / stray `}`),
        // skipping over balanced parens and strings so `:is(a, b)` etc. don't confuse us.
        let prelude_start = pos;
        pos = scan_to_block_or_semi(bytes, pos, end);

        if pos >= end {
            // Dangling prelude with no block — ignore.
            break;
        }
        if matches!(bytes[pos], ';' | '}') {
            // Neither semicolons nor stray closing braces terminate a
            // qualified rule's prelude. Discard its whole invalid block.
            while pos < end && matches!(bytes[pos], ';' | '}') {
                pos = scan_to_block_or_semi(bytes, pos + 1, end);
            }
            if pos < end && bytes[pos] == '{' {
                pos = scan_balanced_block_end(bytes, pos + 1, end).saturating_add(1);
            }
            continue;
        }

        let prelude: String = bytes[prelude_start..pos].iter().collect();
        // Skip the `{`.
        pos += 1;

        // Read the declaration block body up to the matching `}` (balanced).
        let body_start = pos;
        let body_end = scan_balanced_block_end(bytes, pos, end);
        pos = if body_end < end {
            body_end + 1
        } else {
            body_end
        };

        let selectors = parse_selector_list(&prelude);
        if !selectors.is_empty() {
            // The body may contain BOTH declarations and nested rule blocks (CSS Nesting). Parse
            // it splitting the two, then flatten nested rules against this rule's selectors.
            parse_rule_body(
                bytes, body_start, body_end, &selectors, media, container, out,
            );
        }
    }
}

fn close_declaration_at_eof(tail: &[char], buf: &mut String) {
    let mut quote = None;
    let mut escape = EscapeState::default();
    let mut depth = 0usize;
    for &c in tail {
        if escape.consumes(c) {
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else if matches!(c, '\r' | '\n' | '\x0c') {
                return;
            }
        } else {
            match c {
                '"' | '\'' => quote = Some(c),
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    if let Some(q) = quote {
        buf.push(q);
    }
    buf.extend(std::iter::repeat_n(')', depth));
}

/// Parse a rule body (`bytes[start..end]`) that may interleave declarations and nested rule
/// blocks. `parent_selectors` is the (already comma-expanded) selector list of the enclosing
/// rule; nested selectors are combined against it (`&` substitution / bare-descendant). The
/// produced flat [`Rule`]s are appended to `out`, preserving source order as much as practical:
/// all declarations collected directly in this body form one rule (emitted at the point its
/// run begins), and each nested block is flattened in place.
// The final `flush_decls!()` after the loop assigns `own_rule_idx` it then never reads; that
// dead write is intentional (the macro is shared with in-loop flushes that DO read it).
#[allow(unused_assignments)]
fn parse_rule_body(
    bytes: &[char],
    start: usize,
    end: usize,
    parent_selectors: &[String],
    media: Option<&str>,
    container: Option<&str>,
    out: &mut Vec<Rule>,
) {
    let mut pos = start;
    let mut decl_buf = String::new();
    // Index in `out` of this body's own declaration rule (created lazily on first declaration).
    let mut own_rule_idx: Option<usize> = None;

    // Flush accumulated declaration text into this body's own rule.
    macro_rules! flush_decls {
        () => {{
            let decls = parse_declarations(&decl_buf);
            decl_buf.clear();
            if !decls.is_empty() {
                match own_rule_idx {
                    Some(i) => out[i].declarations.extend(decls),
                    None => {
                        own_rule_idx = Some(out.len());
                        out.push(Rule {
                            layer: None,
                            scope: None,
                            selectors: parent_selectors.to_vec(),
                            declarations: decls,
                            media: media.map(str::to_string),
                            container: container.map(str::to_string),
                            base_url: None,
                        });
                    }
                }
            }
        }};
    }

    while pos < end {
        while pos < end && bytes[pos].is_whitespace() {
            pos += 1;
        }
        if pos >= end {
            break;
        }

        // A nested at-rule (e.g. `@media (...) { ... }`) inside a rule body.
        if bytes[pos] == '@' {
            flush_decls!();
            pos = parse_nested_at_rule(bytes, pos, end, parent_selectors, media, container, out);
            continue;
        }

        // Scan to the next top-level `;`, `{`, or `}`.
        let seg_start = pos;
        pos = scan_to_decl_or_block(bytes, pos, end);
        if pos >= end {
            // At EOF CSS implicitly closes open strings and functions.
            let tail = &bytes[seg_start..end];
            decl_buf.extend(tail);
            if end == bytes.len() && !tail.ends_with(&['\\']) {
                close_declaration_at_eof(tail, &mut decl_buf);
            }
            break;
        }
        match bytes[pos] {
            ';' => {
                // A declaration (or empty). Accumulate including the `;` for parse_declarations.
                decl_buf.extend(&bytes[seg_start..pos]);
                decl_buf.push(';');
                pos += 1;
            }
            '}' => {
                // Stray close inside the body; treat preceding text as a final declaration.
                decl_buf.extend(&bytes[seg_start..pos]);
                pos += 1;
            }
            '{' => {
                // A nested rule block. Flush pending declarations first so source order (and thus
                // cascade order) is preserved between this body's own rule and the nested rules.
                flush_decls!();
                // Any declarations after this nested block start a fresh own-rule (later in source
                // order than the nested rules), rather than merging into the pre-block rule.
                own_rule_idx = None;
                // The text before `{` is its selector prelude.
                let prelude: String = bytes[seg_start..pos].iter().collect();
                pos += 1;
                let nbody_start = pos;
                let nbody_end = scan_balanced_block_end(bytes, pos, end);
                pos = if nbody_end < end {
                    nbody_end + 1
                } else {
                    nbody_end
                };

                let nested_sel = parse_selector_list(&prelude);
                if !nested_sel.is_empty() {
                    let combined = combine_selectors(parent_selectors, &nested_sel);
                    // Recurse: the nested body may itself interleave declarations / nesting.
                    parse_rule_body(
                        bytes,
                        nbody_start,
                        nbody_end,
                        &combined,
                        media,
                        container,
                        out,
                    );
                }
            }
            _ => unreachable!(),
        }
    }
    flush_decls!();
}

/// Extract the two color alternatives, preserving commas in functions.
pub fn light_dark_arguments(value: &str) -> Option<[String; 2]> {
    let args = value
        .trim()
        .strip_prefix("light-dark(")?
        .strip_suffix(')')?;
    let pair: [String; 2] = split_top_level_commas(args).try_into().ok()?;
    pair.iter().all(|v| !v.trim().is_empty()).then_some(pair)
}

/// Evaluate vendor declaration tests without assuming support for arbitrary
/// prefixed properties. Leave other conditions to the existing permissive
/// fallback. A known false conjunct still rules out the entire condition.
fn supports_condition(prelude: &str) -> bool {
    fn trim(mut s: &[char]) -> &[char] {
        while s.first().is_some_and(|c| c.is_whitespace()) {
            s = &s[1..];
        }
        s
    }
    fn evaluate(input: &[char], depth: usize) -> Option<bool> {
        if depth >= 64 {
            return None;
        }
        let mut rest = trim(input);
        if rest.starts_with(&['n', 'o', 't']) && rest.get(3)?.is_whitespace() {
            return evaluate(&rest[3..], depth + 1).map(|v| !v);
        }
        if !rest.starts_with(&['(']) {
            let colon = rest.iter().position(|c| *c == ':')?;
            let name: String = rest[..colon].iter().collect();
            let name = name.trim();
            if matches!(name, "color" | "background" | "background-color") {
                let value = rest[colon + 1..].iter().collect::<String>();
                if value.trim().starts_with("light-dark(") {
                    return Some(light_dark_arguments(&value).is_some());
                }
            }
            if !name.starts_with('-') || name.starts_with("--") {
                return None;
            }
            return Some(matches!(
                name,
                "-webkit-line-clamp"
                    | "-webkit-text-fill-color"
                    | "-webkit-background-clip"
                    | "-webkit-mask"
                    | "-webkit-mask-image"
                    | "-webkit-tap-highlight-color"
                    | "-webkit-text-emphasis-color"
            ));
        }
        let mut result = None;
        let mut operator: Option<bool> = None;
        loop {
            if rest.first() != Some(&'(') {
                return None;
            }
            let end = skip_balanced(rest, 0, rest.len(), ')');
            if end < 2 || rest[end - 1] != ')' {
                return None;
            }
            let term = evaluate(&rest[1..end - 1], depth + 1);
            result = match operator {
                None => term,
                Some(and) if result == Some(!and) || term == Some(!and) => Some(!and),
                Some(and) if result.is_some() && term.is_some() => Some(and),
                _ => None,
            };
            rest = trim(&rest[end..]);
            if rest.is_empty() {
                return result;
            }
            let (and, len) = if rest.starts_with(&['a', 'n', 'd']) {
                (true, 3)
            } else if rest.starts_with(&['o', 'r']) {
                (false, 2)
            } else {
                return None;
            };
            if operator.is_some_and(|previous| previous != and) {
                return None;
            }
            operator = Some(and);
            rest = trim(&rest[len..]);
        }
    }
    evaluate(&prelude.to_ascii_lowercase().chars().collect::<Vec<_>>(), 0).unwrap_or(true)
}

/// Handle an at-rule nested inside a rule body. `@media`/`@supports` blocks are unwrapped: their
/// inner content is parsed as a rule body against `parent_selectors`, with `@media` extending the
/// media context. Other at-rules are consumed/skipped. Returns the position past the at-rule.
fn parse_nested_at_rule(
    bytes: &[char],
    start: usize,
    end: usize,
    parent_selectors: &[String],
    media: Option<&str>,
    container: Option<&str>,
    out: &mut Vec<Rule>,
) -> usize {
    let mut i = start + 1;
    let name_start = i;
    while i < end && (bytes[i].is_ascii_alphanumeric() || bytes[i] == '-' || bytes[i] == '_') {
        i += 1;
    }
    let name: String = bytes[name_start..i]
        .iter()
        .collect::<String>()
        .to_ascii_lowercase();

    let prelude_start = i;
    let prelude_end = scan_to_block_or_semi(bytes, i, end);
    if prelude_end >= end {
        return prelude_end;
    }
    if bytes[prelude_end] == ';' {
        return prelude_end + 1;
    }

    let body_start = prelude_end + 1;
    let body_end = scan_balanced_block_end(bytes, body_start, end);
    let next = if body_end < end {
        body_end + 1
    } else {
        body_end
    };
    let prelude: String = bytes[prelude_start..prelude_end].iter().collect();
    let prelude = prelude.trim();

    match name.as_str() {
        "media" => {
            let combined = combine_query(media, prelude);
            parse_rule_body(
                bytes,
                body_start,
                body_end,
                parent_selectors,
                Some(&combined),
                container,
                out,
            );
        }
        "container" => {
            let combined = combine_query(container, prelude);
            parse_rule_body(
                bytes,
                body_start,
                body_end,
                parent_selectors,
                media,
                Some(&combined),
                out,
            );
        }
        "supports" if supports_condition(prelude) => {
            parse_rule_body(
                bytes,
                body_start,
                body_end,
                parent_selectors,
                media,
                container,
                out,
            );
        }
        _ => {}
    }
    next
}

/// Scan from `pos` to the first top-level `;`, `{`, or `}` (or `end`), skipping balanced
/// `(…)`/`[…]` and string literals.
fn scan_to_decl_or_block(bytes: &[char], mut pos: usize, end: usize) -> usize {
    while pos < end {
        match bytes[pos] {
            ';' | '{' | '}' => return pos,
            '(' => pos = skip_balanced(bytes, pos, end, ')'),
            '[' => pos = skip_balanced(bytes, pos, end, ']'),
            '\\' => pos = (pos + 2).min(end),
            '"' => pos = skip_string(bytes, pos, end, '"'),
            '\'' => pos = skip_string(bytes, pos, end, '\''),
            _ => pos += 1,
        }
    }
    pos
}

/// The nesting selector takes the greatest specificity in the parent list,
/// including selectors that do not match this element, just like :is().
fn combine_selectors(parents: &[String], nested: &[String]) -> Vec<String> {
    if parents.len() > 1 {
        let parent = format!(":is({})", parents.join(", "));
        return nested
            .iter()
            .map(|child| combine_one(&parent, child))
            .collect();
    }
    let mut out = Vec::with_capacity(parents.len() * nested.len());
    for child in nested {
        for parent in parents {
            out.push(combine_one(parent, child));
        }
    }
    out
}

/// Combine a single parent selector with a single nested selector. `&` (top-level, not inside a
/// string) is replaced by `parent`; if the nested selector contains no top-level `&`, it's
/// treated as a descendant (`parent child`).
fn combine_one(parent: &str, child: &str) -> String {
    let chars: Vec<char> = child.chars().collect();
    let mut has_amp = false;
    let mut out = String::new();
    let mut quote: Option<char> = None;
    let mut depth = 0i32;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            out.push(c);
            if c == '\\' && i + 1 < chars.len() {
                out.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                out.push(c);
            }
            '(' | '[' => {
                depth += 1;
                out.push(c);
            }
            ')' | ']' => {
                depth = (depth - 1).max(0);
                out.push(c);
            }
            '&' if depth == 0 => {
                has_amp = true;
                out.push_str(parent);
            }
            _ => out.push(c),
        }
        i += 1;
    }
    if has_amp {
        out
    } else {
        format!("{parent} {}", out.trim())
    }
}

/// Extract the URL specifiers of top-level `@import` rules in source order. Handles
/// `@import "url";`, `@import 'url';`, `@import url("url");`, `@import url(url);`, and an optional
/// trailing media query (`@import "x" screen;`) — only the URL is returned. `@import` rules inside
/// any `{ … }` block are ignored (only top level / not inside another at-rule's block).
pub fn extract_imports(css: &str) -> Vec<String> {
    stylesheet_imports(css)
        .into_iter()
        .map(|(url, _)| url)
        .collect()
}

/// URLs and optional media lists in top-level import order.
pub fn stylesheet_imports(css: &str) -> Vec<(String, Option<String>)> {
    stylesheet_imports_with_selector_check(css, |_| true)
}

/// A style rule ends the import section only when its selector list is
/// valid. The style crate supplies the selector grammar for this check.
pub fn stylesheet_imports_with_selector_check(
    css: &str,
    valid_selector: impl Fn(&str) -> bool,
) -> Vec<(String, Option<String>)> {
    // Large dynamic pages repeatedly inspect sheets containing @media or
    // @font-face but no imports. Avoid tokenizing the whole sheet in that
    // case. Comments immediately following @ can disappear during stripping.
    if !css.match_indices('@').any(|(at, _)| {
        let tail = &css.as_bytes()[at + 1..];
        tail.starts_with(b"/*")
            || tail
                .get(..6)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"import"))
    }) {
        return Vec::new();
    }
    let stripped = strip_comments(css);
    let chars: Vec<char> = stripped.chars().collect();
    let bytes: &[char] = &chars;
    let end = bytes.len();
    let mut out = Vec::new();
    let mut pos = 0usize;

    while pos < end {
        pos = skip_rule_space(bytes, pos, end, true);
        if pos >= end {
            break;
        }
        if bytes[pos] == '@' {
            // Read the at-rule name.
            let mut i = pos + 1;
            let name_start = i;
            while i < end
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == '-' || bytes[i] == '_')
            {
                i += 1;
            }
            let name: String = bytes[name_start..i]
                .iter()
                .collect::<String>()
                .to_ascii_lowercase();
            let prelude_end = scan_to_block_or_semi(bytes, i, end);
            if name == "import" && (prelude_end == end || bytes[prelude_end] == ';') {
                if let Some(u) = parse_import_specifier(&bytes[i..prelude_end]) {
                    out.push(u);
                }
            }
            // A valid non-import rule closes the import section. A layer
            // statement can precede imports, but a layer block cannot.
            if (bytes.get(prelude_end) == Some(&'{')
                && matches!(
                    name.as_str(),
                    "media"
                        | "supports"
                        | "font-face"
                        | "keyframes"
                        | "page"
                        | "container"
                        | "property"
                        | "scope"
                        | "layer"
                ))
                || (name == "namespace"
                    && bytes[i..prelude_end]
                        .iter()
                        .any(|c| !c.is_ascii_whitespace()))
            {
                break;
            }
            // Advance past this at-rule (skip its block if it has one).
            if prelude_end >= end {
                break;
            }
            if bytes[prelude_end] == ';' {
                pos = prelude_end + 1;
            } else {
                // Block at-rule: skip its balanced body so nested `@import`s aren't surfaced.
                let body_end = scan_balanced_block_end(bytes, prelude_end + 1, end);
                pos = if body_end < end {
                    body_end + 1
                } else {
                    body_end
                };
            }
            continue;
        }
        // Even an empty style rule ends the import section. A prelude
        // beginning with a number cannot be a valid selector.
        let start = pos;
        pos = scan_to_block_or_semi(bytes, pos, end);
        if pos >= end {
            break;
        }
        match bytes[pos] {
            '{' => {
                let prelude: String = bytes[start..pos].iter().collect();
                let selectors = parse_selector_list(&prelude);
                if !bytes[start].is_ascii_digit()
                    && !selectors.is_empty()
                    && selectors.iter().all(|s| valid_selector(s))
                {
                    break;
                }
                let body_end = scan_balanced_block_end(bytes, pos + 1, end);
                pos = if body_end < end {
                    body_end + 1
                } else {
                    body_end
                };
            }
            _ => pos += 1, // `;` or stray `}`
        }
    }
    out
}

fn parse_import_specifier(chars: &[char]) -> Option<(String, Option<String>)> {
    let skip_space = |mut pos: usize| {
        while chars.get(pos).is_some_and(|c| c.is_whitespace()) {
            pos += 1;
        }
        pos
    };
    let keyword = |pos: usize, name: &str| {
        chars.get(pos..pos + name.len()).is_some_and(|s| {
            s.iter()
                .zip(name.chars())
                .all(|(a, b)| a.eq_ignore_ascii_case(&b))
        })
    };
    let start = skip_space(0);
    let (url, mut pos) = match chars.get(start)? {
        quote @ ('\'' | '"') => {
            let end = skip_string(chars, start, chars.len(), *quote);
            if end < chars.len() && chars[end - 1] != *quote {
                return None;
            }
            let last = if end > start + 1 && chars[end - 1] == *quote {
                end - 1
            } else {
                end
            };
            (decode_family_string(&chars[start + 1..last])?, end)
        }
        _ if keyword(start, "url(") => {
            let end = skip_balanced(chars, start + 3, chars.len(), ')');
            let last = if chars[end - 1] == ')' { end - 1 } else { end };
            let raw = chars[start + 4..last].iter().collect::<String>();
            let raw = raw.trim();
            let spec = if let Some(quote @ ('\'' | '"')) = raw.chars().next() {
                raw[1..].strip_suffix(quote).unwrap_or(&raw[1..])
            } else {
                raw
            };
            (
                decode_family_string(&spec.chars().collect::<Vec<_>>())?,
                end,
            )
        }
        _ => return None,
    };
    // Keep layer and supports modifiers separate from the media list.
    for name in ["layer", "supports"] {
        pos = skip_space(pos);
        if keyword(pos, name) {
            let next = pos + name.len();
            if chars.get(next) == Some(&'(') {
                pos = skip_balanced(chars, next, chars.len(), ')');
            } else if name == "layer" && chars.get(next).is_none_or(|c| c.is_whitespace()) {
                pos = next;
            }
        }
    }
    pos = skip_space(pos);
    let media = (pos < chars.len()).then(|| {
        chars[pos..]
            .iter()
            .collect::<String>()
            .trim_end()
            .to_owned()
    });
    Some((url, media))
}

/// Parse an at-rule starting at `start` (`bytes[start] == '@'`). `@media`/`@supports`/`@layer`
/// with a block recurse into their body; statement at-rules (ending in `;`) and unknown
/// block at-rules (`@font-face`, `@keyframes`, `@property`, …) are consumed and skipped.
/// Returns the position just past the at-rule.
fn parse_at_rule(
    bytes: &[char],
    start: usize,
    end: usize,
    media: Option<&str>,
    container: Option<&str>,
    out: &mut Vec<Rule>,
) -> usize {
    // Read the at-rule name (the identifier after `@`).
    let mut i = start + 1;
    let name_start = i;
    while i < end && (bytes[i].is_ascii_alphanumeric() || bytes[i] == '-' || bytes[i] == '_') {
        i += 1;
    }
    let name: String = bytes[name_start..i].iter().collect();
    let name = name.to_ascii_lowercase();

    // Find the prelude end: the first top-level `{` or `;`.
    let prelude_start = i;
    let mut prelude_end = scan_to_block_or_semi(bytes, i, end);
    // Outside a nested block a stray closing brace is part of the prelude.
    while prelude_end < end && bytes[prelude_end] == '}' {
        prelude_end = scan_to_block_or_semi(bytes, prelude_end + 1, end);
    }

    if prelude_end >= end {
        return prelude_end;
    }

    if bytes[prelude_end] == ';' {
        // Statement at-rule (e.g. `@layer a, b, c;`, `@import …;`, `@charset …;`). Skip.
        return prelude_end + 1;
    }

    // Block at-rule. Locate the balanced block body.
    let body_start = prelude_end + 1;
    let body_end = scan_balanced_block_end(bytes, body_start, end);
    let next = if body_end < end {
        body_end + 1
    } else {
        body_end
    };

    let prelude: String = bytes[prelude_start..prelude_end].iter().collect();
    let prelude = prelude.trim();

    match name.as_str() {
        "media" => {
            // Combine the existing media context with this query.
            let combined = combine_query(media, prelude);
            parse_rules(bytes, body_start, body_end, Some(&combined), container, out);
        }
        "container" => {
            let combined = combine_query(container, prelude);
            parse_rules(bytes, body_start, body_end, media, Some(&combined), out);
        }
        "supports" if !supports_condition(prelude) => {}
        "layer" | "scope" => {
            let first = out.len();
            parse_rules(bytes, body_start, body_end, media, container, out);
            for rule in &mut out[first..] {
                if name == "layer" {
                    let outer = if prelude.is_empty() {
                        format!("#anonymous-{start}")
                    } else {
                        prelude.to_owned()
                    };
                    rule.layer = Some(match rule.layer.take() {
                        Some(inner) => format!("{outer}.{inner}"),
                        None => outer,
                    });
                } else if let Some(root) =
                    prelude.strip_prefix('(').and_then(|s| s.strip_suffix(')'))
                {
                    rule.scope.get_or_insert_with(|| root.trim().to_owned());
                }
            }
        }
        "supports" => {
            // Unwrap: parse the inner content as normal rules, preserving media/container context.
            parse_rules(bytes, body_start, body_end, media, container, out);
        }
        // @font-face, @keyframes, @property, @page, @counter-style, @font-feature-values, …
        // Consume and skip the block (no rules emitted).
        _ => {}
    }

    next
}

/// Scan forward from `pos` to the first top-level `{` or `;` (or `}` / `end`), skipping over
/// balanced `(…)` and `[…]`, and string literals. Returns the index of the stopping char (or
/// `end`).
fn scan_to_block_or_semi(bytes: &[char], mut pos: usize, end: usize) -> usize {
    while pos < end {
        match bytes[pos] {
            '{' | ';' | '}' => return pos,
            '(' => pos = skip_balanced(bytes, pos, end, ')'),
            '[' => pos = skip_balanced(bytes, pos, end, ']'),
            '\\' => pos = (pos + 2).min(end),
            '"' => pos = skip_string(bytes, pos, end, '"'),
            '\'' => pos = skip_string(bytes, pos, end, '\''),
            _ => pos += 1,
        }
    }
    pos
}

/// Given `pos` pointing just inside a `{` block (at the first body char), scan to the matching
/// close `}` at the same nesting depth, skipping nested blocks, parens, and strings. Returns
/// the index of the matching `}` (or `end` if unbalanced).
fn scan_balanced_block_end(bytes: &[char], mut pos: usize, end: usize) -> usize {
    let mut depth = 0usize;
    while pos < end {
        match bytes[pos] {
            '}' => {
                if depth == 0 {
                    return pos;
                }
                depth -= 1;
                pos += 1;
            }
            '{' => {
                depth += 1;
                pos += 1;
            }
            '(' => pos = skip_balanced(bytes, pos, end, ')'),
            '[' => pos = skip_balanced(bytes, pos, end, ']'),
            '\\' => pos = (pos + 2).min(end),
            '"' => pos = skip_string(bytes, pos, end, '"'),
            '\'' => pos = skip_string(bytes, pos, end, '\''),
            _ => pos += 1,
        }
    }
    pos
}

/// Skip a parenthesized or bracketed component value. A mismatched
/// closing delimiter is a token inside the innermost open block.
fn skip_balanced(bytes: &[char], mut pos: usize, end: usize, mut close: char) -> usize {
    // Brackets in unquoted URL paths are payload characters, not blocks.
    let mut url = close == ')'
        && pos >= 3
        && bytes[pos - 3..pos]
            .iter()
            .zip("url".chars())
            .all(|(a, b)| a.eq_ignore_ascii_case(&b));
    let mut outer = Vec::new();
    pos += 1;
    while pos < end {
        match bytes[pos] {
            '\\' => pos = (pos + 2).min(end),
            quote @ ('"' | '\'') => {
                url = false;
                pos = skip_string(bytes, pos, end, quote);
            }
            '[' | '{' if url => pos += 1,
            open @ ('(' | '[' | '{') => {
                outer.push(close);
                close = match open {
                    '(' => ')',
                    '[' => ']',
                    _ => '}',
                };
                pos += 1;
            }
            c if c == close => {
                pos += 1;
                let Some(previous) = outer.pop() else { break };
                close = previous;
            }
            _ => pos += 1,
        }
    }
    pos
}

/// Skip a string literal starting at `pos` (the opening quote). Returns the index just past
/// the closing quote (or `end`). Handles backslash escapes.
fn skip_string(bytes: &[char], pos: usize, end: usize, quote: char) -> usize {
    let mut i = pos + 1;
    let mut escape = EscapeState::default();
    while i < end {
        let c = bytes[i];
        if escape.consumes(c) {
            i += 1;
            continue;
        }
        // An unescaped newline terminates a CSS string (a bad-string token), letting error recovery
        // resume at the next rule instead of swallowing the rest of the stylesheet.
        if c == '\n' || c == '\r' || c == '\u{0c}' {
            return i;
        }
        if c == quote {
            return i + 1;
        }
        i += 1;
    }
    i
}

/// Decode identifier escapes before matching property names and keywords.
/// Leave punctuation escaped so it cannot turn into a token separator. CSS
/// strings and URL payloads are decoded by their own property parsers.
fn declaration_text(raw: &str) -> String {
    if !raw.contains('\\') {
        return raw.to_owned();
    }
    let chars: Vec<_> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut pos = 0;
    while pos < chars.len() {
        let start = pos;
        match chars[pos] {
            quote @ ('\'' | '"') => {
                pos = skip_string(&chars, start, chars.len(), quote);
                out.extend(&chars[start..pos]);
            }
            '(' if out
                .get(out.len().saturating_sub(3)..)
                .is_some_and(|s| s.eq_ignore_ascii_case("url")) =>
            {
                pos = skip_balanced(&chars, start, chars.len(), ')');
                out.extend(&chars[start..pos]);
            }
            '\\' => {
                if let Some(c) = consume_escape(&chars, &mut pos)
                    .filter(|c| c.is_ascii_alphabetic() || !c.is_ascii() || matches!(c, '_' | '-'))
                {
                    out.push(c);
                } else {
                    out.extend(&chars[start..pos]);
                }
            }
            c => {
                out.push(c);
                pos += 1;
            }
        }
    }
    out
}

/// Parse an inline `style="..."` attribute value (or any bare declaration block) into a
/// list of `(property, value)` pairs. Property names are lowercased; values are trimmed
/// and kept as-is.
pub fn parse_declarations(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for chunk in top_level_parts(s, ';') {
        let chunk = chunk.trim();
        if chunk.is_empty() {
            continue;
        }
        // Split on the FIRST top-level colon (values may contain `:` inside `url(...)` etc.).
        if let Some(idx) = find_top_level(chunk, ':') {
            let name = chunk[..idx].trim_ascii();
            let mut prop = if name.contains('\\') {
                let Some(mut words) = family_words(&name.chars().collect::<Vec<_>>()) else {
                    continue;
                };
                if words.len() != 1 {
                    continue;
                }
                words.remove(0)
            } else {
                if name == "-"
                    || name
                        .strip_prefix('-')
                        .unwrap_or(name)
                        .starts_with(|c: char| c.is_ascii_digit())
                    || name.bytes().any(|b| {
                        b.is_ascii() && !b.is_ascii_alphanumeric() && !matches!(b, b'_' | b'-')
                    })
                {
                    continue;
                }
                name.to_owned()
            };
            // Custom properties (`--name`) are case-sensitive; everything else is lowercased.
            if !prop.starts_with("--") {
                prop.make_ascii_lowercase();
            }
            let val = declaration_text(chunk[idx + 1..].trim());
            // An empty custom property is defined and suppresses var() fallbacks.
            if !prop.is_empty() && (!val.is_empty() || prop.starts_with("--")) {
                out.push((prop, val));
            }
        }
    }
    out
}

/// Split `s` on top-level occurrences of `sep` (not inside `(…)`, `[…]`, or string literals).
pub fn split_top_level(s: &str, sep: char) -> Vec<String> {
    top_level_parts(s, sep).map(str::to_owned).collect()
}

// Visit borrowed slices so parsing a declaration or selector list only
// allocates for the names and values retained by the stylesheet.
fn top_level_parts(s: &str, sep: char) -> impl Iterator<Item = &str> {
    let mut parens = 0usize;
    let mut brackets = 0usize;
    let mut quote = None;
    let mut escape = EscapeState::default();
    s.split(move |c| {
        if escape.consumes(c) {
            return false;
        }
        if let Some(q) = quote {
            if c == q || matches!(c, '\n' | '\r' | '\x0c') {
                quote = None;
            }
        } else {
            match c {
                '"' | '\'' => quote = Some(c),
                '(' => parens += 1,
                ')' => parens = parens.saturating_sub(1),
                '[' if parens == 0 => brackets += 1,
                ']' if parens == 0 => brackets = brackets.saturating_sub(1),
                _ => return parens == 0 && brackets == 0 && c == sep,
            }
        }
        false
    })
}

#[test]
fn borrowed_parts_keep_escaped_and_nested_separators() {
    let s = r#"α\,β,:is(.a,.b),[x="a\",b"],,終,"#;
    assert_eq!(
        top_level_parts(s, ',').collect::<Vec<_>>(),
        [r"α\,β", ":is(.a,.b)", r#"[x="a\",b"]"#, "", "終", ""]
    );
    assert_eq!(split_top_level("a•b•", '•'), ["a", "b", ""]);
}

/// Find the index (in chars-as-bytes terms via char_indices) of the first top-level `sep`.
pub fn find_top_level(s: &str, sep: char) -> Option<usize> {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut prev_backslash = false;
    for (idx, c) in s.char_indices() {
        if let Some(q) = quote {
            if prev_backslash {
                prev_backslash = false;
            } else if c == '\\' {
                prev_backslash = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' => depth += 1,
            ')' | ']' => depth = (depth - 1).max(0),
            _ if c == sep && depth == 0 => return Some(idx),
            _ => {}
        }
    }
    None
}

/// Trim CSS whitespace without consuming a final escaped space in an identifier.
pub fn trim_selector(s: &str) -> &str {
    let s = s.trim_start_matches([' ', '\t', '\n', '\r', '\x0c']);
    let trimmed = s.trim_end_matches([' ', '\t', '\n', '\r', '\x0c']);
    if trimmed.len() < s.len() && trimmed.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
    {
        &s[..trimmed.len() + 1]
    } else {
        trimmed
    }
}

/// Split a comma-separated selector list into trimmed, non-empty raw selector strings.
///
/// Splits on *top-level* commas only (respecting `()`, `[]`, and quotes), so functional
/// pseudo-classes with comma-separated arguments — `:is(.a, .b)`, `:not(h1, h2)`,
/// `:nth-child(2n, …)` — and attribute values containing commas survive intact.
fn parse_selector_list(s: &str) -> Vec<String> {
    let mut selectors = Vec::new();
    for selector in top_level_parts(s, ',') {
        let selector = trim_selector(selector);
        if selector.is_empty() {
            return Vec::new();
        }
        selectors.push(selector.to_string());
    }
    selectors
}

/// Strip `/* ... */` comments. Unterminated comments swallow the rest of the input.
pub fn strip_comments(css: &str) -> std::borrow::Cow<'_, str> {
    strip_comments_inner(css, false)
}

fn strip_comments_inner(css: &str, unicode_range: bool) -> std::borrow::Cow<'_, str> {
    if !css.contains("/*") {
        return std::borrow::Cow::Borrowed(css);
    }
    let mut out = String::with_capacity(css.len());
    let mut quote = None;
    let mut chars = css.chars().peekable();
    let mut brackets = 0usize;
    let mut escape = EscapeState::default();
    while let Some(c) = chars.next() {
        if escape.consumes(c) {
            out.push(c);
            continue;
        }
        if let Some(q) = quote {
            if c == q || matches!(c, '\n' | '\r' | '\x0c') {
                quote = None;
            }
        } else {
            match c {
                '"' | '\'' => quote = Some(c),
                '(' if out
                    .get(out.len().saturating_sub(3)..)
                    .is_some_and(|name| name.eq_ignore_ascii_case("url")) =>
                {
                    // An unquoted URL is a single token. In particular /* in
                    // a URL path cannot consume the rest of the stylesheet.
                    out.push(c);
                    while chars.peek().is_some_and(char::is_ascii_whitespace) {
                        out.extend(chars.next());
                    }
                    if !matches!(chars.peek(), Some('"' | '\'')) {
                        while let Some(ch) = chars.next() {
                            out.push(ch);
                            if ch == '\\' {
                                out.extend(chars.next());
                            } else if ch == ')' {
                                break;
                            }
                        }
                    }
                    continue;
                }
                '[' => brackets += 1,
                ']' => brackets = brackets.saturating_sub(1),
                '/' if chars.next_if_eq(&'*').is_some() => {
                    while let Some(ch) = chars.next() {
                        if ch == '*' && chars.next_if_eq(&'/').is_some() {
                            break;
                        }
                    }
                    // Comments separate adjacent identifiers, e.g. trans/**/parent.
                    // Preserve that boundary without adding a descendant combinator
                    // between a selector and an adjacent class or pseudo-class.
                    let ident = |ch: char| {
                        ch.is_alphanumeric() || matches!(ch, '-' | '_' | '\\') || !ch.is_ascii()
                    };
                    if brackets > 0
                        || (out.ends_with(ident)
                            && chars.peek().copied().is_some_and(ident)
                            && !(unicode_range && chars.peek() == Some(&'-')))
                    {
                        out.push(' ');
                    }
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
    }
    std::borrow::Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_backslash_at_eof_preserves_unterminated_declarations() {
        for value in [r"ident\", r#""text\"#, r"'text\"] {
            let sheet = parse(&format!("a {{ content: {value}"));
            assert_eq!(
                sheet.rules[0].declarations,
                [("content".into(), value.into())]
            );
        }
    }

    #[test]
    fn escaped_delimiters_do_not_swallow_later_utility_rules() {
        let selector = r".bg-\[url\(\'data\:image\/svg\+xml\;x\,y\'\)\]";
        let sheet = parse(&format!(
            "@layer utilities {{ {selector} {{color:blue}} .text-white {{color:white}} }} .after {{display:flex}}"
        ));
        assert_eq!(sheet.rules.len(), 3);
        assert_eq!(sheet.rules[0].selectors, [selector]);
        assert_eq!(sheet.rules[1].selectors, [".text-white"]);
        assert_eq!(sheet.rules[2].selectors, [".after"]);
    }

    #[test]
    fn escaped_punctuation_survives_balanced_and_nested_selectors() {
        let sheet = parse(
            r".outer { &.x\;y { color:red } } :is(.a\), .b) { width: 2px } .x\{y { height: 4px }",
        );
        assert_eq!(sheet.rules.len(), 3);
        assert_eq!(sheet.rules[0].selectors, [r".outer.x\;y"]);
        assert_eq!(sheet.rules[1].selectors, [r":is(.a\), .b)"]);
        assert_eq!(sheet.rules[2].selectors, [r".x\{y"]);
    }

    #[test]
    fn empty_parse_has_no_rules() {
        let sheet = parse("");
        assert_eq!(sheet.rules.len(), 0);
    }

    #[test]
    fn extracts_property_rules() {
        let sheet = parse(
            "@property --x { syntax: \"<length>\"; inherits: true; initial-value: 0px; } \
             @property --y { syntax: '*'; inherits: false; } \
             div { color: red }",
        );
        assert_eq!(sheet.property_rules.len(), 2);
        let x = &sheet.property_rules[0];
        assert_eq!(x.name, "--x");
        assert_eq!(x.syntax, "<length>");
        assert!(x.inherits);
        assert_eq!(x.initial_value.as_deref(), Some("0px"));
        let y = &sheet.property_rules[1];
        assert_eq!(y.name, "--y");
        assert_eq!(y.syntax, "*");
        assert!(!y.inherits);
        assert_eq!(y.initial_value, None);
        // The non-at-rule still parses.
        assert_eq!(sheet.rules.len(), 1);
    }

    #[test]
    fn extracts_namespace_rules() {
        let sheet = parse(
            "@namespace url(http://www.w3.org/1999/xhtml); \
             @namespace svg url(http://www.w3.org/2000/svg); \
             svg|rect { fill: red }",
        );
        assert_eq!(sheet.namespace_rules.len(), 2);
        assert_eq!(sheet.namespace_rules[0].prefix, "");
        assert_eq!(sheet.namespace_rules[0].uri, "http://www.w3.org/1999/xhtml");
        assert_eq!(sheet.namespace_rules[1].prefix, "svg");
        assert_eq!(sheet.namespace_rules[1].uri, "http://www.w3.org/2000/svg");
    }

    #[test]
    fn semicolon_invalidates_the_following_qualified_rule() {
        let sheet = parse("div {width:10px}; div {width:20px} span {height:4px}");
        assert_eq!(sheet.rules.len(), 2);
        assert_eq!(sheet.rules[1].selectors, vec!["span"]);
    }

    #[test]
    fn parses_multiple_rules() {
        let sheet = parse("h1 { color: red; font-size: 32px } p { color: #00f }");
        assert_eq!(sheet.rules.len(), 2);
        assert_eq!(sheet.rules[0].selectors, vec!["h1"]);
        assert_eq!(
            sheet.rules[0].declarations,
            vec![
                ("color".to_string(), "red".to_string()),
                ("font-size".to_string(), "32px".to_string())
            ]
        );
        assert_eq!(sheet.rules[1].selectors, vec!["p"]);
        assert_eq!(
            sheet.rules[1].declarations,
            vec![("color".to_string(), "#00f".to_string())]
        );
    }

    #[test]
    fn parses_grouped_selectors() {
        let sheet = parse("h1, h2 , .note { color: blue; }");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors, vec!["h1", "h2", ".note"]);
    }

    #[test]
    fn strips_comments() {
        let sheet = parse("/* a comment */ p /* mid */ { color: /* x */ red; } /* trailing */");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors, vec!["p"]);
        assert_eq!(
            sheet.rules[0].declarations,
            vec![("color".to_string(), "red".to_string())]
        );
    }

    #[test]
    fn media_at_rule_surfaces_tagged_rules() {
        let sheet = parse(
            "p { color: red } @media (max-width: 600px) { p { color: green } } h1 { color: blue }",
        );
        // All three rules surface now; the nested one carries its media query.
        assert_eq!(sheet.rules.len(), 3);
        assert_eq!(sheet.rules[0].selectors, vec!["p"]);
        assert_eq!(sheet.rules[0].media, None);
        assert_eq!(sheet.rules[1].selectors, vec!["p"]);
        assert_eq!(sheet.rules[1].media.as_deref(), Some("(max-width: 600px)"));
        assert_eq!(
            sheet.rules[1].declarations,
            vec![("color".to_string(), "green".to_string())]
        );
        assert_eq!(sheet.rules[2].selectors, vec!["h1"]);
        assert_eq!(sheet.rules[2].media, None);
    }

    #[test]
    fn layer_block_surfaces_inner_rules() {
        let sheet = parse("@layer utilities { .a { color: #f00 } }");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors, vec![".a"]);
        assert_eq!(sheet.rules[0].media, None);
        assert_eq!(
            sheet.rules[0].declarations,
            vec![("color".to_string(), "#f00".to_string())]
        );
    }

    #[test]
    fn bare_layer_statement_yields_no_rules() {
        let sheet = parse("@layer theme, base, components, utilities;");
        assert_eq!(sheet.rules.len(), 0);
    }

    #[test]
    fn nested_layer_then_media_surfaces_rule() {
        let sheet = parse("@layer base { @media (min-width: 640px) { .c { color: #0f0 } } }");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors, vec![".c"]);
        assert_eq!(sheet.rules[0].media.as_deref(), Some("(min-width: 640px)"));
    }

    #[test]
    fn media_min_width_tagged() {
        let sheet = parse("@media (min-width: 768px) { .b { color: #0f0 } }");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors, vec![".b"]);
        assert_eq!(sheet.rules[0].media.as_deref(), Some("(min-width: 768px)"));
    }

    #[test]
    fn container_at_rule_surfaces_tagged_rule() {
        let sheet = parse("@container (min-width: 400px) { .a { color: red } }");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors, vec![".a"]);
        assert_eq!(
            sheet.rules[0].container.as_deref(),
            Some("(min-width: 400px)")
        );
        assert_eq!(sheet.rules[0].media, None);
        assert_eq!(
            sheet.rules[0].declarations,
            vec![("color".to_string(), "red".to_string())]
        );
    }

    #[test]
    fn named_container_preserves_name_and_condition() {
        let sheet = parse("@container sidebar (min-width: 400px) { .a { color: blue } }");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors, vec![".a"]);
        assert_eq!(
            sheet.rules[0].container.as_deref(),
            Some("sidebar (min-width: 400px)")
        );
    }

    #[test]
    fn container_nested_inside_media() {
        let sheet = parse(
            "@media (min-width: 640px) { @container (max-width: 700px) { .c { color: #0f0 } } }",
        );
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors, vec![".c"]);
        assert_eq!(sheet.rules[0].media.as_deref(), Some("(min-width: 640px)"));
        assert_eq!(
            sheet.rules[0].container.as_deref(),
            Some("(max-width: 700px)")
        );
    }

    #[test]
    fn container_nested_inside_rule_flattens() {
        let sheet = parse(".a { color: red; @container (min-width: 300px) { color: blue } }");
        assert_eq!(sheet.rules.len(), 2);
        assert_eq!(sheet.rules[0].selectors, vec![".a"]);
        assert_eq!(sheet.rules[0].container, None);
        assert_eq!(sheet.rules[1].selectors, vec![".a"]);
        assert_eq!(
            sheet.rules[1].container.as_deref(),
            Some("(min-width: 300px)")
        );
        assert_eq!(
            sheet.rules[1].declarations,
            vec![("color".to_string(), "blue".to_string())]
        );
    }

    #[test]
    fn unsupported_prefixed_declarations_gate_nested_and_top_level_rules() {
        let sheet = parse(
            r#"
        @supports ((-webkit-text-fill-color:transparent) and ((-webkit-background-clip:text) or (background-clip:text))) { .gradient {color:red} }
        .input { @supports (-unknown-x: on) {color:red} }
        @supports not (-unknown-x: on) { .fallback {color:green} }
        @supports (-unknown-x: on) or (display:grid) { .grid {display:grid} }
        @supports (-webkit-line-clamp:2) { .clamp {display:block} }
        "#,
        );
        let selectors: Vec<_> = sheet
            .rules
            .iter()
            .flat_map(|r| r.selectors.iter().map(String::as_str))
            .collect();
        assert_eq!(selectors, [".gradient", ".fallback", ".grid", ".clamp"]);
    }

    #[test]
    fn supports_block_surfaces_inner_rules() {
        let sheet = parse("@supports (display: grid) { .g { display: grid } }");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors, vec![".g"]);
    }

    #[test]
    fn skipped_block_at_rules_emit_nothing() {
        let sheet = parse(
            "@font-face { font-family: x; src: url('a.woff2') } \
             @keyframes spin { from { transform: rotate(0) } to { transform: rotate(360deg) } } \
             @property --p { syntax: '<color>'; inherits: false } \
             p { color: red }",
        );
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors, vec!["p"]);
    }

    #[test]
    fn stress_parens_relative_colors_and_strings_do_not_panic() {
        let css = "@layer utilities { \
            .x { color: rgb(from red r g b); background: var(--c, oklch(0.5 0.1 30)) } \
            .y::before { content: '{ ; not a brace }'; color: hsl(0 100% 50%) } \
            .z { background: url(\"data:image/svg+xml;base64,abc{}\") } \
            @media (min-width: 1024px) and (max-width: 1280px) { .w { width: calc(100% - 2rem) } } \
        }";
        let sheet = parse(css);
        // Should surface .x, .y::before, .z, and .w without panicking.
        assert!(sheet
            .rules
            .iter()
            .any(|r| r.selectors.iter().any(|s| s == ".x")));
        assert!(sheet
            .rules
            .iter()
            .any(|r| r.selectors.iter().any(|s| s == ".z")));
        assert!(sheet
            .rules
            .iter()
            .any(|r| r.selectors.iter().any(|s| s == ".w") && r.media.is_some()));
    }

    #[test]
    fn skips_at_rule_with_semicolon() {
        let sheet = parse("@import url(\"x.css\"); p { color: red }");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors, vec!["p"]);
    }

    #[test]
    fn parse_with_base_stamps_every_rule() {
        let sheet = parse_with_base(
            "a { color: red } @media (min-width: 1px) { b { color: blue } }",
            "https://example.com/css/app.css",
        );
        assert_eq!(sheet.rules.len(), 2);
        for r in sheet.rules.iter() {
            assert_eq!(
                r.base_url.as_deref(),
                Some("https://example.com/css/app.css")
            );
        }
        // Plain `parse` leaves the base unset.
        assert!(parse("a { color: red }").rules[0].base_url.is_none());
    }

    #[test]
    fn parses_inline_declarations() {
        let decls = parse_declarations("color: red; font-size: 20px ; font-weight:bold");
        assert_eq!(
            decls,
            vec![
                ("color".to_string(), "red".to_string()),
                ("font-size".to_string(), "20px".to_string()),
                ("font-weight".to_string(), "bold".to_string()),
            ]
        );
    }

    // --- @import extraction -----------------------------------------------------------------

    #[test]
    fn imports_stop_after_style_rules_and_close_at_eof() {
        assert_eq!(
            extract_imports("@layer base; @import 'x'; a{} @import 'y';"),
            ["x"]
        );
        assert_eq!(extract_imports("@import \"x"), ["x"]);
        assert_eq!(extract_imports("@import 'x'"), ["x"]);
        assert_eq!(extract_imports("1invalid{} @import 'x';"), ["x"]);
    }

    #[test]
    fn url_path_brackets_do_not_consume_subsequent_declarations() {
        let sheet = parse("a { background: url([); color: green } b { color: red }");
        assert_eq!(sheet.rules.len(), 2);
        assert_eq!(sheet.rules[0].declarations[1].0, "color");
        let sheet = parse(r#"p { background: url(}{""{)}); color: green }"#);
        assert_eq!(sheet.rules[0].declarations[1].0, "color");
    }

    #[test]
    fn escaped_newlines_do_not_end_strings_or_expose_comments() {
        for escape in ["\\\r\n", "\\00000a\n", "\\a\r\n", "\\a\r", "\\A\n"] {
            let value = format!("\"text{escape}/*kept*/; tail\"");
            let sheet = parse(&format!("p {{ content: {value}; color: green }}"));
            assert_eq!(
                sheet.rules[0].declarations,
                [("content".into(), value), ("color".into(), "green".into())]
            );
        }
    }

    #[test]
    fn malformed_string_recovers_after_the_next_declaration_separator() {
        let sheet = parse("p { font-family: test'foo;\ncolor: red; background: green }");
        assert_eq!(sheet.rules[0].declarations.last().unwrap().0, "background");
        assert!(!sheet.rules[0]
            .declarations
            .iter()
            .any(|(p, _)| p == "color"));
        let sheet = parse("broken; } body { color: red } p { color: green }");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors, ["p"]);
    }

    #[test]
    fn ignores_mismatched_block_terminators() {
        let sheet = parse("div { [(]) } .bad { color: red } ] } @foo ] } ) ; .ok { color: green }");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors, [".ok"]);
    }

    #[test]
    fn unexpected_eof_closes_functions_and_import_urls() {
        assert_eq!(extract_imports("@import url(sheet.css"), ["sheet.css"]);
        assert_eq!(
            parse("p{color:rgb(0,128,0").rules[0].declarations[0].1,
            "rgb(0,128,0)"
        );
        assert_eq!(
            parse("p{background:url('img.png").rules[0].declarations[0].1,
            "url('img.png')"
        );
        assert_eq!(
            strip_comments("url(file/*name) /*test*/"),
            "url(file/*name) "
        );
    }

    #[test]
    fn declaration_escapes_are_resolved_outside_strings() {
        let d = parse_declarations(
            r#"\63 \6f l\6f r:\67 r\65 en; content: "\65"; background: \75 rl(x\20 y)"#,
        );
        assert_eq!(d[0], ("color".into(), "green".into()));
        assert_eq!(d[1].1, r#""\65""#);
        assert_eq!(d[2].1, r"url(x\20 y)");
    }

    #[test]
    fn css_rule_recovery_and_html_comment_markers() {
        let sheet = parse(
            "<!-- --> @ import 'a'; p{color:red} --> p,,a{color:red} <!-- p {color:green} -->",
        );
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].declarations[0].1, "green");
    }

    #[test]
    fn imports_keep_media_lists_after_urls_and_modifiers() {
        assert_eq!(
            stylesheet_imports(
                r#"@import URL("a)b.css") layer(theme) supports(display:grid) screen, print;
            @import 'b.css' layer (prefers-color-scheme: dark);
            @import url(c.css);"#
            ),
            vec![
                ("a)b.css".into(), Some("screen, print".into())),
                ("b.css".into(), Some("(prefers-color-scheme: dark)".into())),
                ("c.css".into(), None),
            ]
        );
    }

    #[test]
    fn extract_imports_manifest_forms() {
        assert_eq!(extract_imports("@/**/IMPORT 'upper.css';"), ["upper.css"]);
        assert_eq!(extract_imports("@ImPoRt 'mixed.css';"), ["mixed.css"]);
        let css = r#"
            @import "tokens.css";
            @import 'icons.css';
            @import url("carbon.css");
            @import url('../components/tooltip/tooltip.css');
            @import url(../../src/vue/components/feature/feature.css);
            @import "print.css" print;
            @import "responsive.css" screen and (min-width: 600px);
            .a { color: red }
        "#;
        let imports = extract_imports(css);
        assert_eq!(
            imports,
            vec![
                "tokens.css".to_string(),
                "icons.css".to_string(),
                "carbon.css".to_string(),
                "../components/tooltip/tooltip.css".to_string(),
                "../../src/vue/components/feature/feature.css".to_string(),
                "print.css".to_string(),
                "responsive.css".to_string(),
            ]
        );
    }

    #[test]
    fn extract_imports_ignores_nested_imports() {
        // An `@import` inside a block is not a real top-level import and must be ignored.
        let css = "@import \"top.css\"; @media screen { @import \"inner.css\"; } .a {}";
        assert_eq!(extract_imports(css), vec!["top.css".to_string()]);
    }

    #[test]
    fn extract_imports_none_when_absent() {
        assert!(extract_imports("p { color: red } .a { color: blue }").is_empty());
    }

    // --- CSS nesting ------------------------------------------------------------------------

    #[test]
    fn nesting_amp_pseudo() {
        let sheet = parse(".a { color: red; &:hover { color: blue } }");
        assert_eq!(sheet.rules.len(), 2);
        assert_eq!(sheet.rules[0].selectors, vec![".a"]);
        assert_eq!(
            sheet.rules[0].declarations,
            vec![("color".to_string(), "red".to_string())]
        );
        assert_eq!(sheet.rules[1].selectors, vec![".a:hover"]);
        assert_eq!(
            sheet.rules[1].declarations,
            vec![("color".to_string(), "blue".to_string())]
        );
    }

    #[test]
    fn nesting_bare_descendant() {
        let sheet = parse(".a { .b { color: green } }");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors, vec![".a .b"]);
        assert_eq!(
            sheet.rules[0].declarations,
            vec![("color".to_string(), "green".to_string())]
        );
    }

    #[test]
    fn nesting_comma_expansion() {
        let sheet = parse(".a, .b { & .c { color: red } }");
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].selectors, vec![":is(.a, .b) .c"]);
    }

    #[test]
    fn nesting_recursive() {
        let sheet = parse(".a { color: red; & .b { color: green; &:hover { color: blue } } }");
        // .a {color:red}, .a .b {color:green}, .a .b:hover {color:blue}
        assert_eq!(sheet.rules.len(), 3);
        assert_eq!(sheet.rules[0].selectors, vec![".a"]);
        assert_eq!(sheet.rules[1].selectors, vec![".a .b"]);
        assert_eq!(sheet.rules[2].selectors, vec![".a .b:hover"]);
    }

    #[test]
    fn nesting_media_inside_rule_flattens() {
        let sheet = parse(".a { color: red; @media (min-width: 600px) { color: blue } }");
        assert_eq!(sheet.rules.len(), 2);
        assert_eq!(sheet.rules[0].selectors, vec![".a"]);
        assert_eq!(sheet.rules[0].media, None);
        assert_eq!(sheet.rules[1].selectors, vec![".a"]);
        assert_eq!(sheet.rules[1].media.as_deref(), Some("(min-width: 600px)"));
        assert_eq!(
            sheet.rules[1].declarations,
            vec![("color".to_string(), "blue".to_string())]
        );
    }

    #[test]
    fn non_nested_sheet_unchanged() {
        // Flat CSS must behave identically to before.
        let sheet = parse("h1 { color: red; font-size: 32px } p, .note { color: #00f }");
        assert_eq!(sheet.rules.len(), 2);
        assert_eq!(sheet.rules[0].selectors, vec!["h1"]);
        assert_eq!(
            sheet.rules[0].declarations,
            vec![
                ("color".to_string(), "red".to_string()),
                ("font-size".to_string(), "32px".to_string())
            ]
        );
        assert_eq!(sheet.rules[1].selectors, vec!["p", ".note"]);
    }

    #[test]
    fn malformed_input_does_not_panic() {
        let _ = parse("p { color: red");
        let _ = parse("}}} @media {{{ ");
        let _ = parse("/* unterminated");
        let _ = parse("{ no selector }");
        let _ = parse("@font-face");
    }
}
