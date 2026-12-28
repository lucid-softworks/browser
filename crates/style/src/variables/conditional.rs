//! Inline if() is a substitution function. Parse branch boundaries first, then
//! substitute only the first matching branch, sharing var()'s recursion guard.
use super::*;

pub(super) fn choose<'a>(
    args: &str,
    env: Environment<'a>,
    active: &mut Vec<&'a str>,
    depth: usize,
) -> Result<String, usize> {
    let mut selected = None;
    let mut branches = css::split_top_level(args, ';');
    if branches.last().is_some_and(|s| s.trim().is_empty()) {
        branches.pop();
    }
    for branch in &branches {
        let colon = css::find_top_level(branch, ':').ok_or(active.len())?;
        let query = branch[..colon].trim();
        let value = branch[colon + 1..].trim_start();
        if query.is_empty() || query.starts_with('!') || css::find_top_level(value, '!').is_some() {
            return Err(active.len());
        }
        if selected.is_some() {
            continue;
        }
        if query.eq_ignore_ascii_case("else")
            || condition(query, env, active, depth, Mode::If) == Some(true)
        {
            selected = Some(value)
        }
    }
    resolve_vars_depth(selected.ok_or(active.len())?, env, active, depth)
}

#[derive(Clone, Copy)]
enum Mode {
    If,
    Style,
    Supports,
}

fn condition<'a>(
    s: &str,
    env: Environment<'a>,
    active: &mut Vec<&'a str>,
    depth: usize,
    mode: Mode,
) -> Option<bool> {
    if depth >= VAR_MAX_DEPTH {
        return None;
    }
    let s = s.trim();
    let tokens = tokenize_paren_aware(s);
    if let [op, operand] = tokens.as_slice() {
        if op.eq_ignore_ascii_case("not") {
            return condition(operand, env, active, depth + 1, mode).map(|v| !v);
        }
    }
    if tokens.len() >= 3 && matches!(tokens[1].as_str(), "and" | "or") {
        let op = &tokens[1];
        if tokens.len().is_multiple_of(2) || !tokens.iter().skip(1).step_by(2).all(|t| t == op) {
            return None;
        }
        let mut result = op == "and";
        for term in tokens.iter().step_by(2) {
            let matched = condition(term, env, active, depth + 1, mode)?;
            if op == "and" {
                result &= matched
            } else {
                result |= matched
            }
        }
        return Some(result);
    }
    if let Some(inner) = s.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
        return condition(inner, env, active, depth + 1, mode);
    }
    match mode {
        Mode::Style => return style_query(s, env, active, depth + 1),
        Mode::Supports => {
            if let Some(selector) = s
                .strip_prefix("selector(")
                .and_then(|v| v.strip_suffix(')'))
            {
                return Some(crate::selector::parse_selector_list(selector).is_some());
            }
            let (name, value) = s.split_once(':')?;
            return Some(SUPPORTS.get()?(name.trim(), value.trim()));
        }
        Mode::If => {}
    }
    let (name, inner) = s.strip_suffix(')')?.split_once('(')?;
    match name {
        "style" => condition(inner, env, active, depth + 1, Mode::Style),
        "supports" => condition(inner, env, active, depth + 1, Mode::Supports),
        "media" => Some(if inner.starts_with('(') {
            media_applies(Some(inner))
        } else {
            media_applies(Some(&format!("({inner})")))
        }),
        "var" => Some(
            resolve_one_var(inner, env, active, depth)
                .ok()?
                .trim()
                .eq_ignore_ascii_case("else"),
        ),
        _ => None,
    }
}

fn substitute<'a>(
    value: &str,
    env: Environment<'a>,
    active: &mut Vec<&'a str>,
    depth: usize,
) -> Option<String> {
    let value = resolve_vars_depth(value, env, active, depth).ok()?;
    let Some(attr) = value
        .trim()
        .strip_prefix("attr(")
        .and_then(|v| v.strip_suffix(')'))
    else {
        return Some(value);
    };
    let mut parts = attr.split_whitespace();
    let text = env.element?.attrs.get(parts.next()?)?;
    match parts.next() {
        None => Some(format!(
            "\"{}\"",
            text.replace('\\', "\\\\").replace('"', "\\\"")
        )),
        Some("type(*)") => Some(text.clone()),
        Some("type(<length>)") if parse_length_fs(text, env.font_size).is_some() => {
            Some(text.clone())
        }
        _ => None,
    }
}

