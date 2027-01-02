//! Value modes and sanitization shared by the input IDL and attribute paths.
use super::*;
use dom::ElementData;
pub(super) mod constraints;
pub(super) mod numeric;

pub(crate) fn kind(el: &ElementData) -> String {
    el.attrs
        .get("type")
        .map_or_else(|| "text".into(), |t| t.to_ascii_lowercase())
}

fn reflects(kind: &str) -> bool {
    matches!(
        kind,
        "hidden" | "submit" | "image" | "reset" | "button" | "checkbox" | "radio"
    )
}

pub(crate) fn value(el: &ElementData) -> String {
    let ty = kind(el);
    match ty.as_str() {
        "checkbox" | "radio" => el
            .attrs
            .get("value")
            .cloned()
            .unwrap_or_else(|| "on".into()),
        "file" => String::new(),
        _ => el
            .value
            .clone()
            .unwrap_or_else(|| sanitize(el, el.attrs.get("value").map_or("", String::as_str))),
    }
}

// Preserve dirty values across value-mode states. When switching back to
// default mode, the content attribute takes over from the live value.
pub(crate) fn type_changed(el: &mut ElementData, previous: Option<&str>) {
    let old = previous.unwrap_or("text").to_ascii_lowercase();
    let new = kind(el);
    if old == new {
        return;
    }
    if reflects(&new) {
        if !reflects(&old) && old != "file" {
            // Even a pristine control can have a sanitized value distinct
            // from its content attribute (e.g. hidden -> text -> hidden).
            let value = el.value.take().unwrap_or_else(|| {
                sanitize_as(el, &old, el.attrs.get("value").map_or("", String::as_str))
            });
            if !value.is_empty() {
                el.attrs.insert("value".into(), value);
            }
        }
    } else if new == "file" || old == "file" || reflects(&old) {
        el.value = None;
    } else if let Some(value) = el.value.take() {
        el.value = Some(sanitize(el, &value));
    }
}

pub(crate) fn set_caret(ctx: &mut Ctx, el: &Value, offset: usize) -> Js<()> {
    let pos = Num(offset as f64);
    activation::keyboard::range(ctx, el, pos.clone(), pos, &Undefined)?;
    Ok(())
}

pub(crate) fn selection(ctx: &mut Ctx, el: &Value) -> Js<()> {
    if activation::tag(ctx, el) != "input" {
        return Ok(());
    }
    let ty = field(ctx, el, "type")?;
    if matches!(&*ty, "text" | "search" | "tel" | "url" | "password") {
        if matches!(ctx.member_get(el, "selectionStart")?, Null | Undefined) {
            set_caret(ctx, el, 0)?;
        }
    } else {
        for key in ["selectionStart", "selectionEnd", "selectionDirection"] {
            hidden(ctx, el, key, Null)?;
        }
    }
    // A type change can remove focusability. Leave focus and selection
    // events alone when switching between focusable input states.
    if &*ty == "hidden" {
        focus::blur(ctx, el)?;
    }
    Ok(())
}

fn number(s: &str) -> Option<f64> {
    if s.starts_with('+') || s.split(['e', 'E']).next()?.ends_with('.') {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn range(el: &ElementData, value: &str) -> String {
    let attr = |name: &str| el.attrs.get(name).and_then(|s| number(s));
    let min = attr("min").unwrap_or(0.);
    let max = attr("max").unwrap_or(100.).max(min);
    let n = number(value)
        .unwrap_or(min * 0.5 + max * 0.5)
        .clamp(min, max);
    if el
        .attrs
        .get("step")
        .is_some_and(|s| s.eq_ignore_ascii_case("any"))
    {
        return n.to_string();
    }
    let step = attr("step").filter(|s| *s > 0.).unwrap_or(1.);
    let ticks = ((n - min) / step).round().min(((max - min) / step).floor());
    (min + ticks * step).to_string()
}

fn pair(s: &str) -> Option<u32> {
    (s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
}
fn year(s: &str) -> Option<u32> {
    if s.len() < 4 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok().filter(|v| *v > 0)
}
fn month(s: &str) -> Option<(u32, u32)> {
    let (y, m) = s.split_once('-')?;
    Some((year(y)?, pair(m).filter(|m| (1..=12).contains(m))?))
}
fn leap(y: u32) -> bool {
    y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400))
}
fn date(s: &str) -> Option<()> {
    let (ym, d) = s.rsplit_once('-')?;
    let (y, m) = month(ym)?;
    let days = match m {
        2 => 28 + u32::from(leap(y)),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (1..=days).contains(&pair(d)?).then_some(())
}
fn week(s: &str) -> Option<()> {
    let (y, w) = s.split_once("-W")?;
    let y = year(y)?;
    let n = u64::from(y - 1);
    let jan1 = (n + n / 4 - n / 100 + n / 400) % 7;
    let weeks = if jan1 == 3 || jan1 == 2 && leap(y) {
        53
    } else {
        52
    };
    (1..=weeks).contains(&pair(w)?).then_some(())
}
fn time(s: &str) -> Option<String> {
    let mut parts = s.split(':');
    let h = pair(parts.next()?)?;
    let m = pair(parts.next()?)?;
    if h > 23 || m > 59 {
        return None;
    }
    let mut result = format!("{h:02}:{m:02}");
    if let Some(seconds) = parts.next() {
        let (s, frac) = if let Some((s, frac)) = seconds.split_once('.') {
            if !(1..=3).contains(&frac.len()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (s, frac.trim_end_matches('0'))
        } else {
            (seconds, "")
        };
        let sec = pair(s)?;
        if sec > 59 || parts.next().is_some() {
            return None;
        }
        if sec > 0 || !frac.is_empty() {
            result.push(':');
            result.push_str(s);
        }
        if !frac.is_empty() {
            result.push('.');
            result.push_str(frac);
        }
    }
    Some(result)
}
pub(crate) fn sanitize(el: &ElementData, raw: &str) -> String {
    sanitize_as(el, &kind(el), raw)
}

fn sanitize_as(el: &ElementData, ty: &str, raw: &str) -> String {
    match ty {
        t if reflects(t) => raw.into(),
        "file" => String::new(),
        "number" => number(raw).map(|_| raw.to_owned()).unwrap_or_default(),
        "range" => range(el, raw),
        "color"
            if raw.len() == 7
                && raw.starts_with('#')
                && raw[1..].bytes().all(|c| c.is_ascii_hexdigit()) =>
        {
            raw.to_ascii_lowercase()
        }
        "color" => "#000000".into(),
        "month" if month(raw).is_none() => String::new(),
        "week" if week(raw).is_none() => String::new(),
        "date" if date(raw).is_none() => String::new(),
        "time" if time(raw).is_none() => String::new(),
        "datetime-local" => raw
            .split_once(['T', ' '])
            .and_then(|(d, t)| {
                date(d)?;
                Some(format!("{d}T{}", time(t)?))
            })
            .unwrap_or_default(),
        _ => {
            let text = raw.replace(['\r', '\n'], "");
            let trim = |s: &str| s.trim_matches([' ', '\t', '\x0c']).to_string();
            match ty {
                "email" if el.attrs.contains_key("multiple") => {
                    text.split(',').map(trim).collect::<Vec<_>>().join(",")
                }
                "email" | "url" => trim(&text),
                _ => text,
            }
        }
    }
}
