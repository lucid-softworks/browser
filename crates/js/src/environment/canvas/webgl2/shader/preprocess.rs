//! Bounded macro expansion and line splicing for GLSL ES.
use super::{identifier, valid_token, HashMap, Result};
use std::borrow::Cow;

use std::collections::VecDeque;

struct Macro {
    params: Option<Vec<String>>,
    body: String,
}
impl Macro {
    fn object(body: &str) -> Self {
        Self {
            params: None,
            body: body.to_owned(),
        }
    }
}
type Macros = HashMap<String, Macro>;
type Queue<'a> = VecDeque<&'a str>;

fn split(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        let n = text
            .bytes()
            .take_while(|b| {
                if text.as_bytes()[0].is_ascii_whitespace() {
                    b.is_ascii_whitespace()
                } else {
                    b.is_ascii_alphanumeric() || *b == b'_'
                }
            })
            .count()
            .max(1);
        let (word, tail) = text.split_at(n);
        text = tail;
        Some(
            if word.len() > 1 && word.as_bytes()[0].is_ascii_whitespace() {
                " "
            } else {
                word
            },
        )
    })
}

// Keep the remaining input on the same queue as the replacement tokens.
// A function-like invocation can start in a macro and end in the caller.
fn expand<'a>(
    pending: &mut Queue<'a>,
    stop: usize,
    macros: &'a Macros,
    stack: &mut Vec<&'a str>,
    output: &mut Queue<'a>,
    budget: &mut usize,
) -> Result<()> {
    if stack.len() > 32 {
        return Err("Macro nesting limit");
    }
    while pending.len() > stop {
        *budget = budget.checked_sub(1).ok_or("Macro expansion limit")?;
        let token = pending.pop_front().unwrap();
        let definition = macros.get(token).filter(|_| !stack.contains(&token));
        let Some(def) = definition else {
            output.push_back(token);
            if output.len() > 65536 {
                return Err("Expanded shader too large");
            }
            continue;
        };
        let mut arguments = Vec::new();
        if let Some(params) = &def.params {
            if pending.iter().find(|v| !v.trim().is_empty()) != Some(&"(") {
                output.push_back(token);
                continue;
            }
            while pending.pop_front() != Some("(") {}
            let mut depth = 0;
            let mut arg = Queue::new();
            loop {
                let word = pending.pop_front().ok_or("Unclosed macro invocation")?;
                *budget = budget.checked_sub(1).ok_or("Macro expansion limit")?;
                if depth == 0 && matches!(word, "," | ")") {
                    if word == "," || !params.is_empty() || arg.iter().any(|v| !v.trim().is_empty())
                    {
                        if arguments.len() >= params.len() {
                            return Err("Too many macro arguments");
                        }
                        arguments.push(std::mem::take(&mut arg));
                    }
                    if word == ")" {
                        break;
                    }
                } else {
                    if word == "(" {
                        depth += 1;
                    } else if word == ")" {
                        depth -= 1;
                    }
                    arg.push_back(word);
                }
            }
            if arguments.len() != params.len() {
                return Err("Missing macro argument");
            }
            // Evaluate nested invocations before disabling the outer macro.
            for arg in &mut arguments {
                let mut expanded = Queue::new();
                stack.push("");
                expand(arg, 0, macros, stack, &mut expanded, budget)?;
                stack.pop();
                *arg = expanded;
            }
        }
        let remaining = pending.len();
        let mut replacement = Vec::new();
        for word in split(&def.body) {
            if let Some(i) = def
                .params
                .as_ref()
                .and_then(|p| p.iter().position(|name| name == word))
            {
                replacement.extend(arguments[i].iter().copied());
            } else {
                replacement.push(word);
            }
            if replacement.len() + remaining > 131072 {
                return Err("Macro replacement too large");
            }
        }
        for token in replacement.into_iter().rev() {
            pending.push_front(token);
        }
        stack.push(token);
        expand(pending, remaining, macros, stack, output, budget)?;
        stack.pop();
    }
    Ok(())
}

