//! Generated counters follow box order, including the originating element's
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
fn content_items(mut rest: &str) -> impl Iterator<Item = &str> {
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

#[derive(Default)]
struct Counters(Vec<(String, i32)>);

impl Counters {
    fn apply(&mut self, style: &ComputedStyle, start: usize) {
        for (key, default) in [("counter-reset", 0), ("counter-increment", 1)] {
            let Some(list) = style
                .extra_properties
                .get(key)
                .and_then(|s| operations(s, default))
            else {
                continue;
            };
            for (name, n) in list {
                if default == 0 {
                    if let Some((_, value)) = self.0[start..].iter_mut().find(|(k, _)| *k == name) {
                        *value = n;
                        continue;
                    }
                } else if let Some((_, value)) = self.0.iter_mut().rev().find(|(k, _)| *k == name) {
                    *value = value.saturating_add(n);
                    continue;
                }
                self.0.push((name, n));
            }
        }
    }

    fn pseudo(&mut self, ps: Option<&mut ComputedStyle>, start: usize, el: &dom::ElementData) {
        let Some(ps) = ps.filter(|p| !p.display_none) else {
            return;
        };
        self.apply(ps, start);
        let Some(raw) = ps.extra_properties.get("content") else {
            return;
        };
        if !raw.contains("counter(") && !raw.contains("counters(") {
            return;
        }
        let mut text = String::new();
        for token in content_items(raw) {
            if token.starts_with(['\'', '"']) {
                text.push_str(&crate::parse_content(token).unwrap_or_default());
            } else if token.starts_with("attr(") {
                text.push_str(&crate::resolve_content_attr(token, el));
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
                if !self.0.iter().any(|(k, _)| *k == name) {
                    self.0.push((name.clone(), 0));
                }
                let mut values = self.0.iter().filter(|(k, _)| *k == name).map(|(_, n)| *n);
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
            let child_start = self.0.len();
            self.pseudo(s.before.as_deref_mut(), child_start, el);
            child_start
        } else {
            self.0.len()
        };
        for &child in &node.children {
            if child.0 < doc.len() {
                self.visit(doc, styles, child, child_start);
            }
        }
        if let dom::NodeData::Element(el) = &node.data {
            self.pseudo(
                styles.get_mut(&id).and_then(|s| s.after.as_deref_mut()),
                child_start,
                el,
            );
        }
        self.0.truncate(child_start);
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
    if styles
        .values()
        .any(|s| s.before.is_some() || s.after.is_some())
    {
        Counters::default().visit(doc, styles, doc.root(), 0);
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
