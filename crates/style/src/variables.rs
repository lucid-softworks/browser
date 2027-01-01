use crate::*;
use std::collections::HashMap;

pub(crate) fn update_custom_property(
    vars: &mut std::sync::Arc<HashMap<String, String>>,
    name: &str,
    value: Option<&String>,
) {
    if vars.get(name) == value {
        return;
    }
    let vars = std::sync::Arc::make_mut(vars);
    if let Some(value) = value {
        vars.insert(name.to_owned(), value.clone());
    } else {
        vars.remove(name);
    }
}

/// An explicit initial value masks inherited values. Registered properties
/// with an initial value are seeded after the declarations have cascaded.
pub(crate) fn set_custom_property(vars: &mut HashMap<String, String>, name: &str, value: &str) {
    if value.eq_ignore_ascii_case("initial") {
        vars.remove(name);
    } else {
        vars.insert(name.to_owned(), value.to_owned());
    }
}

/// Rebuild an element's custom-property (`--name`) environment by cascading its own matching
/// declarations. Used to give a pseudo-element the same `var()` environment as its originating
/// element (the cascade keeps the map internally and doesn't expose it on `ComputedStyle`).
pub(crate) fn element_vars(
    doc: &dom::Document,
    node_id: dom::NodeId,
    el: &dom::ElementData,
    index: &SelectorIndex,
) -> HashMap<String, String> {
    let mut entries: Vec<(u8, u32, usize, &[(String, String)])> = Vec::new();
    for entry in candidate_entries(index, el) {
        if entry.compiled.pseudo_element.is_some() {
            continue;
        }
        if !index.matches(doc, node_id, entry) {
            continue;
        }
        let origin = if entry.origin == 0 { 0 } else { 2 };
        entries.push((
            origin,
            entry.compiled.specificity,
            entry.order,
            index.rules[entry.order].declarations.as_slice(),
        ));
    }
    // Inline style vars too.
    let inline_decls: Vec<(String, String)> = el
        .attrs
        .get("style")
        .map(|s| css::parse_declarations(s))
        .unwrap_or_default();

    entries.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut vars = HashMap::new();
    for (prop, val) in entries
        .iter()
        .flat_map(|entry| entry.3)
        .chain(&inline_decls)
    {
        if prop.starts_with("--") {
            set_custom_property(&mut vars, prop, val);
        }
    }
    vars
}

mod conditional;

type Supports = fn(&str, &str) -> bool;
thread_local! {
    static SUPPORTS: std::cell::Cell<Option<Supports>> = const {std::cell::Cell::new(None)};
}
/// Use CSSOM's declaration grammar for supports() without a dependency on the script engine.
pub fn set_supports_declaration(check: Supports) {
    SUPPORTS.set(Some(check));
}

#[derive(Clone, Copy)]
pub(crate) struct Environment<'a> {
    vars: &'a HashMap<String, String>,
    parent: Option<&'a HashMap<String, String>>,
    element: Option<&'a dom::ElementData>,
    font_size: f32,
}

impl<'a> Environment<'a> {
    pub(crate) fn element(
        vars: &'a HashMap<String, String>,
        parent: &'a HashMap<String, String>,
        element: &'a dom::ElementData,
        font_size: f32,
    ) -> Self {
        Self {
            vars,
            parent: Some(parent),
            element: Some(element),
            font_size,
        }
    }
    pub(crate) fn custom(self, name: &'a str, value: &str) -> Option<String> {
        resolve_vars_depth(value, self, &mut vec![name], 0).ok()
    }

    pub(crate) fn declaration<'v>(self, prop: &str, value: &'v str) -> std::borrow::Cow<'v, str> {
        self.declaration_inner(prop, value, 0)
    }

    fn declaration_inner<'v>(
        self,
        prop: &str,
        value: &'v str,
        depth: usize,
    ) -> std::borrow::Cow<'v, str> {
        if depth >= VAR_MAX_DEPTH {
            return "".into();
        }
        if let Some(body) = value.strip_prefix("env(").and_then(|v| v.strip_suffix(')')) {
            let (name, fallback) = split_first_comma(body);
            if matches!(
                name.trim(),
                "safe-area-inset-top"
                    | "safe-area-inset-bottom"
                    | "safe-area-inset-left"
                    | "safe-area-inset-right"
            ) {
                return "0px".into();
            }
            return fallback.map_or("".into(), |v| {
                self.declaration_inner(prop, v.trim(), depth + 1)
            });
        }
        if let Some(body) = value
            .strip_prefix("attr(")
            .and_then(|v| v.strip_suffix(')'))
        {
            let (head, fallback) = split_first_comma(body);
            let mut fields = head.split_whitespace();
            if let (Some(key), Some(unit), None) = (fields.next(), fields.next(), fields.next()) {
                if let Some(n) = self
                    .element
                    .and_then(|e| e.attrs.get(key))
                    .and_then(|v| v.trim().parse::<f32>().ok())
                    .filter(|n| n.is_finite())
                {
                    return format!("{n}{}", if unit == "number" { "" } else { unit }).into();
                }
                return fallback.map_or("".into(), |v| {
                    self.declaration_inner(prop, v.trim(), depth + 1)
                });
            }
        }
        if !value.contains('(') || (!value.contains("var(") && !value.contains("if(")) {
            return std::borrow::Cow::Borrowed(value);
        }
        match resolve_vars_depth(value, self, &mut Vec::new(), 0) {
            Ok(value) => value.into(),
            Err(_) if prop == "color" => "unset".into(),
            Err(_) => "".into(),
        }
    }
}