// Preprocessor expressions use integer operations and C operator precedence.
// Short-circuited operands are still parsed, but do not evaluate identifiers
// or divisions. Limit recursion independently of macro expansion.
fn integer_expression(
    t: &mut super::Tokens<'_>,
    min: u8,
    depth: u8,
    evaluate: bool,
) -> Result<i32> {
    if depth >= 48 {
        return Err("Preprocessor expression too deep");
    }
    let token = t.next()?;
    let mut left = match token {
        "(" => {
            let value = integer_expression(t, 1, depth + 1, evaluate)?;
            t.expect(")")?;
            value
        }
        "+" | "-" | "!" | "~" => {
            if matches!(token, "+" | "-") && t.0.starts_with(token) {
                return Err("Invalid preprocessor increment");
            }
            let v = integer_expression(t, 11, depth + 1, evaluate)?;
            match token {
                "+" => v,
                "-" => v.wrapping_neg(),
                "!" => i32::from(v == 0),
                _ => !v,
            }
        }
        _ if !evaluate && valid_token(token) => 0,
        _ => {
            let raw = token.strip_suffix(['u', 'U']).unwrap_or(token);
            let n = if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
                u32::from_str_radix(hex, 16)
            } else if raw.starts_with('0') {
                u32::from_str_radix(raw, 8)
            } else {
                raw.parse::<u32>()
            };
            n.map_err(|_| "Expected integer conditional")? as i32
        }
    };
    loop {
        let rest = t.0.trim_start();
        let op = match rest.get(..2) {
            Some(pair @ ("||" | "&&" | "==" | "!=" | "<=" | ">=" | "<<" | ">>")) => pair,
            Some("++" | "--") => return Err("Invalid preprocessor increment"),
            _ => t.peek()?,
        };
        let prec = match op {
            "||" => 1,
            "&&" => 2,
            "|" => 3,
            "^" => 4,
            "&" => 5,
            "==" | "!=" => 6,
            "<" | ">" | "<=" | ">=" => 7,
            "<<" | ">>" => 8,
            "+" | "-" => 9,
            "*" | "/" | "%" => 10,
            _ => break,
        };
        if prec < min {
            break;
        }
        t.0 = &rest[op.len()..];
        let active = evaluate && !((op == "&&" && left == 0) || (op == "||" && left != 0));
        let right = integer_expression(t, prec + 1, depth + 1, active)?;
        left = match op {
            "||" => i32::from(left != 0 || right != 0),
            "&&" => i32::from(left != 0 && right != 0),
            "|" => left | right,
            "^" => left ^ right,
            "&" => left & right,
            "==" => i32::from(left == right),
            "!=" => i32::from(left != right),
            "<" => i32::from(left < right),
            ">" => i32::from(left > right),
            "<=" => i32::from(left <= right),
            ">=" => i32::from(left >= right),
            "<<" => left.wrapping_shl(right as u32),
            ">>" => left.wrapping_shr(right as u32),
            "+" => left.wrapping_add(right),
            "-" => left.wrapping_sub(right),
            "*" => left.wrapping_mul(right),
            "/" | "%" if right == 0 && !evaluate => 0,
            "/" | "%" if right == 0 => return Err("Division by zero in conditional"),
            "/" => left.wrapping_div(right),
            _ => left.wrapping_rem(right),
        };
    }
    Ok(left)
}

fn condition(source: &str, macros: &Macros, budget: &mut usize) -> Result<bool> {
    // Resolve defined before expansion so its operand remains a macro name.
    let mut pending = Queue::new();
    let mut tokens = split(source);
    while let Some(word) = tokens.next() {
        if word != "defined" {
            pending.push_back(word);
            continue;
        }
        let mut next = || {
            tokens
                .find(|word| !word.trim().is_empty())
                .ok_or("Missing macro name")
        };
        let first = next()?;
        let name = if first == "(" { next()? } else { first };
        if !valid_token(name) || first == "(" && next()? != ")" {
            return Err("Invalid defined expression");
        }
        pending.push_back(if macros.contains_key(name) { "1" } else { "0" });
    }
    let mut expanded = Queue::new();
    expand(
        &mut pending,
        0,
        macros,
        &mut Vec::new(),
        &mut expanded,
        budget,
    )?;
    let mut expr = String::new();
    for word in expanded {
        if expr.len() + word.len() > 65536 {
            return Err("Conditional too large");
        }
        expr.push_str(word);
    }
    let mut t = super::Tokens(&expr);
    let result = integer_expression(&mut t, 1, 0, true)?;
    t.expect("")?;
    Ok(result != 0)
}

