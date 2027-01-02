//! Generated counters and quotes follow box order, including the originating element's
//! ::before and ::after children. A reset lasts through following siblings.
use crate::ComputedStyle;
use std::collections::HashMap;

pub(crate) fn operations(value: &str, default: i32) -> Option<Vec<(String, i32)>> {
    let mut tokens = value.split_ascii_whitespace().peekable();
    let mut out = vec![];
    while let Some(token) = tokens.next() {
        let name = crate::selector::custom_ident(token)?;
        if name.eq_ignore_ascii_case("none") {
            return None;
        }
        let amount = if let Some(n) = tokens.peek().and_then(|s| s.parse().ok()) {
            tokens.next();
            n
        } else {
            default
        };
        out.push((name, amount));
    }
    (!out.is_empty()).then_some(out)
}

/// Split adjacent strings and functions, respecting quoted separators.
pub(crate) fn content_items(mut rest: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        rest = rest.trim_start();
        if rest.is_empty() {
            return None;
        }
        let mut quote = None;
        let mut escaped = false;
        let mut depth = 0usize;
        let mut end = rest.len();
        for (i, c) in rest.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' {
                escaped = true;
                continue;
            }
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                    if depth == 0 {
                        end = i + 1;
                        break;
                    }
                }
            } else if matches!(c, '\'' | '"') {
                quote = Some(c)
            } else if c == '(' {
                depth += 1
            } else if c == ')' {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    end = i + 1;
                    break;
                }
            } else if c.is_ascii_whitespace() && depth == 0 {
                end = i;
                break;
            }
        }
        let token = &rest[..end];
        rest = &rest[end..];
        Some(token)
    })
}

/// Resolve attr() on each token while the originating element is known.
/// Quoted "attr(...)" remains literal, and separate functions keep their
/// boundaries for the later document-order counter and quote pass.
pub(crate) fn resolve_attrs(style: &mut ComputedStyle, el: &dom::ElementData) {
    let Some(raw) = style.extra_properties.get("content") else {
        return;
    };
    if !raw.contains('(') {
        return;
    }
    let mut changed = false;
    let values: Vec<_> = content_items(raw)
        .map(|token| {
            if token
                .get(..5)
                .is_some_and(|name| name.eq_ignore_ascii_case("attr("))
            {
                changed = true;
                crate::serialize::serialize_css_string(&crate::resolve_content_attr(token, el))
            } else {
                token.to_owned()
            }
        })
        .collect();
    if changed {
        let tokens = values.join(" ");
        style.content = crate::parse_content(&tokens);
        style.extra_properties.insert("content".into(), tokens);
    }
}

pub(crate) fn valid_content(value: &str) -> bool {
    if !value.contains("counter(") && !value.contains("counters(") {
        return true;
    }
    content_items(value).all(|token| {
        let Some((fun, body)) = token.split_once('(') else {
            return true;
        };
        let n = match fun {
            "counter" => 1,
            "counters" => 2,
            _ => return true,
        };
        let Some(body) = body.strip_suffix(')') else {
            return false;
        };
        let args = crate::serialize::split_top_level_commas(body);
        (n..=n + 1).contains(&args.len())
            && crate::selector::custom_ident(args[0].trim()).is_some()
            && (n == 1 || args[1].trim().starts_with(['\'', '"']))
            && args.get(n).is_none_or(|kind| {
                let kind = kind.trim();
                kind.starts_with("symbols(")
                    || (!kind.eq_ignore_ascii_case("none")
                        && crate::selector::custom_ident(kind).is_some())
            })
    })
}

/// Each level supplies an opening and closing string. Levels beyond the
/// supplied pairs reuse the last, even when one or both strings are empty.
pub(crate) fn quote_pairs(raw: &str) -> Option<Vec<(String, String)>> {
    match raw {
        "none" => return Some(Vec::new()),
        "auto" => return Some(vec![("“".into(), "”".into()), ("‘".into(), "’".into())]),
        _ => {}
    }
    let mut tokens = content_items(raw);
    let mut pairs = Vec::new();
    let string = |t: &str| {
        let quote = t.chars().next()?;
        if !matches!(quote, '\'' | '"') || t.len() < 2 || !t.ends_with(quote) {
            return None;
        }
        crate::parse_content(t)
    };
    while let Some(open) = tokens.next() {
        pairs.push((string(open)?, string(tokens.next()?)?));
    }
    (!pairs.is_empty()).then_some(pairs)
}

