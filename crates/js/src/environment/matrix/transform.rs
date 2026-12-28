//! Parse context-independent CSS transforms at DOM double precision.
use super::{Matrix, ALIASES};
use style::math::{transform_value, TransformValue::*};

fn length(s: &str) -> Option<f64> {
    match transform_value(s)? {
        Pixels(n) => Some(n),
        Number(0.) => Some(0.),
        _ => None,
    }
}
fn scalar(s: &str) -> Option<f64> {
    match transform_value(s)? {
        Number(n) => Some(n),
        _ => None,
    }
}
fn angle(s: &str) -> Option<f64> {
    match transform_value(s)? {
        Radians(n) => Some(n),
        Number(0.) => Some(0.),
        _ => None,
    }
}
fn function(name: &str, args: &[&str]) -> Option<Matrix> {
    let mut m = Matrix::default();
    let v = &mut m.values;
    match (name, args) {
        ("matrix", values) if values.len() == 6 => {
            for ((_, index), arg) in ALIASES.into_iter().zip(values) {
                v[index] = scalar(arg)?;
            }
        }
        ("matrix3d", values) if values.len() == 16 => {
            for (n, arg) in v.iter_mut().zip(values) {
                *n = scalar(arg)?;
            }
            m.is_2d = false;
        }
        ("translate" | "translatex", [x]) => v[12] = length(x)?,
        ("translatey", [y]) => v[13] = length(y)?,
        ("translatez", [z]) => {
            v[14] = length(z)?;
            m.is_2d = false;
        }
        ("translate", [x, y]) => {
            v[12] = length(x)?;
            v[13] = length(y)?;
        }
        ("translate3d", [x, y, z]) => {
            v[12] = length(x)?;
            v[13] = length(y)?;
            v[14] = length(z)?;
            m.is_2d = false;
        }
        ("scale", [a]) => {
            v[0] = scalar(a)?;
            v[5] = v[0];
        }
        ("scale", [a, b]) => {
            v[0] = scalar(a)?;
            v[5] = scalar(b)?;
        }
        ("scalex", [a]) => v[0] = scalar(a)?,
        ("scaley", [b]) => v[5] = scalar(b)?,
        ("scalez", [c]) => {
            v[10] = scalar(c)?;
            m.is_2d = false;
        }
        ("scale3d", [a, b, c]) => {
            v[0] = scalar(a)?;
            v[5] = scalar(b)?;
            v[10] = scalar(c)?;
            m.is_2d = false;
        }
        ("rotate" | "rotatex" | "rotatey" | "rotatez", [a]) => {
            let (s, c) = angle(a)?.sin_cos();
            let (x, y) = match name {
                "rotatex" => (1, 2),
                "rotatey" => (2, 0),
                _ => (0, 1),
            };
            v[5 * x] = c;
            v[5 * y] = c;
            v[4 * x + y] = s;
            v[4 * y + x] = -s;
            m.is_2d = name == "rotate";
        }
        ("skew" | "skewx", [a]) => v[4] = angle(a)?.tan(),
        ("skewy", [b]) => v[1] = angle(b)?.tan(),
        ("skew", [a, b]) => {
            v[4] = angle(a)?.tan();
            v[1] = angle(b)?.tan();
        }
        ("perspective", [a]) => {
            let distance = length(a)?;
            if distance < 0. {
                return None;
            }
            v[11] = -1. / distance.max(1.);
            m.is_2d = false;
        }
        _ => return None,
    }
    Some(m)
}

pub(super) fn parse(css: &str) -> Option<Matrix> {
    let mut result = Matrix::default();
    let normalized = css::strip_comments(css).to_ascii_lowercase();
    let mut rest = normalized.trim();
    if css.is_empty() || rest == "none" {
        return Some(result);
    }
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let (name, body) = rest.split_once('(')?;
        let mut depth = 0usize;
        let mut start = 0;
        let mut args = Vec::new();
        let mut tail = None;
        for (i, c) in body.char_indices() {
            match c {
                '(' => depth += 1,
                ')' if depth > 0 => depth -= 1,
                ',' | ')' if depth == 0 => {
                    args.push(body[start..i].trim());
                    start = i + 1;
                    if c == ')' {
                        tail = Some(&body[start..]);
                        break;
                    }
                }
                _ => {}
            }
        }
        rest = tail?.trim_start();
        result = result.product(function(name, &args)?);
    }
    Some(result)
}

impl Matrix {
    pub(super) fn product(self, rhs: Matrix) -> Matrix {
        let mut out = Matrix {
            values: [0.; 16],
            is_2d: self.is_2d && rhs.is_2d,
        };
        for (i, n) in out.values.iter_mut().enumerate() {
            let (col, row) = (i / 4, i % 4);
            *n = (0..4)
                .map(|k| self.values[4 * k + row] * rhs.values[4 * col + k])
                .sum();
        }
        out
    }
}
