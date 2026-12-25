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
        entries.push((origin, entry.compiled.specificity, entry.order, entry.decls));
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

/// A missing substitution invalidates the winning declaration at computed
/// value time. For color this means inheritance, even over a UA link rule.
pub(crate) fn resolve_declaration_value(
    prop: &str,
    value: &str,
    vars: &HashMap<String, String>,
) -> String {
    let resolved = resolve_vars(value, vars);
    if prop == "color" && resolved.trim().is_empty() && value.contains("var(") {
        "unset".into()
    } else {
        resolved
    }
}

/// Cyclic variables are invalid. Only a reference outside the cycle may use a fallback.
pub(crate) fn resolve_vars(value: &str, vars: &HashMap<String, String>) -> String {
    resolve_vars_depth(value, vars, &mut Vec::new(), 0).unwrap_or_default()
}

const VAR_MAX_DEPTH: usize = 32;

/// Errors identify the first active variable in a cycle, so a fallback inside
/// the cycle cannot disguise it. Other invalid values fail at the current level.
fn resolve_vars_depth<'a>(
    value: &str,
    vars: &'a HashMap<String, String>,
    active: &mut Vec<&'a str>,
    depth: usize,
) -> Result<String, usize> {
    if !value.contains("var(") {
        return Ok(value.to_string());
    }
    if depth >= VAR_MAX_DEPTH {
        return Err(active.len());
    }
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while i < chars.len() {
        // Detect `var(` at a token boundary.
        if chars[i] == 'v'
            && chars[i..].len() >= 4
            && chars[i + 1] == 'a'
            && chars[i + 2] == 'r'
            && chars[i + 3] == '('
        {
            // Find the matching close paren for this `var(`.
            let args_start = i + 4;
            let mut j = args_start;
            let mut pdepth = 1i32;
            while j < chars.len() && pdepth > 0 {
                match chars[j] {
                    '(' => pdepth += 1,
                    ')' => pdepth -= 1,
                    _ => {}
                }
                if pdepth == 0 {
                    break;
                }
                j += 1;
            }
            // chars[j] is the matching ')'.
            let args: String = chars[args_start..j].iter().collect();
            let replacement = resolve_one_var(&args, vars, active, depth)?;
            out.push_str(&replacement);
            i = j + 1; // skip past ')'
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    Ok(out)
}

fn resolve_one_var<'a>(
    args: &str,
    vars: &'a HashMap<String, String>,
    active: &mut Vec<&'a str>,
    depth: usize,
) -> Result<String, usize> {
    let (name, fallback) = split_first_comma(args);
    if let Some((key, value)) = vars.get_key_value(name.trim()) {
        if let Some(start) = active.iter().position(|&k| k == key) {
            return Err(start);
        }
        active.push(key);
        let result = resolve_vars_depth(value, vars, active, depth + 1);
        active.pop();
        match result {
            Ok(resolved) => return Ok(resolved),
            Err(start) if start < active.len() => return Err(start),
            Err(_) => {}
        }
    }
    let fallback = fallback.ok_or(active.len())?;
    resolve_vars_depth(fallback.trim(), vars, active, depth + 1)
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
