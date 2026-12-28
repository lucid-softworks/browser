//! Individual scale factors are numbers or percentages. Only at computed
//! value time may a calculation depending on font metrics lose its units.
use super::{fmt, has_step_or_sign, numeric, parse_with_container, Metrics, Quantity};

pub fn scale(value: &str, context: Option<(Metrics, Option<f32>)>) -> Option<String> {
    let mut value = value.trim().to_ascii_lowercase();
    if value == "none" {
        return Some(value);
    }
    let missing = value
        .matches('(')
        .count()
        .saturating_sub(value.matches(')').count());
    value.push_str(&")".repeat(missing));
    let parts = crate::tokenize_paren_aware(&value);
    if !(1..=3).contains(&parts.len()) {
        return None;
    }
    let (metrics, width) = context.unwrap_or_default();
    let mut factors = Vec::with_capacity(parts.len());
    for part in &parts {
        let part = part.as_str();
        if let Some((n, unit)) = numeric(part) {
            factors.push(fmt(finite(match unit {
                "" => n,
                "%" => n / 100.,
                _ => return None,
            })));
            continue;
        }
        if !part.ends_with(')') || !part.starts_with(|c: char| c.is_ascii_alphabetic()) {
            return None;
        }
        let (n, unit) = match parse_with_container(part, metrics, None, width.map(f64::from))? {
            Quantity::Scalar(n) => (n, ""),
            Quantity::Length(0., p) if part.contains('%') => (p, "%"),
            _ => return None,
        };
        factors.push(if context.is_some() {
            fmt(finite(if unit == "%" { n / 100. } else { n }))
        } else if has_step_or_sign(part) || part.contains("-0") && part.contains('/') {
            part.to_owned()
        } else {
            format!("calc({}{unit})", fmt(n))
        });
    }
    // A non-identity Z requires both preceding factors even for equal X and Y.
    if factors.len() == 3 && factors[2] == "1" {
        factors.pop();
    }
    if factors.len() == 2 && factors[0] == factors[1] {
        factors.pop();
    }
    Some(factors.join(" "))
}

fn finite(n: f64) -> f64 {
    if n.is_nan() {
        0.
    } else {
        n.clamp(f32::MIN as f64, f32::MAX as f64)
    }
}
