//! Canvas paths store device coordinates as they are appended. The pen
//! remains in user coordinates for interpolation of subsequent curves.
use super::*;
use std::f64::consts::TAU;

pub(super) type Point = [f64; 2];
pub(super) type Rect = [f64; 4];
pub(super) type Lines = Vec<Vec<Point>>;

#[derive(Clone, Copy)]
pub(super) struct Matrix(pub [f64; 6]);
impl Default for Matrix {
    fn default() -> Self {
        Self([1., 0., 0., 1., 0., 0.])
    }
}
impl Matrix {
    fn append(&mut self, [a, b, c, d, e, f]: [f64; 6]) {
        let [x, y, z, w, u, v] = self.0;
        self.0 = [
            x * a + z * b,
            y * a + w * b,
            x * c + z * d,
            y * c + w * d,
            x * e + z * f + u,
            y * e + w * f + v,
        ];
    }
    pub fn apply(self, x: f64, y: f64) -> Point {
        let [a, b, c, d, e, f] = self.0;
        [a * x + c * y + e, b * x + d * y + f]
    }
    pub fn quad(self, [x, y, w, h]: Rect) -> Vec<Point> {
        vec![
            self.apply(x, y),
            self.apply(x + w, y),
            self.apply(x + w, y + h),
            self.apply(x, y + h),
        ]
    }
    pub fn scale(self) -> f64 {
        let [a, b, c, d, ..] = self.0;
        let scale = (a * d - b * c).abs().sqrt();
        if scale > 0. {
            scale
        } else {
            1.
        }
    }
}

#[derive(Default, Clone)]
pub(super) struct Path {
    lines: Lines,
    current: Vec<Point>,
    pen: Point,
    start: Point,
}
impl Path {
    pub(super) fn lines(&self) -> Lines {
        let mut lines = self.lines.clone();
        if !self.current.is_empty() {
            lines.push(self.current.clone());
        }
        lines
    }
    pub(super) fn append(&mut self, lines: Lines) {
        for line in lines {
            if let Some(&first) = line.first() {
                self.flush();
                self.start = first;
                self.pen = *line.last().unwrap();
                self.current = line;
            }
        }
    }
    fn flush(&mut self) {
        if !self.current.is_empty() {
            self.lines.push(std::mem::take(&mut self.current));
        }
    }
    fn add(&mut self, m: Matrix, x: f64, y: f64) {
        self.current.push(m.apply(x, y));
        self.pen = [x, y];
    }
    fn clip(&mut self, old: Option<Rect>) -> Option<Rect> {
        // The software renderer accepts an axis-aligned clip rectangle.
        self.flush();
        let mut left = f64::INFINITY;
        let mut top = f64::INFINITY;
        let mut right = f64::NEG_INFINITY;
        let mut bottom = f64::NEG_INFINITY;
        for &[x, y] in self.lines.iter().flatten() {
            left = left.min(x);
            top = top.min(y);
            right = right.max(x);
            bottom = bottom.max(y);
        }
        if !left.is_finite() {
            return old;
        }
        if let Some([x, y, w, h]) = old {
            left = left.max(x);
            top = top.max(y);
            right = right.min(x + w);
            bottom = bottom.min(y + h);
        }
        Some([left, top, (right - left).max(0.), (bottom - top).max(0.)])
    }
    fn curve(&mut self, m: Matrix, points: &[Point]) {
        let p = self.pen;
        for i in 1..=16 {
            let t = i as f64 / 16.;
            let u = 1. - t;
            let axis = |k: usize| match points {
                [a, b] => u * u * p[k] + 2. * u * t * a[k] + t * t * b[k],
                [a, b, c] => {
                    u * u * u * p[k]
                        + 3. * u * u * t * a[k]
                        + 3. * u * t * t * b[k]
                        + t * t * t * c[k]
                }
                _ => unreachable!(),
            };
            self.add(m, axis(0), axis(1));
        }
    }
    fn round_rect(&mut self, m: Matrix, [x, y, w, h]: Rect, mut radii: [Point; 4]) {
        // Reduce all radii together until each pair fits its shared edge.
        let mut scale = 1f64;
        for (i, edge) in [w.abs(), h.abs(), w.abs(), h.abs()].into_iter().enumerate() {
            let sum = radii[i][i % 2] + radii[(i + 1) % 4][i % 2];
            if sum > edge {
                scale = scale.min(edge / sum);
            }
        }
        for r in &mut radii {
            r[0] *= scale * w.signum();
            r[1] *= scale * h.signum();
        }
        self.flush();
        self.add(m, x + radii[0][0], y);
        // Signed radii reflect each corner and preserve winding when an
        // axis runs backwards. Reuse the path's elliptical arc flattening.
        let quarter = TAU / 4.;
        for (i, [cx, cy], dx, dy) in [
            (1, [x + w, y], -1., 1.),
            (2, [x + w, y + h], -1., -1.),
            (3, [x, y + h], 1., -1.),
            (0, [x, y], 1., 1.),
        ] {
            let [rx, ry] = radii[i];
            if rx == 0. && ry == 0. {
                self.add(m, cx, cy);
            } else {
                let start = (i as f64 - 2.) * quarter;
                self.ellipse(
                    m,
                    [
                        cx + rx * dx,
                        cy + ry * dy,
                        rx,
                        ry,
                        0.,
                        start,
                        start + quarter,
                    ],
                    false,
                );
            }
        }
        // Close the outline exactly despite trigonometric rounding, then
        // start a separate subpath at the unrounded origin.
        let first = self.current[0];
        *self.current.last_mut().unwrap() = first;
        // Coincident corners on zero-width or zero-height rectangles
        // contribute no stroke and must not introduce isolated dots.
        self.current.dedup();
        self.flush();
        self.start = [x, y];
        self.add(m, x, y);
    }
    fn ellipse(&mut self, m: Matrix, [x, y, rx, ry, rotation, start, end]: [f64; 7], ccw: bool) {
        let mut span = end - start;
        if ccw && span > 0. {
            span -= TAU
        } else if !ccw && span < 0. {
            span += TAU
        }
        let (sr, cr) = rotation.sin_cos();
        for i in 0..=24 {
            let (s, c) = (start + span * (i as f64 / 24.)).sin_cos();
            let (ex, ey) = (c * rx, s * ry);
            self.add(m, x + ex * cr - ey * sr, y + ex * sr + ey * cr);
        }
    }
}
fn radius(ctx: &mut Ctx, value: &Value) -> Js<Point> {
    if value.as_obj().is_none() {
        return if matches!(value, Undefined | Null) {
            Ok([0.; 2])
        } else {
            Ok([ctx.coerce_number(value)?; 2])
        };
    }
    let mut point = [0.; 2];
    for (axis, key) in point.iter_mut().zip(["x", "y"]) {
        let v = ctx.member_get(value, key)?;
        if !matches!(v, Undefined) {
            *axis = ctx.coerce_number(&v)?;
        }
    }
    Ok(point)
}