#[derive(Clone, Default)]
struct GeneratedContent {
    counters: Vec<(String, i32)>,
    quote_depth: usize,
}

impl GeneratedContent {
    fn change(&mut self, name: String, n: i32, start: usize, reset: bool) {
        if reset {
            if let Some((_, value)) = self.counters[start..].iter_mut().find(|(k, _)| *k == name) {
                *value = n;
                return;
            }
        } else if let Some((_, value)) = self.counters.iter_mut().rev().find(|(k, _)| *k == name) {
            *value = value.saturating_add(n);
            return;
        }
        self.counters.push((name, n));
    }

    fn apply(&mut self, style: &ComputedStyle, start: usize) {
        let mut increment_item = style.is_list_item();
        for (key, default) in [("counter-reset", 0), ("counter-increment", 1)] {
            let Some(list) = style
                .extra_properties
                .get(key)
                .and_then(|s| operations(s, default))
            else {
                continue;
            };
            for (name, n) in list {
                if default == 1 && name == "list-item" {
                    increment_item = false;
                }
                self.change(name, n, start, default == 0);
            }
        }
        if increment_item {
            self.change("list-item".into(), 1, start, false);
        }
    }

    fn pseudo(&mut self, ps: Option<&mut ComputedStyle>, start: usize) {
        let Some(ps) = ps.filter(|p| !p.display_none) else {
            return;
        };
        self.apply(ps, start);
        let Some(raw) = ps.extra_properties.get("content") else {
            return;
        };
        // A quote's depth is document-wide, while the strings come from
        // the computed quotes property at the point of insertion.
        let quotes = raw.contains("quote").then(|| {
            quote_pairs(
                ps.extra_properties
                    .get("quotes")
                    .map_or("auto", String::as_str),
            )
            .unwrap_or_default()
        });
        let mut text = String::new();
        let mut images = Vec::new();
        for token in content_items(raw) {
            if token.starts_with(['\'', '"']) {
                text.push_str(&crate::parse_content(token).unwrap_or_default());
            } else if let Some(url) = crate::single_content_url(token) {
                images.push((text.len(), url));
            } else if token == "/" {
                break; // The rest is alternative text.
            } else if matches!(
                token,
                "open-quote" | "close-quote" | "no-open-quote" | "no-close-quote"
            ) {
                let opening = token.ends_with("open-quote");
                if !opening {
                    if self.quote_depth == 0 {
                        continue;
                    }
                    self.quote_depth -= 1;
                }
                if !token.starts_with("no-") {
                    if let Some((open, close)) = quotes
                        .as_ref()
                        .and_then(|pairs| pairs.get(self.quote_depth).or_else(|| pairs.last()))
                    {
                        text.push_str(if opening { open } else { close });
                    }
                }
                if opening {
                    self.quote_depth += 1;
                }
            } else {
                let Some((fun, args)) = token.strip_suffix(')').and_then(|s| s.split_once('('))
                else {
                    return;
                };
                let args = crate::serialize::split_top_level_commas(args);
                let Some(name) = args
                    .first()
                    .and_then(|s| crate::selector::custom_ident(s.trim()))
                else {
                    return;
                };
                if !self.counters.iter().any(|(k, _)| *k == name) {
                    self.counters.push((name.clone(), 0));
                }
                let mut values = self
                    .counters
                    .iter()
                    .filter(|(k, _)| *k == name)
                    .map(|(_, n)| *n);
                match fun {
                    "counter" if args.len() <= 2 => {
                        text.push_str(&format_value(values.next_back().unwrap_or(0), args.get(1)))
                    }
                    "counters" if (2..=3).contains(&args.len()) => {
                        let sep = crate::parse_content(&args[1]).unwrap_or_default();
                        text.push_str(
                            &values
                                .map(|v| format_value(v, args.get(2)))
                                .collect::<Vec<_>>()
                                .join(&sep),
                        );
                    }
                    _ => return,
                }
            }
        }
        ps.content = Some(text);
        ps.generated_images = images.into_boxed_slice();
    }