fn style_query<'a>(
    query: &str,
    env: Environment<'a>,
    active: &mut Vec<&'a str>,
    depth: usize,
) -> Option<bool> {
    let colon = css::find_top_level(query, ':');
    if let (None, Some((left, op, right))) = (colon, split_comparison(query)) {
        let mut operand = |s: &str| {
            let v = if s.starts_with("--") {
                let value = resolve_one_var(s, env, active, depth).ok()?;
                substitute(&value, env, active, depth)?
            } else {
                substitute(s, env, active, depth)?
            };
            quantity(v.trim(), env.font_size)
        };
        let a = operand(left)?;
        if let Some((mid, next, end)) = split_comparison(right) {
            let b = operand(mid)?;
            return Some(compare(a, op, b) && compare(b, next, operand(end)?));
        }
        return Some(compare(a, op, operand(right)?));
    }
    let name = query[..colon.unwrap_or(query.len())].trim();
    if !name.starts_with("--") || !name.chars().all(ident) {
        return None;
    }
    let actual = resolve_one_var(name, env, active, depth).ok();
    let Some(i) = colon else {
        return Some(actual.is_some());
    };
    let expected = substitute(query[i + 1..].trim(), env, active, depth)?;
    REGISTERED_PROPERTIES.with(|r| {
        let rules = r.borrow();
        let rule = rules.iter().find(|r| r.name == name);
        let initial = rule.and_then(|r| r.initial_value.as_deref());
        let inherited = env
            .parent
            .and_then(|p| p.get(name))
            .map(String::as_str)
            .or(initial);
        let wide = |v: &str| match v {
            "initial" => initial,
            "inherit" => inherited,
            "unset" if rule.is_some_and(|r| !r.inherits) => initial,
            "unset" => inherited,
            _ => None,
        };
        let actual = actual.as_deref().map(str::trim);
        let actual = match actual {
            Some(v @ ("initial" | "inherit" | "unset")) => wide(v),
            v => v,
        };
        let expected = match expected.trim() {
            "revert" | "revert-layer" => return Some(false),
            v @ ("initial" | "inherit" | "unset") => wide(v),
            v => Some(v),
        };
        let (Some(a), Some(b)) = (actual, expected) else {
            return Some(actual == expected);
        };
        let a = substitute(a, env, active, depth)?;
        Some(match rule.map(|r| r.syntax.as_str()) {
            Some("<color>") => {
                parse_rgba_ctx(&a, (0, 0, 0), (0, 0, 0))?
                    == parse_rgba_ctx(b, (0, 0, 0), (0, 0, 0))?
            }
            Some(
                kind @ ("<number>" | "<length>" | "<percentage>" | "<angle>" | "<time>"
                | "<resolution>"),
            ) => {
                let x = quantity(&a, env.font_size)?;
                let y = quantity(b, env.font_size)?;
                x.0 == kind && compare(x, "=", y)
            }
            _ => a == b,
        })
    })
}

type Quantity = (&'static str, f32);
fn quantity(value: &str, fs: f32) -> Option<Quantity> {
    if let Ok(n) = value.parse::<f32>() {
        return Some(("<number>", n));
    }
    if let Some(n) = value
        .strip_prefix("calc(")
        .and_then(|_| crate::math::number(value).map(|n| n as f32))
    {
        return Some(("<number>", n));
    }
    let number = value.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
    let n = || number.parse::<f32>().ok();
    Some(match &value[number.len()..] {
        "%" => ("<percentage>", n()?),
        "deg" => ("<angle>", n()?),
        "turn" => ("<angle>", n()? * 360.),
        "rad" => ("<angle>", n()?.to_degrees()),
        "grad" => ("<angle>", n()? * 0.9),
        "ms" => ("<time>", n()?),
        "s" => ("<time>", n()? * 1000.),
        "dppx" | "dpi" | "dpcm" => ("<resolution>", resolution_dppx(value)?),
        _ => ("<length>", parse_length_fs(value, fs)?),
    })
}

fn compare((a, x): Quantity, op: &str, (b, y): Quantity) -> bool {
    if a != b
        && !matches!(
            (a, b, x, y),
            ("<number>", "<length>", 0., _) | ("<length>", "<number>", _, 0.)
        )
    {
        return false;
    }
    match op {
        "<" => x < y,
        "<=" => x <= y,
        "=" => x == y,
        ">=" => x >= y,
        ">" => x > y,
        _ => false,
    }
}