/// A single number or DOMPointInit, or a sequence using CSS corner order.
/// Iterator methods and dictionary getters may re-enter the drawing context.
fn corners(ctx: &mut Ctx, value: &Value) -> Js<Option<[Point; 4]>> {
    let mut points = [[0.; 2]; 4];
    let mut count = 0;
    let iterator = if value.as_obj().is_some() {
        let symbol = global(ctx, "Symbol")?;
        let key = ctx.member_get(&symbol, "iterator")?;
        collections::reflect(ctx, "get", &[value.clone(), key])?
    } else {
        Undefined
    };
    if matches!(iterator, Undefined | Null) {
        points.fill(radius(ctx, value)?);
    } else {
        let it = ctx.invoke(iterator, value.clone(), &[])?;
        let next = ctx.member_get(&it, "next")?;
        loop {
            let result = ctx.invoke(next.clone(), it.clone(), &[])?;
            if result.as_obj().is_none() {
                return Err(ctx.make_error("TypeError", "Expected an iterator result"));
            }
            if ctx.member_get(&result, "done")?.boolean_value(ctx) {
                break;
            }
            if count == 4 {
                return Err(ctx.make_error("RangeError", "Expected at most four radii"));
            }
            let item = ctx.member_get(&result, "value")?;
            points[count] = radius(ctx, &item)?;
            count += 1;
        }
        match count {
            0 => return Err(ctx.make_error("RangeError", "Expected at least one radius")),
            1 => points = [points[0]; 4],
            2 => points = [points[0], points[1], points[0], points[1]],
            3 => points[3] = points[1],
            _ => {}
        }
    }
    for n in points.iter().flatten() {
        if !n.is_finite() {
            return Ok(None);
        }
        if *n < 0. {
            return Err(ctx.make_error("RangeError", "Negative corner radius"));
        }
    }
    Ok(Some(points))
}
pub(super) const METHODS: &[(&str, usize)] = &[
    ("translate", 2),
    ("scale", 2),
    ("rotate", 1),
    ("transform", 6),
    ("setTransform", 6),
    ("resetTransform", 0),
    ("getTransform", 0),
    ("beginPath", 0),
    ("clip", 0),
];
pub(super) const PATH_METHODS: &[(&str, usize)] = &[
    ("closePath", 0),
    ("moveTo", 2),
    ("lineTo", 2),
    ("rect", 4),
    ("roundRect", 4),
    ("arc", 6),
    ("ellipse", 8),
    ("arcTo", 5),
    ("quadraticCurveTo", 4),
    ("bezierCurveTo", 6),
];
pub(super) fn apply(ctx: &mut Ctx, data: &Shared, op: &str, args: &[Value]) -> Js {
    if op == "getTransform" {
        let m = data.borrow().state.m;
        return matrix::dictionary::canvas_matrix(ctx, m.0);
    }
    // Coerce arguments before borrowing state. valueOf can call this same context.
    let mut v = [0.; 7];
    if op == "setTransform" && args.len() <= 1 {
        v[..6].copy_from_slice(&matrix::dictionary::affine(ctx, arg(args, 0))?);
    } else {
        if op == "setTransform" && args.len() < 6 {
            return Err(ctx.make_error("TypeError", "Expected a dictionary or six numbers"));
        }
        let n = match op {
            "ellipse" => 7,
            "arc" => 5,
            "arcTo" => 4,
            _ => {
                METHODS
                    .iter()
                    .chain(PATH_METHODS)
                    .find(|(k, _)| *k == op)
                    .unwrap()
                    .1
            }
        };
        for (i, x) in v.iter_mut().enumerate().take(n) {
            *x = ctx.coerce_number(arg(args, i))?;
        }
    }
    let ccw = match op {
        "arc" => arg(args, 5).boolean_value(ctx),
        "ellipse" => arg(args, 7).boolean_value(ctx),
        _ => false,
    };
    let [a, b, c, d, e, f, _] = v;
    if op == "roundRect" {
        let rect = [a, b, c, d];
        if rect.iter().all(|n| n.is_finite()) {
            if let Some(radii) = corners(ctx, arg(args, 4))? {
                let mut drawing = data.borrow_mut();
                let m = drawing.state.m;
                drawing.path.round_rect(m, rect, radii);
            }
        }
        return Ok(Undefined);
    }
    if op == "clip" {
        let m = data.borrow().state.m;
        if let Some(lines) = path2d::transformed(ctx, arg(args, 0), m) {
            let mut path = Path {
                lines,
                ..Path::default()
            };
            let mut drawing = data.borrow_mut();
            drawing.state.clip = path.clip(drawing.state.clip);
            return Ok(Undefined);
        }
    }
    let mut drawing = data.borrow_mut();
    let Drawing { state, path, .. } = &mut *drawing;
    let m = state.m;
    match op {
        "translate" => state.m.append([1., 0., 0., 1., zero(a), zero(b)]),
        "scale" => state.m.append([zero(a), 0., 0., zero(b), 0., 0.]),
        "rotate" => {
            let (s, c) = a.sin_cos();
            state.m.append([c, s, -s, c, 0., 0.]);
        }
        "transform" => state.m.append([a, b, c, d, e, f]),
        "setTransform" => {
            if v.iter().all(|n| n.is_finite()) {
                state.m = Matrix([a, b, c, d, e, f])
            }
        }
        "resetTransform" => state.m = Matrix::default(),
        "beginPath" => {
            path.lines.clear();
            path.current.clear();
        }
        "closePath" => {
            if !path.current.is_empty() {
                path.add(m, path.start[0], path.start[1])
            }
        }
        "moveTo" | "lineTo" | "arcTo" => {
            if op == "moveTo" {
                path.flush()
            }
            if path.current.is_empty() {
                path.start = [a, b]
            }
            path.add(m, a, b);
            if op == "arcTo" {
                path.add(m, c, d);
            }
        }
        "rect" => {
            path.flush();
            for [x, y] in [[a, b], [a + c, b], [a + c, b + d], [a, b + d], [a, b]] {
                path.add(m, x, y)
            }
            path.flush();
        }
        "arc" => path.ellipse(m, [a, b, c, c, 0., d, e], ccw),
        "ellipse" => {
            v[4] = zero(e);
            path.ellipse(m, v, ccw)
        }
        "quadraticCurveTo" => path.curve(m, &[[a, b], [c, d]]),
        "bezierCurveTo" => path.curve(m, &[[a, b], [c, d], [e, f]]),
        "clip" => state.clip = path.clip(state.clip),
        _ => unreachable!(),
    }
    Ok(Undefined)
}