    fn visit(
        &mut self,
        doc: &dom::Document,
        styles: &mut HashMap<dom::NodeId, ComputedStyle>,
        id: dom::NodeId,
        start: usize,
    ) {
        let node = doc.get(id);
        let child_start = if let dom::NodeData::Element(el) = &node.data {
            let Some(s) = styles.get_mut(&id).filter(|s| !s.display_none) else {
                return;
            };
            self.apply(s, start);
            let child_start = self.counters.len();
            // An HTML list establishes a fresh scope for its list-item
            // children, unless the author has supplied that reset.
            if matches!(el.tag.as_str(), "ol" | "ul" | "menu")
                && !s
                    .extra_properties
                    .get("counter-reset")
                    .is_some_and(|v| v.split_ascii_whitespace().any(|k| k == "list-item"))
            {
                let first = el
                    .attrs
                    .get("start")
                    .and_then(|s| s.parse::<i32>().ok())
                    .unwrap_or(1);
                self.counters
                    .push(("list-item".into(), first.saturating_sub(1)));
            }
            if let Some(buttons) = &mut s.scroll_buttons {
                for button in buttons.iter_mut() {
                    self.pseudo(button.as_deref_mut(), child_start);
                }
            }
            // Resolve the alternate style from the same counter snapshot.
            // Only one marker exists in the generated tree.
            if s.current_marker.is_some() {
                self.clone()
                    .pseudo(s.current_marker.as_deref_mut(), child_start);
            }
            self.pseudo(s.scroll_marker.as_deref_mut(), child_start);
            self.pseudo(s.before.as_deref_mut(), child_start);
            child_start
        } else {
            self.counters.len()
        };
        for &child in &node.children {
            if child.0 < doc.len() {
                self.visit(doc, styles, child, child_start);
            }
        }
        if let Some(s) = styles.get_mut(&id) {
            self.pseudo(s.after.as_deref_mut(), child_start);
        }
        self.counters.truncate(child_start);
    }
}

impl ComputedStyle {
    /// Column count is known only after fragmentation. Resolve markers in
    /// fragment order, sharing the originating element's counter scope.
    pub fn column_marker_styles(
        &self,
        count: usize,
        selected: usize,
    ) -> impl Iterator<Item = (usize, ComputedStyle)> + '_ {
        let mut state = GeneratedContent::default();
        state.apply(self, 0);
        let start = state.counters.len();
        (0..count).filter_map(move |index| {
            let markers = self.column_markers.as_deref()?;
            let mut marker = markers[usize::from(index == selected)]
                .as_deref()
                .or(markers[0].as_deref())?
                .clone();
            state.pseudo(Some(&mut marker), start);
            Some((index, marker))
        })
    }
}

