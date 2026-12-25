//! Dimension checking and evaluation of CSS arithmetic. Percentages remain
//! separate until layout supplies the percentage basis.
use super::syntax::numeric;
#[derive(Default, Clone, Copy)]
pub(crate) struct Metrics {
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
pub(super) fn unit(s: &str) -> bool {
    Metrics::default().scale(s).is_some()
}
#[derive(Clone, Copy)]
enum Quantity {
    Scalar(f64),
    Length(f64, f64),
}
impl Quantity {
    fn scale(self, n: f64) -> Self {
        match self {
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
    let v = (n * 1e6).round() / 1e6;
    if v == 0. {
        "0".into()
    } else {
        v.to_string()
    }
}
pub(super) fn valid(s: &str) -> bool {
    parse(s, Metrics::default()).is_some()
}
pub(super) fn fold(s: &str) -> Option<String> {
    if !super::syntax::function(s, "calc") {
        return None;
    }
    match parse(s, Metrics::default())? {
        Quantity::Scalar(n) => Some(format!("calc({})", fmt(n))),
        _ => None,
    }
}
pub(crate) fn compute(s: &str, metrics: Metrics) -> Option<String> {
    let (x, p) = match parse(s, metrics)? {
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
