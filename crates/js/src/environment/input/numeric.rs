//! HTMLInputElement.valueAsNumber uses UTC milliseconds for dates, ISO
//! weeks and times. Month values count calendar months from January 1970.
use super::*;
use constraints::{jan1, scalar};
const DAY: i64 = 86_400_000;

fn numeric(kind: &str, s: &str) -> f64 {
    let Some(value) = scalar(kind, s) else {
        return f64::NAN;
    };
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