fn format_value(mut value: i32, kind: Option<&String>) -> String {
    match kind.map(|s| s.trim()).unwrap_or("decimal") {
        "decimal-leading-zero" if (-9..=9).contains(&value) => {
            format!("{}0{}", if value < 0 { "-" } else { "" }, value.abs())
        }
        k @ ("lower-alpha" | "lower-latin" | "upper-alpha" | "upper-latin") if value > 0 => {
            let mut text = String::new();
            let base = if k.starts_with("upper") { b'A' } else { b'a' };
            while value > 0 {
                value -= 1;
                text.insert(0, (base + (value % 26) as u8) as char);
                value /= 26;
            }
            text
        }
        "lower-greek" if value > 0 => {
            let mut text = String::new();
            while value > 0 {
                value -= 1;
                let letter = "αβγδεζηθικλμνξοπρστυφχψω"
                    .chars()
                    .nth((value % 24) as usize)
                    .unwrap();
                text.insert(0, letter);
                value /= 24;
            }
            text
        }
        kind @ ("armenian" | "upper-armenian" | "lower-armenian")
            if (1..=9999).contains(&value) =>
        {
            let base = if kind == "lower-armenian" {
                0x561
            } else {
                0x531
            };
            let mut text = String::new();
            for group in (0..4).rev() {
                let digit = (value as u32 / 10u32.pow(group)) % 10;
                if digit > 0 {
                    text.push(char::from_u32(base + group * 9 + digit - 1).unwrap());
                }
            }
            text
        }
        "georgian" if (1..=19999).contains(&value) => {
            let mut text = String::new();
            for (weight, digits) in [
                (10000, "ჵ"),
                (1000, "ჩცძწჭხჴჯჰ"),
                (100, "რსტჳფქღყშ"),
                (10, "იკლმნჲოპჟ"),
                (1, "აბგდევზჱთ"),
            ] {
                let digit = value / weight;
                if digit > 0 {
                    text.push(digits.chars().nth((digit - 1) as usize).unwrap());
                }
                value %= weight;
            }
            text
        }
        "disc" => "•".into(),
        "circle" => "◦".into(),
        "square" => "▪".into(),
        k @ ("upper-roman" | "lower-roman") if (1..=3999).contains(&value) => {
            let mut text = String::new();
            for (weight, glyph) in [
                (1000, "M"),
                (900, "CM"),
                (500, "D"),
                (400, "CD"),
                (100, "C"),
                (90, "XC"),
                (50, "L"),
                (40, "XL"),
                (10, "X"),
                (9, "IX"),
                (5, "V"),
                (4, "IV"),
                (1, "I"),
            ] {
                while value >= weight {
                    text.push_str(glyph);
                    value -= weight;
                }
            }
            if k == "lower-roman" {
                text.make_ascii_lowercase();
            }
            text
        }

        _ => value.to_string(),
    }
}

pub(crate) fn resolve(doc: &dom::Document, styles: &mut HashMap<dom::NodeId, ComputedStyle>) {
    if styles.values().any(|s| {
        s.before.is_some()
            || s.after.is_some()
            || s.scroll_buttons.is_some()
            || s.scroll_marker.is_some()
            || s.current_marker.is_some()
    }) {
        GeneratedContent::default().visit(doc, styles, doc.root(), 0);
    }
}

#[test]
fn counters_follow_siblings_and_generated_children() {
    let doc = html::parse("<main><div><i></i></div><div hidden></div><div></div></main>");
    let styles = crate::cascade(
        &doc,
        &[css::parse(
            r#"main {counter-reset: n} div {counter-increment:n} [hidden]{display:none} div:before {content:counter(n) "-"} i {counter-reset:n 4} i:after {content:counters(n, ".")} main:after {content:counter(n, upper-alpha)}"#,
        )],
    );
    let mut texts: Vec<_> = styles
        .values()
        .flat_map(|s| [s.before.as_ref(), s.after.as_ref()])
        .flatten()
        .filter_map(|p| p.content.as_deref())
        .filter(|s| !s.is_empty())
        .collect();
    texts.sort();
    assert_eq!(texts, ["1-", "1.4", "2-", "B"]);
}

#[test]
fn invalid_counter_style_does_not_replace_previous_content() {
    let doc = html::parse("<div></div>");
    let styles = crate::cascade(
        &doc,
        &[css::parse(
            r#"div:before {content:"kept";content: counter(x, none) "ignored"}"#,
        )],
    );
    assert!(styles.values().any(|s| s
        .before
        .as_ref()
        .is_some_and(|ps| ps.content.as_deref() == Some("kept"))));
}

#[cfg(test)]
mod generated_tests {
    use super::*;

    fn generated(doc: &dom::Document, sheet: &str) -> Vec<String> {
        let styles = crate::cascade(doc, &[css::parse(sheet)]);
        (0..doc.len())
            .filter_map(|idx| styles.get(&dom::NodeId(idx)))
            .flat_map(|s| [s.before.as_ref(), s.after.as_ref()])
            .flatten()
            .filter_map(|s| s.content.clone())
            .collect()
    }

