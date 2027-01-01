//! Integer operators for expanded GLSL ES #if, #elif and #line directives.
use super::Result;

fn expr(tokens: &mut &[&str], min: u8, eval: bool, depth: usize) -> Result<i32> {
    if depth > 48 {
        return Err("Conditional expression nesting limit");
    }
    let Some((&word, rest)) = tokens.split_first() else {
        return Err("Missing conditional operand");
    };
    *tokens = rest;
    let mut lhs = match word {
        "(" => {
            let v = expr(tokens, 1, eval, depth + 1)?;
            if tokens.first() != Some(&")") {
                return Err("Missing closing parenthesis");
            }
            *tokens = &tokens[1..];
            v
        }
        "!" | "~" | "+" | "-" => {
            let v = expr(tokens, 11, eval, depth + 1)?;
            match word {
                "!" => i32::from(v == 0),
                "~" => !v,
                "-" => v.wrapping_neg(),
                _ => v,
            }
        }
        _ if word.starts_with(|c: char| c.is_ascii_digit()) => {
            let (digits, base) = if word.starts_with("0x") || word.starts_with("0X") {
                (&word[2..], 16)
            } else if word.starts_with('0') {
                (word, 8)
            } else {
                (word, 10)
            };
            u32::from_str_radix(digits, base).map_err(|_| "Invalid integer in conditional")? as i32
        }
        _ if !eval && word.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') => 0,
        _ => return Err("Undefined or invalid preprocessor operand"),
    };
    while let Some((&op, rest)) = tokens.split_first() {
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
        *tokens = rest;
        let evaluate = eval && !(op == "||" && lhs != 0 || op == "&&" && lhs == 0);
        let rhs = expr(tokens, prec + 1, evaluate, depth + 1)?;
        if !eval {
            continue;
        }
        lhs = match op {
            "||" => i32::from(lhs != 0 || rhs != 0),
            "&&" => i32::from(lhs != 0 && rhs != 0),
            "|" => lhs | rhs,
            "^" => lhs ^ rhs,
            "&" => lhs & rhs,
            "==" => i32::from(lhs == rhs),
            "!=" => i32::from(lhs != rhs),
            "<" => i32::from(lhs < rhs),
            ">" => i32::from(lhs > rhs),
            "<=" => i32::from(lhs <= rhs),
            ">=" => i32::from(lhs >= rhs),
            "<<" => lhs.wrapping_shl(rhs as u32),
            ">>" => lhs.wrapping_shr(rhs as u32),
            "+" => lhs.wrapping_add(rhs),
            "-" => lhs.wrapping_sub(rhs),
            "*" => lhs.wrapping_mul(rhs),
            "/" | "%" if rhs == 0 => return Err("Division by zero in conditional"),
            "/" => lhs.wrapping_div(rhs),
            "%" => lhs.wrapping_rem(rhs),
            _ => unreachable!(),
        };
    }
    Ok(lhs)
}

pub(super) fn evaluate(mut tokens: &[&str], line_directive: bool) -> Result<(i32, Option<i32>)> {
    let value = expr(&mut tokens, 1, true, 0)?;
    let file = if line_directive && !tokens.is_empty() {
        Some(expr(&mut tokens, 1, true, 0)?)
    } else {
        None
    };
    if !tokens.is_empty() {
        return Err("Unexpected tokens in conditional");
    }
    Ok((value, file))
}

#[cfg(test)]
mod tests {
    use super::super::preprocess::run;
    #[test]
    fn webgl_preprocessor_operator_precedence_and_short_circuit() {
        let test = |s: &str| {
            run(&format!(
                "#define PAIR 1 + 2\n#define LOOP LOOP\n#if {s}\nyes\n#endif"
            ))
            .map(|v| v.trim() == "yes")
        };
        for s in [
            "PAIR * 3 == 7",
            "1 << 2 + 1 == 8",
            "defined(PAIR) && !defined NO",
            "1 || UNDEFINED",
            "!(0 && 1 / 0)",
            "(~2 >> 1) == -2",
            "0x1f == 037",
        ] {
            assert_eq!(test(s), Ok(true), "{s}");
        }
        for s in [
            "defined()",
            "LOOP",
            "1 && UNKNOWN",
            "1 / 0",
            "2 3",
            "1.0",
            "++2",
        ] {
            assert!(test(s).is_err(), "{s}");
        }
    }
}