// The expression parser stores dotted member paths in a single token.
// Join only member selectors after expansion, leaving numeric literals
// (including a trailing decimal point or a leading fractional dot) alone.
fn member_paths(source: Cow<'_, str>) -> Cow<'_, str> {
    let mut result = String::new();
    let mut start = 0;
    for (dot, _) in source.match_indices('.') {
        let before = source[..dot].trim_end();
        let after = source[dot + 1..].trim_start();
        if before.len() == dot && after.len() == source.len() - dot - 1 {
            continue;
        }
        if !after.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
            continue;
        }
        let base = before
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
            .unwrap();
        if !before.ends_with([')', ']'])
            && !base.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        {
            continue;
        }
        result.push_str(&source[start..before.len()]);
        result.push('.');
        start = source.len() - after.len();
    }
    if start == 0 {
        source
    } else {
        result.push_str(&source[start..]);
        Cow::Owned(result)
    }
}

pub(super) fn preprocess(source: &str, vertex: bool) -> Result<(Cow<'_, str>, bool)> {
    if source.is_ascii()
        && !source.contains(['#', '\\'])
        && !source.contains("/*")
        && !source.contains("//")
        && !source.contains("__LINE__")
        && !source.contains("__FILE__")
    {
        return Ok((member_paths(Cow::Borrowed(source)), false));
    }
    let joined = source
        .replace("\\\r\n", "")
        .replace("\\\n", "")
        .replace("\\\r", "");
    let mut macros = HashMap::new();
    let mut result = String::new();
    let mut comment = false;
    let mut branches = Vec::new();
    let mut enabled = true;
    let mut started = false;
    let mut code = false;
    let mut invariant_all = false;
    let mut budget = 262144;
    macros.insert("__VERSION__".into(), Macro::object("100"));
    macros.insert("GL_ES".into(), Macro::object("1"));
    macros.insert("GL_FRAGMENT_PRECISION_HIGH".into(), Macro::object("1"));
    let mut pending = String::new();
    let flush = |source: &mut String,
                 macros: &Macros,
                 result: &mut String,
                 budget: &mut usize|
     -> Result<()> {
        let mut output = Queue::new();
        expand(
            &mut split(source).collect(),
            0,
            macros,
            &mut Vec::new(),
            &mut output,
            budget,
        )?;
        for token in output {
            result.push_str(token);
            if result.len() > 65536 {
                return Err("Expanded shader too large");
            }
        }
        source.clear();
        Ok(())
    };
    let mut clean = String::new();
    let mut next_line = 1i32;
    let track_lines = source.contains("__LINE__");
    let mut parentheses = 0usize;
    macros.insert("__FILE__".into(), Macro::object("0"));
    for line in joined.lines() {
        let line_number = next_line;
        next_line = next_line.saturating_add(1);
        if track_lines {
            macros.insert("__LINE__".into(), Macro::object(&line_number.to_string()));
        }
        if !comment {
            clean.clear();
        }
        let mut suffix = line;
        while !suffix.is_empty() {
            if comment {
                let Some((_, tail)) = suffix.split_once("*/") else {
                    break;
                };
                suffix = tail;
                comment = false;
                clean.push(' ');
            } else if let Some(i) = suffix.find('/') {
                clean.push_str(&suffix[..i]);
                suffix = &suffix[i + 1..];
                if suffix.starts_with('/') {
                    break;
                }
                if let Some(tail) = suffix.strip_prefix('*') {
                    comment = true;
                    suffix = tail
                } else {
                    clean.push('/')
                }
            } else {
                clean.push_str(suffix);
                break;
            }
        }
        // A block comment, including any embedded newlines, is replaced
        // by one space before directives are interpreted.
        if comment {
            continue;
        }
        if let Some(directive) = clean.trim_start().strip_prefix('#') {
            flush(&mut pending, &macros, &mut result, &mut budget)?;
            if !directive.is_ascii() {
                if enabled {
                    return Err("Invalid directive character");
                }
                continue;
            }
            let directive = directive.trim_start();
            let mut tokens = super::Tokens(directive);
            let op = tokens.next()?;
            if op == "version" && started {
                return Err("Version must be first");
            }
            started = true;
            let mut parts = directive.split_whitespace();
            if matches!(op, "if" | "elif") {
                if op == "if" {
                    if branches.len() >= 64 {
                        return Err("Conditional nesting limit");
                    }
                    let test = enabled && condition(tokens.0, &macros, &mut budget)?;
                    branches.push((enabled, test, false));
                    enabled = test;
                } else {
                    let (outer, taken, seen) = branches.last_mut().ok_or("Unexpected elif")?;
                    if *seen {
                        return Err("Elif after else");
                    }
                    enabled = *outer && !*taken && condition(tokens.0, &macros, &mut budget)?;
                    *taken |= enabled;
                }
                result.push('\n');
                continue;
            }
            match parts.next() {
                Some(op @ ("ifdef" | "ifndef")) => {
                    let name = parts.next().ok_or("Missing macro name")?;
                    if !valid_token(name) || parts.next().is_some() || branches.len() >= 64 {
                        return Err("Invalid preprocessor conditional");
                    }
                    let test = macros.contains_key(name) == (op == "ifdef");
                    branches.push((enabled, test, false));
                    enabled &= test;
                }
                Some("else") => {
                    let Some((outer, test, seen)) = branches.last_mut() else {
                        return Err("Unexpected else");
                    };
                    if *seen || parts.next().is_some() {
                        return Err("Invalid else");
                    }
                    *seen = true;
                    enabled = *outer && !*test;
                }
                Some("endif") => {
                    if parts.next().is_some() {
                        return Err("Invalid endif");
                    }
                    enabled = branches.pop().ok_or("Unexpected endif")?.0;
                }
                _ if !enabled => (),
                None => (),
                Some("define") => {
                    let name = tokens.next()?;
                    if !valid_token(name)
                        || name == "defined"
                        || name.starts_with("GL_")
                        || matches!(name, "__VERSION__" | "__LINE__" | "__FILE__")
                    {
                        return Err("Invalid macro name");
                    }
                    let params = if tokens.0.starts_with('(') {
                        tokens.next()?;
                        let mut names = Vec::new();
                        while tokens.peek()? != ")" {
                            if !names.is_empty() {
                                tokens.expect(",")?;
                            }
                            let param = tokens.next()?.to_owned();
                            if !valid_token(&param) || names.contains(&param) || names.len() >= 64 {
                                return Err("Invalid macro parameter");
                            }
                            names.push(param);
                        }
                        tokens.next()?;
                        Some(names)
                    } else {
                        None
                    };
                    let value = tokens.0.trim().to_owned();
                    if value
                        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                        .any(|v| v.len() > 1024)
                    {
                        return Err("Macro token too long");
                    }
                    if let Some(previous) = macros.get(name) {
                        if previous.params != params || split(&previous.body).ne(split(&value)) {
                            return Err("Conflicting macro definition");
                        }
                    }
                    macros.insert(
                        name.to_owned(),
                        Macro {
                            params,
                            body: value,
                        },
                    );
                }
                Some("undef") => {
                    let name = tokens.next()?;
                    if !valid_token(name)
                        || name.starts_with("GL_")
                        || matches!(name, "__VERSION__" | "__LINE__" | "__FILE__")
                    {
                        return Err("Invalid macro name");
                    }
                    tokens.expect("")?;
                    macros.remove(name);
                }
                Some("pragma") => {
                    if parts.collect::<String>() == "STDGLinvariant(all)" {
                        if !vertex && macros["__VERSION__"].body == "300" {
                            return Err("Fragment input cannot be invariant");
                        }
                        invariant_all = vertex;
                    }
                }
                Some("extension") => {
                    if code {
                        return Err("Late extension directive");
                    }
                    let name = tokens.next()?;
                    tokens.expect(":")?;
                    let mode = tokens.next()?;
                    if !valid_token(name)
                        || !matches!(mode, "disable" | "warn" | "enable")
                        || (name == "all" && mode == "enable")
                    {
                        return Err("Unsupported extension directive");
                    }
                    tokens.expect("")?;
                }
                Some("line") => {
                    let mut expanded = String::new();
                    flush(
                        &mut tokens.0.to_owned(),
                        &macros,
                        &mut expanded,
                        &mut budget,
                    )?;
                    let mut values = super::Tokens(&expanded);
                    next_line = integer_expression(&mut values, 1, 0, true)?;
                    if !values.peek()?.is_empty() {
                        let file = integer_expression(&mut values, 1, 0, true)?;
                        macros.insert("__FILE__".into(), Macro::object(&file.to_string()));
                    }
                    values.expect("")?;
                }
                Some("version") => {
                    macros.insert("__VERSION__".into(), Macro::object(tokens.next()?));
                    result.push_str(&clean);
                }
                _ => return Err("Unsupported shader directive"),
            }
        } else if enabled {
            if !clean.is_ascii() {
                return Err("Invalid source character");
            }
            code |= !clean.trim().is_empty();
            started |= code;
            if track_lines {
                // Argument tokens carry their own line. A macro body observes
                // the line where its invocation finishes.
                for word in split(&clean) {
                    match word {
                        "(" => parentheses += 1,
                        ")" => parentheses = parentheses.saturating_sub(1),
                        _ => (),
                    }
                    pending.push_str(if word == "__LINE__" {
                        &macros["__LINE__"].body
                    } else {
                        word
                    });
                }
                pending.push('\n');
                if parentheses == 0 {
                    flush(&mut pending, &macros, &mut result, &mut budget)?;
                }
            } else {
                pending.push_str(&clean);
                pending.push('\n');
            }
            continue;
        }
        result.push('\n')
    }
    flush(&mut pending, &macros, &mut result, &mut budget)?;
    if !branches.is_empty() {
        return Err("Unclosed preprocessor conditional");
    }
    if comment {
        return Err("Unclosed comment");
    }
    Ok((member_paths(Cow::Owned(result)), invariant_all))
}

