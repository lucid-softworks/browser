//! Dimension checking and evaluation of CSS arithmetic. Percentages remain
//! separate until layout supplies the percentage basis.
mod scale;
pub use scale::scale;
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

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub fs: f64,
    pub ch: Option<f64>,
    pub lh: Option<f64>,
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
            "ch" => self.ch.unwrap_or(self.fs * 0.5),
            "ex" => self.fs * 0.5,
            "rex" => self.rfs * 0.5,
            "rem" => self.rfs,
            "lh" => self.lh.unwrap_or(self.fs * 1.2),
            "rlh" => self.rfs * 1.2,
            "vw" | "vi" | "svw" | "lvw" | "dvw" | "svi" | "lvi" | "dvi" => self.vw / 100.,
            "vh" | "vb" | "svh" | "lvh" | "dvh" | "svb" | "lvb" | "dvb" => self.vh / 100.,
            "vmax" | "svmax" | "lvmax" | "dvmax" => self.vw.max(self.vh) / 100.,
            "vmin" | "svmin" | "lvmin" | "dvmin" => self.vw.min(self.vh) / 100.,
            _ => return None,
        })
    }
}
pub fn unit(s: &str) -> bool {
    Metrics::default().scale(s).is_some()
}
#[derive(Clone, Copy)]
pub(crate) enum Quantity {
    Scalar(f64),
    Angle(f64),
    Time(f64),
    Resolution(f64),
    Frequency(f64),
    Flex(f64),
    Length(f64, f64),
}
impl Quantity {
    fn compare(self, other: Self, minimum: bool) -> Option<Self> {
        use Quantity::*;
        let choose = |a: f64, b: f64| {
            if a.is_nan() || b.is_nan() {
                f64::NAN
            } else if minimum {
                a.min(b)
            } else {
                a.max(b)
            }
        };
        Some(match (self, other) {
            (Scalar(a), Scalar(b)) => Scalar(choose(a, b)),
            (Angle(a), Angle(b)) => Angle(choose(a, b)),
            (Time(a), Time(b)) => Time(choose(a, b)),
            (Resolution(a), Resolution(b)) => Resolution(choose(a, b)),
            (Frequency(a), Frequency(b)) => Frequency(choose(a, b)),
            (Flex(a), Flex(b)) => Flex(choose(a, b)),
            (Length(a, 0.), Length(b, 0.)) => Length(choose(a, b), 0.),
            (Length(0., a), Length(0., b)) => Length(0., choose(a, b)),
            _ => return None,
        })
    }
    fn scale(self, n: f64) -> Self {
        match self {
            Self::Resolution(x) => Self::Resolution(x * n),
            Self::Frequency(x) => Self::Frequency(x * n),
            Self::Flex(x) => Self::Flex(x * n),
            Self::Time(x) => Self::Time(x * n),
            Self::Angle(x) => Self::Angle(x * n),
            Self::Scalar(x) => Self::Scalar(x * n),
            Self::Length(x, p) => Self::Length(
                if x == 0. && p != 0. { 0. } else { x * n },
                if p == 0. { 0. } else { p * n },
            ),
        }
    }
    fn sign_function(self, abs: bool) -> Option<Self> {
        use Quantity::*;
        let n = match self {
            Scalar(n)
            | Time(n)
            | Angle(n)
            | Frequency(n)
            | Resolution(n)
            | Flex(n)
            | Length(n, 0.) => n,
            Length(0., p) => p,
            Length(_, _) => return None,
        };
        if abs {
            return Some(self.scale(if n.is_sign_negative() { -1. } else { 1. }));
        }
        // Preserve both signed zero and NaN through nested expressions.
        Some(Scalar(if n == 0. || n.is_nan() { n } else { n.signum() }))
    }
    // hypot is a norm, not arithmetic addition. Keep the dimension and use
    // f64::hypot to avoid overflowing intermediate squares. CSS propagates
    // NaN even when another argument is infinite.
    fn hypot(self, other: Self) -> Option<Self> {
        use Quantity::*;
        let norm = |a: f64, b: f64| {
            if a.is_nan() || b.is_nan() {
                f64::NAN
            } else {
                a.hypot(b)
            }
        };
        Some(match (self, other) {
            (Scalar(x), Scalar(y)) => Scalar(norm(x, y)),
            (Angle(x), Angle(y)) => Angle(norm(x, y)),
            (Time(x), Time(y)) => Time(norm(x, y)),
            (Resolution(x), Resolution(y)) => Resolution(norm(x, y)),
            (Frequency(x), Frequency(y)) => Frequency(norm(x, y)),
            (Flex(x), Flex(y)) => Flex(norm(x, y)),
            (Length(x, 0.), Length(y, 0.)) => Length(norm(x, y), 0.),
            (Length(0., x), Length(0., y)) => Length(0., norm(x, y)),
            _ => return None,
        })
    }
    fn combine(self, op: u8, rhs: Self) -> Option<Self> {
        use Quantity::*;
        match (self, op, rhs) {
            (a, b'*', Scalar(n)) | (Scalar(n), b'*', a) => Some(a.scale(n)),
            (a, b'/', Scalar(n)) => Some(a.scale(1. / n)),
            (Angle(a), b'/', Angle(b))
            | (Time(a), b'/', Time(b))
            | (Frequency(a), b'/', Frequency(b))
            | (Resolution(a), b'/', Resolution(b))
            | (Length(a, 0.), b'/', Length(b, 0.)) => Some(Scalar(a / b)),
            (Scalar(a), b'+', Scalar(b)) => Some(Scalar(a + b)),
            (Scalar(a), b'-', Scalar(b)) => Some(Scalar(a - b)),
            (Resolution(a), b'+', Resolution(b)) => Some(Resolution(a + b)),
            (Frequency(a), b'+', Frequency(b)) => Some(Frequency(a + b)),
            (Resolution(a), b'-', Resolution(b)) => Some(Resolution(a - b)),
            (Frequency(a), b'-', Frequency(b)) => Some(Frequency(a - b)),
            (Flex(a), b'+', Flex(b)) => Some(Flex(a + b)),
            (Flex(a), b'-', Flex(b)) => Some(Flex(a - b)),
            (Time(a), b'+', Time(b)) => Some(Time(a + b)),
            (Time(a), b'-', Time(b)) => Some(Time(a - b)),
            (Angle(a), b'+', Angle(b)) => Some(Angle(a + b)),
            (Angle(a), b'-', Angle(b)) => Some(Angle(a - b)),
            (Length(x, p), b'+', Length(y, q)) => Some(Length(x + y, p + q)),
            (Length(x, p), b'-', Length(y, q)) => Some(Length(x - y, p - q)),
            _ => None,
        }
    }
}
// CSS Values 4 stepped-value functions. Keep signed zero until the outer
// calculation is complete, since a reciprocal can observe its sign.
fn stepped(strategy: &str, a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() || b == 0. || a.is_infinite() && b.is_infinite() {
        return f64::NAN;
    }
    if strategy == "rem" {
        return a % b;
    }
    if strategy == "mod" {
        let r = a % b;
        if b.is_infinite() && a.is_sign_negative() != b.is_sign_negative() {
            return f64::NAN;
        }
        return if r == 0. {
            0f64.copysign(b)
        } else if r.is_sign_negative() != b.is_sign_negative() {
            r + b
        } else {
            r
        };
    }
    let step = b.abs();
    if a.is_infinite() || a == 0. {
        return a;
    }
    if step.is_infinite() {
        return match strategy {
            "up" if a > 0. => f64::INFINITY,
            "down" if a < 0. => f64::NEG_INFINITY,
            _ => 0f64.copysign(a),
        };
    }
    // Avoid overflowing the quotient for a very small step. On a tie,
    // nearest chooses the greater multiple, including for negative inputs.
    let remainder = a % step;
    if remainder == 0. {
        return a;
    }
    let toward_zero = (a - remainder).copysign(a);
    let away = match strategy {
        "up" => a > 0.,
        "down" => a < 0.,
        "to-zero" => false,
        _ => remainder.abs() > step / 2. || (a > 0. && remainder == step / 2.),
    };
    if away {
        toward_zero + step.copysign(a)
    } else {
        toward_zero
    }
}
struct Parser<'a> {
    allow_size: bool,
    container_width: Option<f64>,
    basis: Option<f64>,
    rest: &'a str,
    metrics: Metrics,
}
impl Parser<'_> {
    fn exponential(&mut self, name: &str, depth: usize) -> Option<Quantity> {
        use Quantity::Scalar;
        let first = self.expr(0, depth)?;
        let value = if name == "hypot" {
            let mut result = first.sign_function(true)?;
            while let Some(rest) = self.rest.trim_start().strip_prefix(',') {
                self.rest = rest;
                result = result.hypot(self.expr(0, depth)?)?;
            }
            result
        } else {
            let Scalar(x) = first else {
                return None;
            };
            if name == "sqrt" {
                Scalar(x.sqrt())
            } else if name == "exp" {
                Scalar(x.exp())
            } else if name == "log" {
                if let Some(rest) = self.rest.trim_start().strip_prefix(',') {
                    self.rest = rest;
                    let Scalar(base) = self.expr(0, depth)? else {
                        return None;
                    };
                    // A zero or unit base is invalid. The logarithm of one
                    // is positive zero even when the base is less than one.
                    Scalar(if base <= 0. || base == 1. || base.is_nan() {
                        f64::NAN
                    } else if x == 1. {
                        0.
                    } else {
                        x.log(base)
                    })
                } else {
                    Scalar(x.ln())
                }
            } else {
                self.rest = self.rest.trim_start().strip_prefix(',')?;
                let Scalar(y) = self.expr(0, depth)? else {
                    return None;
                };
                Scalar(
                    if x.is_nan() || y.is_nan() || (x.abs() == 1. && y.is_infinite()) {
                        f64::NAN
                    } else {
                        x.powf(y)
                    },
                )
            }
        };
        self.rest = self.rest.trim_start().strip_prefix(')')?;
        Some(value)
    }
    fn progress(&mut self, depth: usize) -> Option<Quantity> {
        use Quantity::*;
        let no_clamp = if let Some(tail) = self
            .rest
            .trim_start()
            .strip_prefix("no-clamp")
            .filter(|s| s.starts_with(char::is_whitespace))
        {
            self.rest = tail;
            true
        } else {
            false
        };
        let value = self.expr(0, depth)?;
        self.rest = self.rest.trim_start().strip_prefix(',')?;
        let start = self.expr(0, depth)?;
        self.rest = self.rest.trim_start().strip_prefix(',')?;
        let end = self.expr(0, depth)?;
        self.rest = self.rest.trim_start().strip_prefix(')')?;
        let (offset, range) = match (value.combine(b'-', start)?, end.combine(b'-', start)?) {
            (Scalar(a), Scalar(b))
            | (Angle(a), Angle(b))
            | (Time(a), Time(b))
            | (Resolution(a), Resolution(b))
            | (Frequency(a), Frequency(b))
            | (Flex(a), Flex(b))
            | (Length(a, 0.), Length(b, 0.))
            | (Length(0., a), Length(0., b)) => (a, b),
            _ => return None,
        };
        let fraction = if range == 0. && (!no_clamp || offset == 0.) {
            0.
        } else {
            offset / range
        };
        Some(Scalar(if no_clamp {
            fraction
        } else {
            fraction.clamp(0., 1.)
        }))
    }
    fn clamp_bound(&mut self, depth: usize) -> Option<Option<Quantity>> {
        if let Some(tail) = self.rest.trim_start().strip_prefix("none") {
            self.rest = tail;
            Some(None)
        } else {
            self.expr(0, depth).map(Some)
        }
    }

    fn step_function(&mut self, name: &str, depth: usize) -> Option<Quantity> {
        use Quantity::*;
        let mut strategy = if name == "round" { "nearest" } else { name };
        if name == "round" {
            if let Some((keyword, tail)) = self
                .rest
                .split_once(',')
                .filter(|(k, _)| matches!(k.trim(), "nearest" | "up" | "down" | "to-zero"))
            {
                strategy = keyword.trim();
                self.rest = tail;
            }
        }
        let a = self.expr(0, depth)?;
        let b = if let Some(tail) = self.rest.trim_start().strip_prefix(',') {
            self.rest = tail;
            self.expr(0, depth)?
        } else if name == "round" {
            Scalar(1.)
        } else {
            return None;
        };
        self.rest = self.rest.trim_start().strip_prefix(')')?;
        Some(match (a, b) {
            (Scalar(x), Scalar(y)) => Scalar(stepped(strategy, x, y)),
            (Length(x, 0.), Length(y, 0.)) => Length(stepped(strategy, x, y), 0.),
            (Angle(x), Angle(y)) => Angle(stepped(strategy, x, y)),
            (Time(x), Time(y)) => Time(stepped(strategy, x, y)),
            _ => return None,
        })
    }
    fn expr(&mut self, min: u8, depth: usize) -> Option<Quantity> {
        if depth > 64 {
            return None;
        }
        let s = self.rest.trim_start();
        let mut lhs = if self.allow_size && s.starts_with("size") {
            self.rest = &s[4..];
            // Type-check against a length, retaining the keyword for layout.
            Quantity::Length(1., 0.)
        } else if let Some(inner) = s.strip_prefix("calc(").or_else(|| s.strip_prefix('(')) {
            self.rest = inner;
            let n = self.expr(0, depth + 1)?;
            // CSS closes open function blocks at the end of a declaration.
            if !self.rest.trim().is_empty() {
                self.rest = self.rest.trim_start().strip_prefix(')')?;
            }
            n
        } else if let Some((name, inner)) = s
            .split_once('(')
            .filter(|(k, _)| matches!(*k, "min" | "max"))
        {
            self.rest = inner;
            let mut result = self.expr(0, depth + 1)?;
            while let Some(tail) = self.rest.trim_start().strip_prefix(',') {
                self.rest = tail;
                result = result.compare(self.expr(0, depth + 1)?, name == "min")?;
            }
            self.rest = self.rest.trim_start().strip_prefix(')')?;
            result
        } else if let Some((name, inner)) = s
            .split_once('(')
            .filter(|(name, _)| matches!(*name, "asin" | "acos" | "atan"))
        {
            self.rest = inner;
            let Quantity::Scalar(arg) = self.expr(0, depth + 1)? else {
                return None;
            };
            self.rest = self.rest.trim_start().strip_prefix(')')?;
            Quantity::Angle(match name {
                "asin" => arg.asin(),
                "acos" => arg.acos(),
                _ => arg.atan(),
            })
        } else if let Some(inner) = s.strip_prefix("atan2(") {
            use Quantity::*;
            self.rest = inner;
            let a = self.expr(0, depth + 1)?;
            self.rest = self.rest.trim_start().strip_prefix(',')?;
            let b = self.expr(0, depth + 1)?;
            self.rest = self.rest.trim_start().strip_prefix(')')?;
            Angle(match (a, b) {
                (Scalar(y), Scalar(x))
                | (Angle(y), Angle(x))
                | (Time(y), Time(x))
                | (Resolution(y), Resolution(x))
                | (Frequency(y), Frequency(x))
                | (Flex(y), Flex(x))
                | (Length(y, 0.), Length(x, 0.))
                | (Length(0., y), Length(0., x)) => y.atan2(x),
                _ => return None,
            })
        } else if let Some((name, inner)) = s
            .split_once('(')
            .filter(|(name, _)| matches!(*name, "pow" | "sqrt" | "hypot" | "exp" | "log"))
        {
            self.rest = inner;
            self.exponential(name, depth + 1)?
        } else if let Some((name, inner)) = s
            .split_once('(')
            .filter(|(k, _)| matches!(*k, "round" | "mod" | "rem"))
        {
            self.rest = inner;
            self.step_function(name, depth + 1)?
        } else if let Some(inner) = s.strip_prefix("progress(") {
            self.rest = inner;
            self.progress(depth + 1)?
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
        } else if let Some((name, inner)) = s
            .split_once('(')
            .filter(|(name, _)| matches!(*name, "abs" | "sign"))
        {
            self.rest = inner;
            let arg = self.expr(0, depth + 1)?;
            self.rest = self.rest.trim_start().strip_prefix(')')?;
            arg.sign_function(name == "abs")?
        } else if let Some(inner) = s.strip_prefix("clamp(") {
            self.rest = inner;
            let minimum = self.clamp_bound(depth + 1)?;
            self.rest = self.rest.trim_start().strip_prefix(',')?;
            let mut value = self.expr(0, depth + 1)?;
            self.rest = self.rest.trim_start().strip_prefix(',')?;
            let maximum = self.clamp_bound(depth + 1)?;
            self.rest = self.rest.trim_start().strip_prefix(')')?;
            // clamp(MIN, VAL, MAX) is max(MIN, min(VAL, MAX)).
            if let Some(bound) = maximum {
                value = value.compare(bound, true)?;
            }
            if let Some(bound) = minimum {
                value = value.compare(bound, false)?;
            }
            value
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
                u if u.eq_ignore_ascii_case("hz") => Quantity::Frequency(n),
                u if u.eq_ignore_ascii_case("khz") => Quantity::Frequency(n * 1000.),
                "dpi" => Quantity::Resolution(n / 96.),
                "dppx" | "x" => Quantity::Resolution(n),
                "dpcm" => Quantity::Resolution(n * 2.54 / 96.),
                "fr" => Quantity::Flex(n),
                "cqw" => Quantity::Length(
                    n * self.container_width.unwrap_or(self.metrics.vw) / 100.,
                    0.,
                ),
                "s" => Quantity::Time(n),
                "ms" => Quantity::Time(n / 1000.),
                "deg" => Quantity::Angle(n.to_radians()),
                "rad" => Quantity::Angle(n),
                "turn" => Quantity::Angle(n * std::f64::consts::TAU),
                "grad" => Quantity::Angle((n * 0.9).to_radians()),
                "%" => match self.basis {
                    Some(b) => Quantity::Length(n * b / 100., 0.),
                    None => Quantity::Length(0., n),
                },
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
            // CSS requires whitespace on both sides of binary + and -.
            // Unary signs and exponents were already consumed by numeric().
            if prec == 1 && (self.rest.len() == s.len() || !s[1..].starts_with(char::is_whitespace))
            {
                return None;
            }
            self.rest = &s[1..];
            lhs = lhs.combine(op, self.expr(prec + 1, depth + 1)?)?;
        }
        Some(lhs)
    }
}
pub(crate) fn parse(s: &str, metrics: Metrics) -> Option<Quantity> {
    parse_with_basis(s, metrics, None)
}
fn parse_with_basis(s: &str, metrics: Metrics, basis: Option<f64>) -> Option<Quantity> {
    parse_with_container(s, metrics, basis, basis)
}
// A container-relative length can occur in a calculation whose percentages
// are filter factors, independent of the container width.
pub(crate) fn parse_with_container(
    s: &str,
    metrics: Metrics,
    basis: Option<f64>,
    container_width: Option<f64>,
) -> Option<Quantity> {
    let s = s.trim().to_ascii_lowercase();
    let mut parser = Parser {
        allow_size: false,
        container_width,
        rest: &s,
        metrics,
        basis,
    };
    let q = parser.expr(0, 0)?;
    parser.rest.trim().is_empty().then_some(q)
}
pub(crate) fn fmt(n: f64) -> String {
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
/// A DOMMatrix has no element, container or viewport against which to
/// resolve relative units. Retain the CSS type until the caller knows
/// which dimension a transform argument requires.
#[derive(Clone, Copy)]
pub enum TransformValue {
    Number(f64),
    Pixels(f64),
    Radians(f64),
}
pub fn transform_value(input: &str) -> Option<TransformValue> {
    if input.contains('%') {
        return None;
    }
    let unavailable = f64::NAN;
    let metrics = Metrics {
        fs: unavailable,
        ch: None,
        lh: None,
        rfs: unavailable,
        vw: unavailable,
        vh: unavailable,
    };
    match parse(input, metrics)? {
        Quantity::Scalar(n) if n.is_finite() => Some(TransformValue::Number(n)),
        Quantity::Angle(n) if n.is_finite() => Some(TransformValue::Radians(n)),
        Quantity::Length(n, 0.) if n.is_finite() => Some(TransformValue::Pixels(n)),
        _ => None,
    }
}

/// Simplify constant lengths without substituting metrics for the element or viewport.
pub fn specified_clamp(input: &str) -> Option<String> {
    let clean = css::strip_comments(input);
    let value = clean.trim();
    if let Some(TransformValue::Pixels(n)) = transform_value(value) {
        return Some(format!("calc({}px)", fmt(n)));
    }
    // A calc() wrapping only an unresolved math function is redundant.
    let inner = value.strip_prefix("calc(")?.strip_suffix(')')?.trim();
    let mut parser = Parser {
        allow_size: false,
        container_width: None,
        basis: Some(1.),
        rest: inner,
        metrics: Metrics::default(),
    };
    // Parse one function, leaving any infix operator outside it untouched.
    if !matches!(parser.expr(u8::MAX, 0)?, Quantity::Length(..)) || !parser.rest.trim().is_empty() {
        return None;
    }
    Some(inner.to_string())
}

/// Serialize a specified <resolution [0,infinity]> without applying used-value
/// clamping to calculations. Relative math needs the element's context.
pub fn image_resolution(s: &str) -> Option<String> {
    if let Some((n, unit)) = numeric(s) {
        return (n.is_finite() && n >= 0. && matches!(unit, "x" | "dpi" | "dppx" | "dpcm"))
            .then(|| format!("{}{unit}", fmt(n)));
    }
    if !s.starts_with("calc(") || !s.ends_with(')') {
        return None;
    }
    let contextual = s.contains("sibling-index()") || s.contains("sibling-count()");
    // Both functions supply a number. Substitute a placeholder only to check
    // dimensional compatibility, retaining the original expression below.
    let typed = s
        .replace("sibling-index()", "1")
        .replace("sibling-count()", "1");
    let metrics = Metrics {
        fs: f64::NAN,
        rfs: f64::NAN,
        vw: f64::NAN,
        vh: f64::NAN,
        ch: None,
        lh: None,
    };
    let Quantity::Resolution(n) = parse(&typed, metrics)? else {
        return None;
    };
    if contextual || !n.is_finite() {
        return Some(s.into());
    }
    Some(format!("calc({}dppx)", fmt(n)))
}

pub fn valid(s: &str) -> bool {
    matches!(
        parse(s, Metrics::default()),
        Some(Quantity::Scalar(_) | Quantity::Length(_, _))
    )
}
/// A calc-size() argument must resolve to a length-percentage, never
/// a bare number, even for zero. Only the second argument may use size.
pub fn valid_size_term(s: &str, allow_size: bool) -> bool {
    let mut parser = Parser {
        allow_size,
        container_width: None,
        basis: Some(1.),
        rest: s,
        metrics: Metrics::default(),
    };
    matches!(parser.expr(0, 0), Some(Quantity::Length(..))) && parser.rest.trim().is_empty()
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
pub fn number(s: &str) -> Option<f64> {
    Metrics::default().number(s, None)
}
impl Metrics {
    pub(crate) fn number(self, s: &str, basis: Option<f32>) -> Option<f64> {
        let Quantity::Scalar(n) = parse_with_basis(s, self, basis.map(f64::from))? else {
            return None;
        };
        Some(n)
    }
}
pub fn compute(s: &str, metrics: Metrics) -> Option<String> {
    let (x, p) = match parse(s, metrics)? {
        Quantity::Frequency(_)
        | Quantity::Time(_)
        | Quantity::Angle(_)
        | Quantity::Flex(_)
        | Quantity::Resolution(_) => return None,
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
impl Metrics {
    pub fn dimension(self, name: &str, s: &str, basis: Option<f32>) -> Option<String> {
        match (name, parse_with_basis(s, self, basis.map(f64::from))?) {
            ("image-resolution", Quantity::Resolution(n)) if n >= 0. => {
                Some(format!("{}dppx", fmt(n)))
            }
            ("grid-template-rows" | "grid-template-columns", Quantity::Flex(n)) if n >= 0. => {
                Some(format!("{}fr", fmt(n)))
            }
            ("rotate", Quantity::Angle(n)) => Some(format!("{}deg", fmt(n.to_degrees()))),
            ("transition-delay", Quantity::Time(n)) => Some(format!("{}s", fmt(n))),
            _ => None,
        }
    }
}
/// Percentage steps are non-linear. Save the cascade's relative-unit metrics
/// and resolve each expression with the actual containing width during layout.
#[derive(Clone, Debug, PartialEq)]
pub struct MarginExpressions {
    pub uses_ch: bool,
    pub(crate) values: [Option<String>; 4],
    pub(crate) metrics: Metrics,
}
impl MarginExpressions {
    pub fn resolve(&self, i: usize, width: f32, ch: Option<f64>) -> Option<f32> {
        Metrics { ch, ..self.metrics }.length(self.values.get(i)?.as_deref()?, Some(width))
    }
}
/// Only fold progress expressions whose units have a context-independent
/// conversion. The result remains a calculation in specified CSS values.
pub fn specified_progress(input: &str) -> Option<String> {
    if !input.contains('(') {
        return None;
    }
    let s = input.trim().to_ascii_lowercase();
    if !s.contains("progress(") {
        return None;
    }
    if s.split(|c: char| !c.is_ascii_alphabetic()).any(|u| {
        matches!(
            u,
            "em" | "rem"
                | "ex"
                | "rex"
                | "ch"
                | "lh"
                | "rlh"
                | "cap"
                | "ic"
                | "vw"
                | "vh"
                | "vi"
                | "vb"
                | "vmin"
                | "vmax"
                | "cqw"
        )
    }) {
        return Some(input.trim().into());
    }
    let scale = s.strip_prefix("scale(").and_then(|s| s.strip_suffix(')'));
    let (n, suffix) = match parse(scale.unwrap_or(&s), Metrics::default())? {
        Quantity::Scalar(n) => (n, ""),
        Quantity::Length(n, 0.) => (n, "px"),
        Quantity::Time(n) => (n, "s"),
        Quantity::Angle(n) => (n.to_degrees(), "deg"),
        _ => return None,
    };
    let calc = format!("calc({}{suffix})", fmt(n));
    Some(if scale.is_some() {
        format!("scale({calc})")
    } else {
        calc
    })
}

#[test]
fn progress_is_a_typed_number() {
    assert_eq!(number("progress(2s, 1s, 3000ms)"), Some(0.5));
    assert_eq!(number("progress(2, 1, 1)"), Some(0.));
    assert_eq!(number("progress(no-clamp -1, 0, 2)"), Some(-0.5));
    assert_eq!(number("progress(1deg, 0s, 2deg)"), None);
    assert_eq!(number("progress(1, 0, 2, 3)"), None);
}
pub fn has_inverse_trig(v: &str) -> bool {
    ["asin(", "acos(", "atan(", "atan2("]
        .iter()
        .any(|f| v.contains(f))
}

pub fn has_sign(v: &str) -> bool {
    v.contains("abs(") || v.contains("sign(")
}
pub fn has_exponential(v: &str) -> bool {
    v.contains("pow(")
        || v.contains("sqrt(")
        || v.contains("hypot(")
        || v.contains("exp(")
        || v.contains("log(")
}
pub fn has_step_or_sign(v: &str) -> bool {
    has_exponential(v)
        || has_sign(v)
        || v.contains("round(")
        || v.contains("progress(")
        || v.contains("mod(")
        || v.contains("rem(")
        || v.contains("min(")
        || v.contains("max(")
}
impl Metrics {
    pub fn current(font_size: f32) -> Self {
        Self {
            ch: None,
            lh: None,
            fs: font_size.into(),
            rfs: crate::root_em().into(),
            vw: crate::assumed_viewport_width().into(),
            vh: crate::assumed_viewport_height().into(),
        }
    }
    pub fn length(self, s: &str, basis: Option<f32>) -> Option<f32> {
        let Quantity::Length(n, 0.) = parse_with_basis(s, self, basis.map(f64::from))? else {
            return None;
        };
        Some(if n.is_nan() {
            0.
        } else {
            n.clamp(f32::MIN as f64, f32::MAX as f64) as f32
        })
    }
}
#[test]
fn sign_and_absolute_value_keep_calculation_types() {
    assert_eq!(number("abs(-3)"), Some(3.));
    assert_eq!(number("sign(-2s)"), Some(-1.));
    assert_eq!(number("abs(-3px)"), None);
    assert_eq!(number("sign(1px + 2deg)"), None);
    assert_eq!(number("calc(1 / sign(-0deg))"), Some(f64::NEG_INFINITY));
    assert_eq!(number("calc(1 / abs(-0))"), Some(f64::INFINITY));
}
#[test]
fn stepped_values() {
    assert_eq!(number("round(-1.5)"), Some(-1.));
    assert_eq!(number("mod(-18,5)"), Some(2.));
    assert_eq!(number("rem(-18,5)"), Some(-3.));
    assert!(number("round(1,0)").unwrap().is_nan());
    assert!(number("round(1px,2)").is_none());
    assert!(number("mod(1,1s)").is_none());
}
#[test]
fn typed_division_requires_compatible_dimensions() {
    for expression in [
        "calc(1turn / 180deg)",
        "calc(1s / 500ms)",
        "calc(2dppx / 96dpi)",
        "calc(1kHz / 500Hz)",
    ] {
        assert_eq!(number(expression), Some(2.), "{expression}");
    }
    assert_eq!(number("calc(1s / 1hz)"), None);
}

#[test]
fn units_and_precedence() {
    let m = Metrics {
        ch: None,
        lh: None,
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

#[test]
fn exponentials_check_dimensions_and_propagate_special_values() {
    assert_eq!(number("sqrt(pow(3,2))"), Some(3.));
    assert_eq!(number("hypot(-2, 3, 6)"), Some(7.));
    assert!(number("pow(NaN,0)").unwrap().is_nan());
    assert!(number("hypot(infinity,NaN)").unwrap().is_nan());
    assert_eq!(number("calc(1 / pow(-0,3))"), Some(f64::NEG_INFINITY));
    for invalid in [
        "pow(2px, 3)",
        "pow(2, 3px)",
        "sqrt(4px)",
        "hypot(1s, 2px)",
        "hypot()",
        "sqrt(2, 3)",
    ] {
        assert!(parse(invalid, Metrics::default()).is_none(), "{invalid}");
    }
}
