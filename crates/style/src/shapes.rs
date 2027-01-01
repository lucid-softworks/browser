//! CSSOM serialization shared by specified and computed shape-outside values.
use crate::{parse_length_fs, ComputedStyle};

type FontUnitResolver = fn(&ComputedStyle, &str) -> Option<f32>;
thread_local! {
    static FONT_UNIT: std::cell::Cell<Option<FontUnitResolver>> = const { std::cell::Cell::new(None) };
}

/// Use the current host's page measurer without retaining the page or font handles.
pub fn set_font_unit_resolver(resolve: FontUnitResolver) {
    FONT_UNIT.set(Some(resolve));
}

pub(crate) fn font_unit(cs: &ComputedStyle, unit: &str) -> Option<f32> {
    FONT_UNIT.get()?(cs, unit).filter(|v| v.is_finite() && *v > 0.)
}

fn length(value: &str, style: Option<&ComputedStyle>) -> Option<String> {
    let number = value.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
    let n = number.parse::<f64>().ok().filter(|v| v.is_finite())?;
    let unit = &value[number.len()..];
    if unit == "%" {
        return Some(format!("{n}%"));
    }
    let font_size = style.map_or(16., |s| s.font_size);
    let px = match unit {
        "" if n == 0. => return Some("0px".into()),
        "" => return None,
        "cm" => n * 96. / 2.54,
        "mm" => n * 96. / 25.4,
        "q" => n * 96. / 101.6,
        "in" => n * 96.,
        "pt" => n * 4. / 3.,
        "pc" => n * 16.,
        "px" => n,
        // Use the CSS fallback when font metrics are unavailable.
        "ch" | "ex" => {
            let metric = style
                .and_then(|cs| font_unit(cs, unit))
                .unwrap_or(font_size * 0.5);
            f64::from((n as f32) * metric)
        }
        _ => f64::from(parse_length_fs(value, font_size)?),
    };
    Some(if style.is_none() {
        format!("{n}{unit}")
    } else if matches!(unit, "cm" | "mm" | "q" | "pt") {
        // Keep the fractional part of physical conversions through serialization.
        let decimal = format!("{px:.6}");
        format!("{}px", decimal.trim_end_matches('0').trim_end_matches('.'))
    } else {
        crate::serialize_px(px as f32)
    })
}

fn axis(side: &str, offset: Option<&str>, style: Option<&ComputedStyle>) -> Option<String> {
    let keyword = match side {
        "left" | "top" => "0%",
        "right" | "bottom" => "100%",
        "center" if offset.is_none() => "50%",
        _ if offset.is_none() => return length(side, style),
        _ => return None,
    };
    let Some(offset) = offset else {
        return Some(if style.is_some() { keyword } else { side }.into());
    };
    let offset = length(offset, style)?;
    if style.is_none() {
        return Some(format!("{side} {offset}"));
    }
    if keyword == "0%" {
        return Some(offset);
    }
    if let Some(n) = offset.strip_suffix('%') {
        return Some(format!("{}%", 100. - n.parse::<f64>().ok()?));
    }
    if let Some(n) = offset.strip_prefix('-') {
        return Some(format!("calc(100% + {n})"));
    }
    Some(format!("calc(100% - {offset})"))
}

fn position(tokens: &[&str], style: Option<&ComputedStyle>) -> Option<String> {
    let vertical = |s: &str| matches!(s, "top" | "bottom");
    let horizontal = |s: &str| matches!(s, "left" | "right");
    let (x, y) = match *tokens {
        [a] if vertical(a) => (("center", None), (a, None)),
        [a] => ((a, None), ("center", None)),
        [a, b]
            if (vertical(a) && (horizontal(b) || b == "center"))
                || (a == "center" && horizontal(b)) =>
        {
            ((b, None), (a, None))
        }
        [a, b] if !vertical(a) && !horizontal(b) => ((a, None), (b, None)),
        [a, m, b, n] if horizontal(a) && vertical(b) => ((a, Some(m)), (b, Some(n))),
        [a, m, b, n] if vertical(a) && horizontal(b) => ((b, Some(n)), (a, Some(m))),
        _ => return None,
    };
    Some(format!(
        "{} {}",
        axis(x.0, x.1, style)?,
        axis(y.0, y.1, style)?
    ))
}