// Unroll only loops whose trip count can be proven at compile time.
// Both the nesting depth and the expanded source size are bounded.
pub(super) fn fixed_loop<'a>(tokens: &mut super::Tokens<'a>) -> Result<(&'a str, usize, usize)> {
    tokens.expect("(")?;
    tokens.expect("int")?;
    let name = tokens.next()?;
    if !identifier(name) {
        return Err("Invalid loop index");
    }
    tokens.expect("=")?;
    let start = tokens
        .next()?
        .parse::<usize>()
        .map_err(|_| "Expected constant loop start")?;
    tokens.expect(";")?;
    tokens.expect(name)?;
    tokens.expect("<")?;
    let end = tokens
        .next()?
        .parse::<usize>()
        .map_err(|_| "Expected constant loop bound")?;
    tokens.expect(";")?;
    let postfix = tokens.peek()? == name;
    if postfix {
        tokens.expect(name)?
    }
    tokens.expect("+")?;
    tokens.expect("+")?;
    if !postfix {
        tokens.expect(name)?
    }
    tokens.expect(")")?;
    tokens.expect("{")?;
    Ok((name, start, end))
}

pub(super) fn unroll(source: &str, depth: u8, budget: &mut usize) -> Result<String> {
    use super::Tokens;
    if depth > 8 {
        return Err("Loop nesting limit");
    }
    let mut tokens = Tokens(source);
    let mut result = String::new();
    loop {
        let token = tokens.next()?;
        if token.is_empty() {
            break;
        }
        if token != "for" {
            result.push_str(token);
            // Keep adjacent increment/decrement tokens distinct from
            // addition or subtraction followed by a unary sign.
            if matches!(token, "+" | "-") && tokens.0.starts_with(token) {
                result.push_str(tokens.next()?);
            }
            result.push(' ');
        } else {
            let (name, start, end) = fixed_loop(&mut tokens)?;
            if end.saturating_sub(start) > 256 {
                return Err("Loop count exceeds limit");
            }
            let mut braces = 1;
            let mut body = Vec::new();
            loop {
                let t = tokens.next()?;
                match t {
                    "{" => braces += 1,
                    "}" => braces -= 1,
                    "" => return Err("Unclosed loop"),
                    _ => (),
                }
                if braces == 0 {
                    break;
                }
                body.push(t)
            }
            for i in start..end {
                *budget = budget
                    .checked_sub(body.len() + 1)
                    .ok_or("Loop work limit")?;
                let index = i.to_string();
                let expanded = body
                    .iter()
                    .map(|&t| if t == name { index.as_str() } else { t })
                    .collect::<Vec<_>>()
                    .join(" ");
                if expanded.len() + result.len() > 65536 {
                    return Err("Expanded loop too large");
                }
                if body.contains(&"for") {
                    result.push_str(&unroll(&expanded, depth + 1, budget)?)
                } else {
                    result.push_str(&expanded)
                }
                result.push(' ');
            }
        }
        if result.len() > 65536 {
            return Err("Expanded loop too large");
        }
    }
    Ok(result)
}
