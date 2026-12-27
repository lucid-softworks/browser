//! Convert HTML input values and bounds to the same units as step.
use super::*;

#[derive(Default)]
pub(crate) struct Constraints {
    pub underflow: bool,
    pub overflow: bool,
    pub step_mismatch: bool,
}

// Proleptic Gregorian calendar, with day zero on 1970-01-01.
pub(super) fn jan1(year: u32) -> i64 {
    let n = i64::from(year) - 1;
    n * 365 + n / 4 - n / 100 + n / 400 - 719162
}
fn days(s: &str) -> Option<i64> {
    date(s)?;
    let (ym, d) = s.rsplit_once('-')?;
    let (y, m) = month(ym)?;
    let offset = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334][m as usize - 1];
    Some(jan1(y) + offset + i64::from(m > 2 && leap(y)) + i64::from(pair(d)?) - 1)
}
fn seconds(s: &str) -> Option<f64> {
    time(s)?;
    let mut fields = s.split(':');
    let hour = f64::from(pair(fields.next()?)?);
    let minute = f64::from(pair(fields.next()?)?);
    Some(hour * 3600. + minute * 60. + fields.next().unwrap_or("0").parse::<f64>().ok()?)
}
pub(super) fn scalar(kind: &str, s: &str) -> Option<f64> {
    Some(match kind {
        "date" => days(s)? as f64,
        "month" => {
            let (y, m) = month(s)?;
            (f64::from(y) - 1970.) * 12. + f64::from(m) - 1.
        }
        "week" => {
            week(s)?;
            let (y, w) = s.split_once("-W")?;
            // ISO week one contains January 4. The week epoch starts Monday 1969-12-29.
            (jan1(year(y)?) + 6).div_euclid(7) as f64 + f64::from(pair(w)?) - 1.
        }
        "time" => seconds(s)?,
        "datetime-local" => {
            let (d, t) = s.split_once(['T', ' '])?;
            days(d)? as f64 * 86400. + seconds(t)?
        }
        "range" | "number" => number(s)?,
        _ => return None,
    })
}

pub(crate) fn evaluate(el: &ElementData, kind: &str, value: &str) -> Constraints {
    let Some(n) = scalar(kind, value) else {
        return Constraints::default();
    };
    let bound = |name: &str| el.attrs.get(name).and_then(|s| scalar(kind, s));
    let min = bound("min");
    let max = bound("max");
    let mut underflow = min.is_some_and(|min| n < min);
    let mut overflow = max.is_some_and(|max| n > max);
    if kind == "time" && min.zip(max).is_some_and(|(lo, hi)| lo > hi) {
        underflow &= overflow;
        overflow = underflow;
    }
    let step_mismatch = allowed_step(el, kind).is_some_and(|step| {
        let base = min.or_else(|| bound("value")).unwrap_or_default();
        let count = (n - base) / step;
        snap(count).fract() != 0.
    });
    Constraints {
        underflow,
        overflow,
        step_mismatch,
    }
}

pub(super) fn allowed_step(el: &ElementData, kind: &str) -> Option<f64> {
    let default = match kind {
        "time" | "datetime-local" => 60.,
        "number" | "range" | "date" | "week" | "month" => 1.,
        _ => return None,
    };
    let step = el.attrs.get("step");
    if step.is_some_and(|s| s.eq_ignore_ascii_case("any")) {
        return None;
    }
    Some(
        step.and_then(|s| number(s))
            .filter(|n| *n > 0.)
            .unwrap_or(default),
    )
}

// Align values within a few ULPs of a step boundary, e.g. 0.3 / 0.1.
pub(super) fn snap(count: f64) -> f64 {
    if (count - count.round()).abs() <= f64::EPSILON * count.abs().max(1.) * 4. {
        count.round()
    } else {
        count
    }
}