    #[test]
    fn quote_depth_tracks_hidden_quotes_and_uses_current_pairs() {
        let doc = html::parse("<div><span></span><i></i></div>");
        let css = r#"div {quotes: "[" "]" "<" ">"}
        span:before {content: close-quote open-quote no-open-quote}
        span:after {content: open-quote "x" no-close-quote}
        i:before {quotes: none; content:close-quote}
        i:after {quotes:"{" "}";content:close-quote close-quote}"#;
        assert_eq!(generated(&doc, css), ["[", "<x", "", "}"]);
    }

    #[test]
    fn explicit_counter_increment_overrides_automatic_list_item_step() {
        let doc = html::parse("<ol><li></li><li class='jump'></li><li></li></ol>");
        let css = r#"ol {counter-reset:list-item -3;list-style:none} li:before{content:counter(list-item) ". "}
        .jump{counter-increment:list-item 4}"#;
        assert_eq!(generated(&doc, css), ["-2. ", "2. ", "3. "]);
    }

    #[test]
    fn counter_alphabets_follow_their_own_ranges() {
        for (kind, num, want) in [
            ("lower-greek", 24, "ω"),
            ("lower-greek", 25, "αα"),
            ("armenian", 9999, "ՔՋՂԹ"),
            ("armenian", 10000, "10000"),
            ("georgian", 19999, "ჵჰშჟთ"),
            ("georgian", 20000, "20000"),
        ] {
            assert_eq!(format_value(num, Some(&kind.to_string())), want);
        }
    }

    #[test]
    fn mixed_attribute_tokens_resolve_without_reinterpreting_literals() {
        let doc = html::parse("<p title='A' data-label='B'></p>");
        let sheet = r#"p:before {content:attr(title) ":" attr(data-label)} p:after {content:"attr(title)"}"#;
        assert_eq!(generated(&doc, sheet), ["A:B", "attr(title)"]);
    }

    #[test]
    fn metadata_and_inherited_generated_content_use_origin_attributes() {
        let doc = html::parse(
            "<html><head><meta content='ok'></head><body><p title='label'></p></body></html>",
        );
        let css = r#"head, meta{display:block} meta:before{content:attr(content)}
        p {content:'hello'} p:before {content:inherit} p:after {content:attr(Title)}"#;
        assert_eq!(generated(&doc, css), ["ok", "hello", "label"]);
        let xml =
            html::parse_xml("<p xmlns='http://www.w3.org/1999/xhtml' title='case-sensitive'/>");
        assert_eq!(generated(&xml, css), ["hello", ""]);
    }

    #[test]
    fn image_offsets_follow_resolved_counter_and_attribute_text() {
        let doc = html::parse("<div title='α'></div>");
        let styles = crate::cascade(
            &doc,
            &[css::parse(
                r#"div:before {counter-increment:s;content:counter(s) url(a.png) attr(title) url(b.png) "!"}"#,
            )],
        );
        let ps = styles.values().find_map(|s| s.before.as_deref()).unwrap();
        assert_eq!(ps.content.as_deref(), Some("1α!"));
        assert_eq!(
            &*ps.generated_images,
            &[(1, "a.png".into()), (3, "b.png".into())]
        );
    }

    #[test]
    fn list_style_shorthand_resets_position_and_disambiguates_none() {
        let doc = html::parse("<ol><li></li><li></li></ol>");
        let styles = crate::cascade(
            &doc,
            &[css::parse(
                "ol{list-style:inside decimal url(cat.png)} li:first-child{list-style:none square}",
            )],
        );
        let items: Vec<_> = (0..doc.len())
            .filter_map(|idx| styles.get(&dom::NodeId(idx)))
            .filter(|s| s.is_list_item())
            .collect();
        assert_eq!(items[0].get_property("list-style-type"), "square");
        assert_eq!(items[0].get_property("list-style-position"), "outside");
        assert_eq!(items[1].get_property("list-style-position"), "inside");
        assert_eq!(items[0].list_style_image_url(), None);
        assert_eq!(items[1].list_style_image_url().as_deref(), Some("cat.png"));
    }
}