// A four-side shorthand drops each trailing side implied by those before it.
// Compare after conversion so equivalent lengths in different units collapse.
fn shorthand(tokens: &[&str], radius: bool, style: Option<&ComputedStyle>) -> Option<String> {
    if !(1..=4).contains(&tokens.len()) {
        return None;
    }
    let mut values = Vec::new();
    for &token in tokens {
        if radius && token.starts_with('-') {
            return None;
        }
        values.push(length(token, style)?);
    }
    if values.len() == 4 && values[3] == values[1] {
        values.pop();
    }
    if values.len() == 3 && values[2] == values[0] {
        values.pop();
    }
    if values.len() == 2 && values[1] == values[0] {
        values.pop();
    }
    Some(values.join(" "))
}

fn inset(body: &str, style: Option<&ComputedStyle>) -> Option<String> {
    let body = body.replace('/', " / ");
    let tokens: Vec<_> = body.split_ascii_whitespace().collect();
    let mut parts = tokens.splitn(2, |&token| token == "round");
    let mut result = shorthand(parts.next()?, false, style)?;
    if let Some(corners) = parts.next() {
        let mut axes = corners.splitn(2, |&token| token == "/");
        let horizontal = shorthand(axes.next()?, true, style)?;
        result.push_str(" round ");
        result.push_str(&horizontal);
        if let Some(vertical) = axes.next() {
            let vertical = shorthand(vertical, true, style)?;
            if horizontal != vertical {
                result.push_str(" / ");
                result.push_str(&vertical);
            }
        }
    }
    Some(format!("inset({result})"))
}

/// Pass the element's style to resolve lengths and keywords for computed style.
pub fn shape_outside(value: &str, style: Option<&ComputedStyle>) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    let (name, body) = value.strip_suffix(')')?.split_once('(')?;
    if name == "inset" {
        return inset(body, style);
    }
    let tokens: Vec<_> = body.split_ascii_whitespace().collect();
    let count = match name {
        "circle" => 1,
        "ellipse" => 2,
        _ => return None,
    };
    let at = tokens
        .iter()
        .position(|&s| s == "at")
        .unwrap_or(tokens.len());
    if at != 0 && at != count {
        return None;
    }
    let mut parts = Vec::new();
    for &radius in &tokens[..at] {
        parts.push(match radius {
            "closest-side" | "farthest-side" => radius.into(),
            _ if !radius.starts_with('-') => length(radius, style)?,
            _ => return None,
        });
    }
    if at < tokens.len() {
        parts.push(format!("at {}", position(&tokens[at + 1..], style)?));
    }
    Some(format!("{name}({})", parts.join(" ")))
}

/// CSS path strings are case-sensitive (relative versus absolute commands).
pub(crate) fn clip_shape(value: &str, style: &ComputedStyle) -> Option<String> {
    let (name, body) = value.trim().strip_suffix(')')?.split_once('(')?;
    let style = Some(style);
    let mut parts = body.trim().splitn(2, ',');
    let rule = match parts.next()?.trim() {
        r @ ("evenodd" | "nonzero") => Some(r),
        _ => None,
    };
    let data = if rule.is_some() {
        parts.next()?.trim()
    } else {
        body.trim()
    };
    let prefix = rule.map_or(String::new(), |r| format!("{r}, "));
    match name.to_ascii_lowercase().as_str() {
        "path" => {
            let quote = data.chars().next()?;
            if !matches!(quote, '\'' | '"') {
                return None;
            }
            let path = data.strip_prefix(quote)?.strip_suffix(quote)?;
            if !path.trim_start().starts_with(['m', 'M']) || path.contains(quote) {
                return None;
            }
            Some(format!("path({prefix}{data})"))
        }
        "polygon" => {
            let points = data
                .split(',')
                .map(|pair| {
                    let mut p = pair.split_ascii_whitespace();
                    let x = length(p.next()?, style)?;
                    let y = length(p.next()?, style)?;
                    p.next().is_none().then(|| format!("{x} {y}"))
                })
                .collect::<Option<Vec<_>>>()?;
            Some(format!("polygon({prefix}{})", points.join(", ")))
        }
        "xywh" => {
            let values = body
                .split_ascii_whitespace()
                .map(|v| length(v, style))
                .collect::<Option<Vec<_>>>()?;
            (values.len() == 4 && !values[2..].iter().any(|v| v.starts_with('-')))
                .then(|| format!("xywh({})", values.join(" ")))
        }
        _ => shape_outside(value, style),
    }
}
