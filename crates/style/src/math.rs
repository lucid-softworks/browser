//! Dimension checking and evaluation of CSS arithmetic. Percentages remain
//! separate until layout supplies the percentage basis.
pub fn numeric(s: &str) -> Option<(f64, &str)> {
    let bytes = s.as_bytes();
    let mut i = usize::from(s.starts_with(['+', '-']));
    let start = i;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 1;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    if i == start {
        return None;
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(bytes.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        if bytes.get(j).is_some_and(u8::is_ascii_digit) {
            while bytes.get(j).is_some_and(u8::is_ascii_digit) {
                j += 1;
            }
            i = j;
        }
    }
    Some((s[..i].parse().ok()?, &s[i..]))
}

#[derive(Default, Clone, Copy)]
pub struct Metrics {
    pub fs: f64,
    pub rfs: f64,
    pub vw: f64,
    pub vh: f64,
}
impl Metrics {
    fn scale(self, unit: &str) -> Option<f64> {
        Some(match unit {
            "px" => 1.,
            "cm" => 96. / 2.54,
            "mm" => 96. / 25.4,
            "q" => 96. / 101.6,
            "in" => 96.,
            "pt" => 96. / 72.,
            "pc" => 16.,
            "em" | "cap" | "ic" => self.fs,
            "ch" | "ex" => self.fs * 0.5,
            "rem" => self.rfs,
            "lh" => self.fs * 1.2,
            "rlh" => self.rfs * 1.2,
            "vw" | "vi" => self.vw / 100.,
            "vh" | "vb" => self.vh / 100.,
            "vmax" => self.vw.max(self.vh) / 100.,
            "vmin" => self.vw.min(self.vh) / 100.,
            _ => return None,
        })
    }
}
pub fn unit(s: &str) -> bool {
    Metrics::default().scale(s).is_some()
}
#[derive(Clone, Copy)]
enum Quantity {
    Scalar(f64),
    Angle(f64),
    Length(f64, f64),
}
impl Quantity {
    fn scale(self, n: f64) -> Self {
        match self {
            Self::Angle(x) => Self::Angle(x * n),
            Self::Scalar(x) => Self::Scalar(x * n),
            Self::Length(x, p) => Self::Length(x * n, p * n),
        }
    }
    fn combine(self, op: u8, rhs: Self) -> Option<Self> {
        use Quantity::*;
        match (self, op, rhs) {
            (a, b'*', Scalar(n)) | (Scalar(n), b'*', a) => Some(a.scale(n)),
            (a, b'/', Scalar(n)) => Some(a.scale(1. / n)),
            (Scalar(a), b'+', Scalar(b)) => Some(Scalar(a + b)),
            (Scalar(a), b'-', Scalar(b)) => Some(Scalar(a - b)),
            (Angle(a), b'+', Angle(b)) => Some(Angle(a + b)),
            (Angle(a), b'-', Angle(b)) => Some(Angle(a - b)),
            (Length(x, p), b'+', Length(y, q)) => Some(Length(x + y, p + q)),
            (Length(x, p), b'-', Length(y, q)) => Some(Length(x - y, p - q)),
            _ => None,
        }
    }
}
struct Parser<'a> {
    rest: &'a str,
    metrics: Metrics,
}
impl Parser<'_> {
    fn expr(&mut self, min: u8, depth: usize) -> Option<Quantity> {
        if depth > 64 {
            return None;
        }
        let s = self.rest.trim_start();
        let mut lhs = if let Some(inner) = s.strip_prefix("calc(").or_else(|| s.strip_prefix('(')) {
            self.rest = inner;
            let n = self.expr(0, depth + 1)?;
            self.rest = self.rest.trim_start().strip_prefix(')')?;
            n
        } else if let Some((name, inner)) = s
            .split_once('(')
            .filter(|(name, _)| matches!(*name, "sin" | "cos" | "tan"))
        {
            self.rest = inner;
            let (Quantity::Scalar(radians) | Quantity::Angle(radians)) = self.expr(0, depth + 1)?
            else {
                return None;
            };
            self.rest = self.rest.trim_start().strip_prefix(')')?;
            Quantity::Scalar(match name {
                "sin" => radians.sin(),
                "cos" => radians.cos(),
                _ => radians.tan(),
            })
        } else if let Some((v, rest)) = [
            ("infinity", f64::INFINITY),
            ("-infinity", f64::NEG_INFINITY),
            ("nan", f64::NAN),
            ("pi", std::f64::consts::PI),
            ("e", std::f64::consts::E),
        ]
        .into_iter()
        .find_map(|(k, v)| s.strip_prefix(k).map(|rest| (v, rest)))
        {
            self.rest = rest;
            Quantity::Scalar(v)
        } else {
            let (n, tail) = numeric(s)?;
            let unit_len = tail
                .bytes()
                .take_while(|c| c.is_ascii_alphabetic() || *c == b'%')
                .count();
            let (unit, rest) = tail.split_at(unit_len);
            self.rest = rest;
            match unit {
                "" => Quantity::Scalar(n),
                "deg" => Quantity::Angle(n.to_radians()),
                "rad" => Quantity::Angle(n),
                "turn" => Quantity::Angle(n * std::f64::consts::TAU),
                "grad" => Quantity::Angle((n * 0.9).to_radians()),
                "%" => Quantity::Length(0., n),
                _ => Quantity::Length(n * self.metrics.scale(unit)?, 0.),
            }
        };
        loop {
            let s = self.rest.trim_start();
            let Some(&op) = s.as_bytes().first() else {
                break;
            };
            let prec = match op {
                b'+' | b'-' => 1,
                b'*' | b'/' => 2,
                _ => break,
            };
            if prec < min {
                break;
            }
            self.rest = &s[1..];
            lhs = lhs.combine(op, self.expr(prec + 1, depth + 1)?)?;
        }
        Some(lhs)
    }
}
fn parse(s: &str, metrics: Metrics) -> Option<Quantity> {
    let s = s.trim().to_ascii_lowercase();
    let mut parser = Parser { rest: &s, metrics };
    let q = parser.expr(0, 0)?;
    parser.rest.trim().is_empty().then_some(q)
}
fn fmt(n: f64) -> String {
    if n.is_infinite() {
        return if n.is_sign_positive() {
            "infinity"
        } else {
            "-infinity"
        }
        .into();
    }
    let v = (n * 1e6).round() / 1e6;
    if v == 0. {
        "0".into()
    } else {
        v.to_string()
    }
}
pub fn valid(s: &str) -> bool {
    matches!(
        parse(s, Metrics::default()),
        Some(Quantity::Scalar(_) | Quantity::Length(_, _))
    )
}
pub fn fold(s: &str) -> Option<String> {
    if !s.split_once('(').is_some_and(|(name, _)| {
        matches!(
            name.to_ascii_lowercase().as_str(),
            "calc" | "sin" | "cos" | "tan"
        )
    }) || !s.ends_with(')')
    {
        return None;
    }
    match parse(s, Metrics::default())? {
        Quantity::Scalar(n) => Some(format!("calc({})", fmt(n))),
        _ => None,
    }
}
pub(crate) fn computed_number(s: &str) -> Option<String> {
    let Quantity::Scalar(n) = parse(s, Metrics::default())? else {
        return None;
    };
    Some(fmt(if n.is_nan() {
        0.
    } else {
        n.clamp(f32::MIN as f64, f32::MAX as f64)
    }))
}
pub fn compute(s: &str, metrics: Metrics) -> Option<String> {
    let (x, p) = match parse(s, metrics)? {
        Quantity::Angle(_) => return None,
        Quantity::Scalar(n) => (n, 0.),
        Quantity::Length(x, p) => (x, p),
    };
    if !x.is_finite() || !p.is_finite() {
        return None;
    }
    Some(if p == 0. {
        format!("{}px", fmt(x))
    } else if x == 0. {
        format!("{}%", fmt(p))
    } else {
        format!(
            "calc({}% {} {}px)",
            fmt(p),
            if x < 0. { "-" } else { "+" },
            fmt(x.abs())
        )
    })
}
#[test]
fn units_and_precedence() {
    let m = Metrics {
        fs: 12.,
        rfs: 16.,
        vw: 1000.,
        vh: 600.,
    };
    assert_eq!(
        compute("calc(2 * (1em + 5%) - 1vw)", m).as_deref(),
        Some("calc(10% + 14px)")
    );
    assert_eq!(fold("calc(8 - 2 * 3)").as_deref(), Some("calc(2)"));
    assert!(!valid("calc(5px + 1)"));
    assert!(!valid("calc(2em * 1px)"));
    assert!(compute("calc(3px / 0)", m).is_none());
}
