//! HTMLInputElement.valueAsNumber uses UTC milliseconds for dates, ISO
//! weeks and times. Month values count calendar months from January 1970.
use super::*;
use constraints::{jan1, scalar};
const DAY: i64 = 86_400_000;

fn numeric(kind: &str, s: &str) -> f64 {
    let Some(value) = scalar(kind, s) else {
        return f64::NAN;
    };
    to_number(kind, value)
}

fn to_number(kind: &str, value: f64) -> f64 {
    match kind {
        "date" => value * DAY as f64,
        "week" => (value * 7. - 3.) * DAY as f64,
        "time" | "datetime-local" => (value * 1000.).round(),
        _ => value,
    }
}

fn year_at(day: i64) -> u32 {
    // Invert the same Gregorian day count used for constraint validation.
    let (mut lo, mut hi) = (1, 275761);
    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if jan1(mid) <= day {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}
fn calendar(day: i64) -> String {
    let year = year_at(day);
    let mut offset = day - jan1(year);
    let mut month = 1;
    for count in [
        31,
        28 + i64::from(leap(year)),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
    ] {
        if offset < count {
            break;
        }
        offset -= count;
        month += 1;
    }
    format!("{year:04}-{month:02}-{:02}", offset + 1)
}
fn clock(ms: i64) -> String {
    let hours = ms / 3_600_000;
    let minutes = ms / 60_000 % 60;
    let mut text = format!("{hours:02}:{minutes:02}");
    if ms % 60_000 != 0 {
        text.push_str(&format!(":{:02}", ms / 1000 % 60));
        if ms % 1000 != 0 {
            text.push_str(format!(".{:03}", ms % 1000).trim_end_matches('0'));
        }
    }
    text
}
fn serialize(kind: &str, n: f64) -> String {
    if n.is_nan() {
        return String::new();
    }
    match kind {
        "month" => {
            let months = n.trunc() as i64;
            let year = 1970 + months.div_euclid(12);
            if !(1..=i64::from(u32::MAX)).contains(&year) {
                return String::new();
            }
            format!("{year:04}-{:02}", months.rem_euclid(12) + 1)
        }
        "time" => clock(n.trunc().rem_euclid(DAY as f64) as i64),
        "date" | "datetime-local" | "week" => {
            let millis = n.trunc() as i64;
            let day = millis.div_euclid(DAY);
            if day < jan1(1) || millis > 8_640_000_000_000_000 {
                return String::new();
            }
            match kind {
                "date" => calendar(day),
                "datetime-local" => format!("{}T{}", calendar(day), clock(millis.rem_euclid(DAY))),
                _ => {
                    // The Thursday determines the ISO week-year, even at
                    // either end of a Gregorian calendar year.
                    let thursday = (day + 3).div_euclid(7) * 7;
                    let year = year_at(thursday);
                    format!("{year:04}-W{:02}", (thursday - jan1(year)) / 7 + 1)
                }
            }
        }
        _ if n == 0. => "0".into(),
        _ => n.to_string(),
    }
}

pub(in crate::environment) fn install(ctx: &mut Ctx, prototype: &Value) {
    let get = ctx.new_native_fn(
        "get valueAsNumber",
        0,
        Rc::new(|ctx, el, _| {
            let ty = activation::control_type(ctx, &el, "text");
            Ok(Num(numeric(&ty, &field(ctx, &el, "value")?)))
        }),
    );
    let set = ctx.new_native_fn(
        "set valueAsNumber",
        1,
        Rc::new(|ctx, el, args| {
            let n = ctx.coerce_number(arg(args, 0))?;
            if n.is_infinite() {
                return Err(ctx.make_error("TypeError", "Infinite input value"));
            }
            let ty = activation::control_type(ctx, &el, "text");
            if !matches!(
                ty.as_str(),
                "date" | "datetime-local" | "time" | "week" | "month" | "number" | "range"
            ) {
                return Err(exception(
                    ctx,
                    "InvalidStateError",
                    "Input type does not support numeric values",
                ));
            }
            // Route through the ordinary setter for dirty-value and range sanitization.
            ctx.member_set(&el, "value", Value::str(serialize(&ty, n)))?;
            Ok(Undefined)
        }),
    );
    ctx.define_accessor_value(prototype, "valueAsNumber", Some(get), Some(set), true);
}

#[test]
fn calendar_boundaries() {
    for (kind, values) in [
        ("date", ["0001-01-01", "1900-03-01", "2000-02-29"]),
        ("week", ["1969-W52", "1970-W01", "2020-W53"]),
        ("time", ["00:00:00.001", "12:30", "23:59:59.999"]),
        (
            "datetime-local",
            [
                "1969-12-31T23:59:59.999",
                "1970-01-01T00:00",
                "2000-02-29T12:34:56.789",
            ],
        ),
    ] {
        for value in values {
            assert_eq!(serialize(kind, numeric(kind, value)), value);
        }
    }
}

pub(in crate::environment) fn step(ctx: &mut Ctx, el: &Value, up: bool, arg: &Value) -> Js {
    let count = if matches!(arg, Undefined) {
        1.
    } else {
        ctx.coerce_number(arg)?.trunc().rem_euclid(4294967296.) as u32 as i32 as f64
    };
    let raw = ctx.member_get(el, "__node")?;
    let id = wrappers::node_id(ctx, &raw)
        .ok_or_else(|| ctx.make_error("TypeError", "Expected an input"))?;
    let result = {
        let st = host_state(ctx);
        let doc = st.doc.borrow();
        let dom::NodeData::Element(e) = &doc.get(id).data else {
            return Err(ctx.make_error("TypeError", "Expected an input"));
        };
        stepped(e, if up { count } else { -count })
    };
    let next = result
        .map_err(|_| exception(ctx, "InvalidStateError", "Input has no allowed value step"))?;
    if let Some(text) = next {
        ctx.member_set(el, "value", Value::str(text))?;
    }
    Ok(Undefined)
}

fn stepped(el: &ElementData, count: f64) -> Result<Option<String>, ()> {
    let ty = kind(el);
    let kind = ty.as_str();
    let step = constraints::allowed_step(el, kind).ok_or(())?;
    let bound = |key: &str| el.attrs.get(key).and_then(|s| scalar(kind, s));
    let min = bound("min");
    let base = min.or_else(|| bound("value")).unwrap_or_default();
    let slot = |v: f64| constraints::snap((v - base) / step);
    let low = slot(min.unwrap_or(if kind == "range" {
        0.
    } else {
        f64::NEG_INFINITY
    }))
    .ceil();
    let high =
        slot(bound("max").unwrap_or(if kind == "range" { 100. } else { f64::INFINITY })).floor();
    if high < low {
        return Ok(None);
    }
    let previous = scalar(kind, &value(el));
    let current = slot(previous.unwrap_or_default());
    // An off-grid starting value first aligns in the requested direction.
    let tick = if current.fract() == 0. {
        current + count
    } else if count < 0. {
        current.floor()
    } else {
        current.ceil()
    };
    let next = base + tick.clamp(low, high) * step;
    if !next.is_finite() {
        return Ok(None);
    }
    // Preserve the decimal precision of the step and its origin.
    let places = |v: f64| {
        v.to_string()
            .split_once('.')
            .map_or(0, |(_, fraction)| fraction.len())
    };
    let precision = places(base).max(places(step));
    let next = format!("{next:.precision$}").parse().unwrap_or(next);
    if previous.is_some_and(|v| if count < 0. { next > v } else { next < v }) {
        return Ok(None);
    }
    Ok(Some(serialize(kind, to_number(kind, next))))
}
