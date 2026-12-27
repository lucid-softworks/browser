//! Relative rgb() keeps floating-point sRGB components for CSSOM and
//! converts to the renderer's eight-bit representation only at the end.
use crate::{alpha_str, eval_with_channels, parse_rgba_ctx, rgba_str, tokenize_paren_aware, Rgba};

type Rgb = (u8, u8, u8);

pub(crate) struct Relative {
    pub(crate) origin: String,
    channels: [String; 3],
    alpha: Option<String>,
}

fn parse(value: &str) -> Option<Relative> {
    let args = value
        .strip_prefix("rgb(")
        .or_else(|| value.strip_prefix("rgba("))?
        .strip_suffix(')')?;
    parse_body(args)
}

pub(crate) fn parse_body(args: &str) -> Option<Relative> {
    let body = args
        .trim_start()
        .strip_prefix("from")?
        .strip_prefix(char::is_whitespace)?;
    // Slashes inside an origin or a calc() belong to that nested function.
    let mut depth = 0usize;
    let mut slash = None;
    for (i, c) in body.char_indices() {
        match c {
            '(' => {
                depth += 1;
                if depth > 32 {
                    return None;
                }
            }
            ')' => depth = depth.checked_sub(1)?,
            '/' if depth == 0 && slash.is_some() => return None,
            '/' if depth == 0 => slash = Some(i),
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    let (main, alpha) = slash.map_or((body, None), |i| {
        (&body[..i], Some(body[i + 1..].trim().to_owned()))
    });
    let mut tokens = tokenize_paren_aware(main).into_iter();
    let origin = tokens.next()?;
    let channels = tokens.collect::<Vec<_>>().try_into().ok()?;
    Some(Relative {
        origin,
        channels,
        alpha,
    })
}

// Avoid an eight-bit round trip for absolute RGB origins. In particular,
// missing components remain missing when the channel is referenced directly.
pub(crate) fn rgb_origin(value: &str) -> Option<[Option<f32>; 4]> {
    let body = value
        .strip_prefix("rgb(")
        .or_else(|| value.strip_prefix("rgba("))?
        .strip_suffix(')')?;
    let body = body.replace([',', '/'], " ");
    let mut parts = body.split_ascii_whitespace();
    let mut result = [None; 4];
    for (i, channel) in result.iter_mut().enumerate() {
        let token = if i == 3 {
            parts.next().unwrap_or("1")
        } else {
            parts.next()?
        };
        if token == "none" {
            continue;
        }
        let scale = if i == 3 { 1. } else { 255. };
        let v = match token.strip_suffix('%') {
            Some(p) => p.parse::<f32>().ok()? / 100. * scale,
            None => token.parse::<f32>().ok()?,
        };
        if !v.is_finite() {
            return None;
        }
        *channel = Some(v.clamp(0., scale));
    }
    parts.next().is_none().then_some(result)
}

// Two sRGB stops interpolate in premultiplied space. Keep fractional channel
// values until the surrounding relative expression has consumed them.
fn mixed_origin(value: &str, current: Rgb, inherited: Rgb) -> Option<[Option<f32>; 4]> {
    let args = value.strip_prefix("color-mix(")?.strip_suffix(')')?;
    let parts = crate::split_top_commas(args);
    let [space, first, second] = parts.as_slice() else {
        return None;
    };
    if space.trim() != "in srgb" {
        return None;
    }
    let stop = |s: &str| {
        let tokens = tokenize_paren_aware(s);
        let (color, weight) = match tokens.as_slice() {
            [color] => (color, None),
            [a, b] => {
                let (color, pct) = if a.ends_with('%') { (b, a) } else { (a, b) };
                let w = crate::parse_percent(pct)? / 100.;
                if !(0. ..=1.).contains(&w) {
                    return None;
                }
                (color, Some(w))
            }
            _ => return None,
        };
        Some((origin_channels(color, current, inherited)?, weight))
    };
    let (a, wa) = stop(first)?;
    let (b, wb) = stop(second)?;
    let wa = wa.unwrap_or_else(|| 1. - wb.unwrap_or(0.5));
    let wb = wb.unwrap_or(1. - wa);
    if wa + wb == 0. {
        return None;
    }
    let left = a[3].or(b[3]).unwrap_or(0.) * wa;
    let right = b[3].or(a[3]).unwrap_or(0.) * wb;
    let mut result = [None; 4];
    for i in 0..3 {
        if let Some(x) = a[i].or(b[i]) {
            let y = b[i].unwrap_or(x);
            result[i] = Some(if left + right > 0. {
                (left * x + right * y) / (left + right)
            } else {
                0.
            });
        }
    }
    result[3] = a[3].or(b[3]).map(|_| (left + right) / (wa + wb).max(1.));
    Some(result)
}

fn origin_channels(value: &str, current: Rgb, inherited: Rgb) -> Option<[Option<f32>; 4]> {
    if let Some(nested) = parse(value) {
        return nested.resolve(current, inherited);
    }
    if let Some(rgb) = rgb_origin(value) {
        return Some(rgb);
    }
    if let Some(mut channels) = absolute_srgb(value) {
        for v in channels[..3].iter_mut().flatten() {
            *v *= 255.;
        }
        return Some(channels);
    }
    if let Some(mix) = mixed_origin(value, current, inherited) {
        return Some(mix);
    }
    let c = parse_rgba_ctx(value, current, inherited)?;
    let alpha = if c.a == 255 {
        1.
    } else {
        alpha_str(c.a).parse().ok()?
    };
    Some([c.r as f32, c.g as f32, c.b as f32, alpha].map(Some))
}

impl Relative {
    fn resolve(&self, current: Rgb, inherited: Rgb) -> Option<[Option<f32>; 4]> {
        let origin = origin_channels(&self.origin, current, inherited)?;
        self.substitute(origin, ["r", "g", "b", "alpha"], [255., 255., 255., 1.])
    }

    /// A direct channel reference keeps the missing marker. Only arithmetic
    /// uses numeric zero in place of an absent source component.
    pub(crate) fn substitute(
        &self,
        origin: [Option<f32>; 4],
        names: [&'static str; 4],
        scales: [f32; 4],
    ) -> Option<[Option<f32>; 4]> {
        let values = origin.map(Option::unwrap_or_default);
        let mut out = [None; 4];
        for (i, slot) in out.iter_mut().enumerate() {
            let token = if i < 3 {
                &self.channels[i]
            } else {
                self.alpha.as_deref().unwrap_or("alpha")
            };
            if token == "none"
                || names
                    .iter()
                    .zip(origin)
                    .any(|(&name, value)| token == name && value.is_none())
            {
                continue;
            }
            let v = if names[0] == "h" && i == 0 && !token.ends_with('%') {
                crate::parse_number(token)
                    .or_else(|| eval_with_channels(token, &values, names, scales[i]))?
            } else {
                eval_with_channels(token, &values, names, scales[i])?
            };
            *slot = Some(if i == 3 { v.clamp(0., 1.) } else { v });
        }
        Some(out)
    }
}

fn absolute_srgb(value: &str) -> Option<[Option<f32>; 4]> {
    let body = value.strip_prefix("color(")?.strip_suffix(')')?;
    let body = body.replace('/', " / ");
    let parts: Vec<_> = body.split_ascii_whitespace().collect();
    let ["srgb", r, g, b, rest @ ..] = parts.as_slice() else {
        return None;
    };
    let component = |token: &str| {
        if token == "none" {
            Some(None)
        } else {
            Some(Some(
                crate::parse_percent_or_unit(token).filter(|n| n.is_finite())?,
            ))
        }
    };
    let alpha = match rest {
        [] => Some(1.),
        ["/", v] => component(v)?.map(|n| n.clamp(0., 1.)),
        _ => return None,
    };
    Some([component(r)?, component(g)?, component(b)?, alpha])
}

fn normalized(mut channels: [Option<f32>; 4]) -> [Option<f32>; 4] {
    for v in channels[..3].iter_mut().flatten() {
        *v /= 255.;
    }
    channels
}

pub(crate) fn compute(value: &str, current: Rgb, inherited: Rgb) -> Option<(Rgba, String)> {
    let channels = if let Some(channels) = absolute_srgb(value) {
        channels
    } else {
        normalized(parse(value)?.resolve(current, inherited)?)
    };
    let [r, g, b, a] = channels.map(|v| (v.unwrap_or_default().clamp(0., 1.) * 255.).round() as u8);
    Some((Rgba { r, g, b, a }, serialize(channels)))
}

fn serialize(channels: [Option<f32>; 4]) -> String {
    let [red, green, blue, alpha] =
        channels.map(|v| v.map_or_else(|| "none".into(), |x| x.to_string()));
    let suffix = if channels[3] == Some(1.) {
        String::new()
    } else {
        format!(" / {alpha}")
    };
    format!("color(srgb {red} {green} {blue}{suffix})")
}

// CSS math serialization puts numeric factors first and groups products
// inside sums. Leave other expressions intact for the math parser.
fn serialize_channel(token: String) -> String {
    let Some(body) = token
        .strip_prefix("calc(")
        .and_then(|s| s.strip_suffix(')'))
    else {
        return token;
    };
    let mut terms = body.split_ascii_whitespace().peekable();
    let mut result = String::new();
    while let Some(term) = terms.next() {
        let Some((a, b)) = term.split_once('*').or_else(|| {
            terms.next_if_eq(&"*")?;
            Some((term, terms.next()?))
        }) else {
            return token;
        };
        let (factor, channel) = if matches!(a, "r" | "g" | "b" | "alpha") {
            (b, a)
        } else {
            (a, b)
        };
        if !matches!(channel, "r" | "g" | "b" | "alpha")
            || !factor.parse::<f64>().is_ok_and(f64::is_finite)
        {
            return token;
        }
        let product = format!("{factor} * {channel}");
        if result.is_empty() && terms.peek().is_none() {
            return format!("calc({product})");
        }
        result.push_str(&format!("({product})"));
        match terms.next() {
            Some(op @ ("+" | "-")) if terms.peek().is_some() => result.push_str(&format!(" {op} ")),
            None => return format!("calc({result})"),
            _ => return token,
        }
    }
    token
}

/// Preserve the relative channel expressions in specified values while
/// serializing an absolute functional origin in canonical RGB notation.
pub fn serialize_relative_rgb(value: &str) -> Option<String> {
    let parsed = parse(&value.to_ascii_lowercase())?;
    let origin = if let Some(nested) = serialize_relative_rgb(&parsed.origin) {
        nested
    } else if parsed.origin.starts_with("color-mix(") || parsed.origin.starts_with("color(") {
        parsed.origin
    } else if parsed.origin.contains("none") {
        serialize(normalized(rgb_origin(&parsed.origin)?))
    } else if parsed.origin.contains('(') || parsed.origin.starts_with('#') {
        let c = parse_rgba_ctx(&parsed.origin, (0, 0, 0), (0, 0, 0))?;
        rgba_str((c.r, c.g, c.b), c.a)
    } else {
        parsed.origin
    };
    let alpha = parsed
        .alpha
        .map_or_else(String::new, |s| format!(" / {}", serialize_channel(s)));
    Some(format!(
        "rgb(from {origin} {}{alpha})",
        parsed.channels.map(serialize_channel).join(" ")
    ))
}