pub fn resolve_declaration_value(
    prop: &str,
    value: &str,
    vars: &HashMap<String, String>,
) -> String {
    Environment {
        vars,
        parent: None,
        element: None,
        font_size: 16.,
    }
    .declaration(prop, value)
    .into_owned()
}

pub(crate) fn resolve_vars(value: &str, vars: &HashMap<String, String>) -> String {
    resolve_declaration_value("", value, vars)
}

const VAR_MAX_DEPTH: usize = 32;

fn ident(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii()
}

/// Keep the active variable stack across conditions and selected branches. Quoted
/// functions and non-selected branches must never introduce dependencies.
fn resolve_vars_depth<'a>(
    value: &str,
    env: Environment<'a>,
    active: &mut Vec<&'a str>,
    depth: usize,
) -> Result<String, usize> {
    if !value.contains("var(") && !value.contains("if(") {
        return Ok(value.to_owned());
    }
    if depth >= VAR_MAX_DEPTH {
        return Err(active.len());
    }
    let mut out = String::with_capacity(value.len());
    let mut chars = value.char_indices().peekable();
    let mut quote = None;
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            out.push(c);
            if let Some((_, next)) = chars.next() {
                out.push(next)
            }
            continue;
        }
        if let Some(q) = quote {
            if q == c {
                quote = None
            }
            out.push(c);
            continue;
        }
        if matches!(c, '"' | '\'') {
            quote = Some(c)
        }
        let rest = &value[i..];
        let conditional = rest.starts_with("if(");
        if (!conditional && !rest.starts_with("var(")) || value[..i].ends_with(ident) {
            out.push(c);
            continue;
        }
        let start = i + if conditional { 3 } else { 4 };
        let mut level = 0;
        let mut end = None;
        while let Some((j, ch)) = chars.next() {
            if ch == '\\' {
                chars.next();
                continue;
            }
            if let Some(q) = quote {
                if ch == q {
                    quote = None
                }
                continue;
            }
            match ch {
                '"' | '\'' => quote = Some(ch),
                '(' => level += 1,
                ')' => {
                    level -= 1;
                    if level == 0 {
                        end = Some(j);
                        break;
                    }
                }
                _ => {}
            }
        }
        let end = end.ok_or(active.len())?;
        let args = &value[start..end];
        let replacement = if conditional {
            conditional::choose(args, env, active, depth + 1)?
        } else {
            resolve_one_var(args, env, active, depth)?
        };
        if conditional && out.ends_with(ident) && replacement.starts_with(ident) {
            out.push_str("/**/")
        }
        out.push_str(&replacement);
        // Adjacent substitutions still represent distinct CSS tokens. Without
        // a separator, two signed percentages can parse as one subtraction.
        if value[end + 1..].starts_with("var(") {
            out.push(' ');
        }
    }
    Ok(out)
}

fn resolve_one_var<'a>(
    args: &str,
    env: Environment<'a>,
    active: &mut Vec<&'a str>,
    depth: usize,
) -> Result<String, usize> {
    let (name, fallback) = split_first_comma(args);
    if let Some((key, value)) = env.vars.get_key_value(name.trim()) {
        if let Some(start) = active.iter().position(|&k| k == key) {
            return Err(start);
        }
        active.push(key);
        let result = resolve_vars_depth(value, env, active, depth + 1);
        active.pop();
        match result {
            Ok(resolved) => return Ok(resolved),
            Err(start) if start < active.len() => return Err(start),
            Err(_) => {}
        }
    }
    let fallback = fallback.ok_or(active.len())?;
    resolve_vars_depth(fallback.trim(), env, active, depth + 1)
}

/// Split `s` at the first top-level comma (not inside nested parens). Returns `(before, after)`.
pub(crate) fn split_first_comma(s: &str) -> (&str, Option<&str>) {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    for (idx, &b) in bytes.iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b',' if depth == 0 => return (&s[..idx], Some(&s[idx + 1..])),
            _ => {}
        }
    }
    (s, None)
}
