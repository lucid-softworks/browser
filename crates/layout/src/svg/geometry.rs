//! SVG geometry shared by the DOM and software rasterizer.
use super::parse_numbers;
/// Segments used to flatten a full circle/ellipse; fractions used for arcs/curves scale from this.
const CIRCLE_SEGMENTS: usize = 64;
const CURVE_SEGMENTS: usize = 24;

// ----------------------------------------------------------------------------------------------
// Affine transform (2x3): maps (x,y) -> (a*x + c*y + e, b*x + d*y + f).
// ----------------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct Affine {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Affine {
    pub fn identity() -> Self {
        Affine {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            e: 0.0,
            f: 0.0,
        }
    }
    pub fn translate(tx: f32, ty: f32) -> Self {
        Affine {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            e: tx,
            f: ty,
        }
    }
    pub fn scale(sx: f32, sy: f32) -> Self {
        Affine {
            a: sx,
            b: 0.0,
            c: 0.0,
            d: sy,
            e: 0.0,
            f: 0.0,
        }
    }
    /// Matrix product `self ∘ other`: `other` is the *inner* (applied first) transform, `self` the
    /// outer. So `m.then(child)` composes the child transform inside `m` — a point is mapped by
    /// `child` then by `m`. Chaining a left-to-right SVG transform list as `m = m.then(t)` therefore
    /// makes the leftmost transform outermost (applied last), matching SVG semantics.
    pub fn then(self, o: Affine) -> Affine {
        Affine {
            a: self.a * o.a + self.c * o.b,
            b: self.b * o.a + self.d * o.b,
            c: self.a * o.c + self.c * o.d,
            d: self.b * o.c + self.d * o.d,
            e: self.a * o.e + self.c * o.f + self.e,
            f: self.b * o.e + self.d * o.f + self.f,
        }
    }
    pub fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }
    /// Approximate uniform scale factor (for mapping stroke-width user→device).
    pub fn mean_scale(&self) -> f32 {
        let sx = (self.a * self.a + self.b * self.b).sqrt();
        let sy = (self.c * self.c + self.d * self.d).sqrt();
        ((sx + sy) * 0.5).max(1e-4)
    }
}

// ----------------------------------------------------------------------------------------------
// Transform attribute parser: translate / scale / rotate / matrix / skewX / skewY (chained L→R).
// ----------------------------------------------------------------------------------------------

pub fn parse_transform(s: &str) -> Affine {
    let mut m = Affine::identity();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // read function name
        while i < bytes.len() && !bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphabetic()) {
            i += 1;
        }
        if name_start == i {
            break;
        }
        let name = &s[name_start..i];
        // read '(' ... ')'
        while i < bytes.len() && bytes[i] != b'(' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        i += 1; // (
        let args_start = i;
        while i < bytes.len() && bytes[i] != b')' {
            i += 1;
        }
        let args = &s[args_start..i.min(s.len())];
        i += 1; // )

        // Unlike path data, SVG matrices require six unitless numbers
        // separated by commas or whitespace. One invalid component makes
        // the entire transform attribute invalid, including later functions.
        if name == "matrix" {
            let mut values = args.split(',').flat_map(str::split_ascii_whitespace);
            let mut matrix = [0.; 6];
            for value in &mut matrix {
                let Some(n) = values
                    .next()
                    .and_then(|v| v.parse::<f32>().ok())
                    .filter(|n| n.is_finite())
                else {
                    return Affine::identity();
                };
                *value = n;
            }
            if i > bytes.len()
                || values.next().is_some()
                || args.split(',').any(|s| s.trim().is_empty())
            {
                return Affine::identity();
            }
            let [a, b, c, d, e, f] = matrix;
            m = m.then(Affine { a, b, c, d, e, f });
            continue;
        }
        let nums = parse_numbers(args);
        let t = match name {
            "translate" => {
                let tx = nums.first().copied().unwrap_or(0.0);
                let ty = nums.get(1).copied().unwrap_or(0.0);
                Affine::translate(tx, ty)
            }
            "scale" => {
                let sx = nums.first().copied().unwrap_or(1.0);
                let sy = nums.get(1).copied().unwrap_or(sx);
                Affine::scale(sx, sy)
            }
            "rotate" => {
                let deg = nums.first().copied().unwrap_or(0.0);
                let (sin, cos) = deg.to_radians().sin_cos();
                let rot = Affine {
                    a: cos,
                    b: sin,
                    c: -sin,
                    d: cos,
                    e: 0.0,
                    f: 0.0,
                };
                if nums.len() >= 3 {
                    // rotate(angle, cx, cy) = translate(cx,cy) rotate translate(-cx,-cy)
                    let (cx, cy) = (nums[1], nums[2]);
                    Affine::translate(cx, cy)
                        .then(rot)
                        .then(Affine::translate(-cx, -cy))
                } else {
                    rot
                }
            }
            "skewx" | "skewX" => {
                let t = nums.first().copied().unwrap_or(0.0).to_radians().tan();
                Affine {
                    a: 1.0,
                    b: 0.0,
                    c: t,
                    d: 1.0,
                    e: 0.0,
                    f: 0.0,
                }
            }
            "skewy" | "skewY" => {
                let t = nums.first().copied().unwrap_or(0.0).to_radians().tan();
                Affine {
                    a: 1.0,
                    b: t,
                    c: 0.0,
                    d: 1.0,
                    e: 0.0,
                    f: 0.0,
                }
            }
            _ => Affine::identity(),
        };
        m = m.then(t);
    }
    m
}

// ----------------------------------------------------------------------------------------------
// Path `d` parser → list of subpaths (each a polyline of user-space points). Curves/arcs flattened.
// ----------------------------------------------------------------------------------------------

struct PathParser<'a> {
    b: &'a [u8],
    s: &'a str,
    i: usize,
}

impl<'a> PathParser<'a> {
    fn new(s: &'a str) -> Self {
        PathParser {
            b: s.as_bytes(),
            s,
            i: 0,
        }
    }
    fn skip_sep(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b',' | b'\t' | b'\n' | b'\r')
        {
            self.i += 1;
        }
    }
    fn num(&mut self) -> Option<f32> {
        self.number()?.parse().ok()
    }
    fn number(&mut self) -> Option<&'a str> {
        self.skip_sep();
        let start = self.i;
        if self.i < self.b.len() && (self.b[self.i] == b'-' || self.b[self.i] == b'+') {
            self.i += 1;
        }
        // Consume digits and at most ONE decimal point: in SVG path data numbers may be packed
        // without separators, where a second `.` begins a new number (e.g. `.78.16` = 0.78, 0.16).
        let mut seen = false;
        let mut seen_dot = false;
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if c.is_ascii_digit() {
                self.i += 1;
                seen = true;
            } else if c == b'.' && !seen_dot {
                seen_dot = true;
                self.i += 1;
                seen = true;
            } else {
                break;
            }
        }
        if seen && self.i < self.b.len() && (self.b[self.i] == b'e' || self.b[self.i] == b'E') {
            self.i += 1;
            if self.i < self.b.len() && (self.b[self.i] == b'-' || self.b[self.i] == b'+') {
                self.i += 1;
            }
            while self.i < self.b.len() && self.b[self.i].is_ascii_digit() {
                self.i += 1;
            }
        }
        if !seen {
            return None;
        }
        Some(&self.s[start..self.i])
    }
    /// A flag is a single `0`/`1` (arc large/sweep flags can be written without separators).
    fn flag(&mut self) -> Option<f32> {
        self.skip_sep();
        if self.i < self.b.len() && (self.b[self.i] == b'0' || self.b[self.i] == b'1') {
            let v = (self.b[self.i] - b'0') as f32;
            self.i += 1;
            Some(v)
        } else {
            self.num()
        }
    }
    fn peek_cmd(&mut self) -> Option<u8> {
        self.skip_sep();
        if self.i < self.b.len() && self.b[self.i].is_ascii_alphabetic() {
            Some(self.b[self.i])
        } else {
            None
        }
    }
}

/// Unflattened SVG path commands for the DOM. Preserve the original coordinate
/// mode and precision, and stop at the first incomplete command.
#[derive(Clone, Debug)]
pub struct PathSegment {
    pub command: u8,
    pub values: Vec<f64>,
}

pub fn path_segments(d: &str) -> Vec<PathSegment> {
    parse_segments(d, false)
}

/// CSS path() rejects the entire value if a command is incomplete, while
/// SVG renders the successfully parsed prefix.
pub fn css_path_segments(d: &str) -> Option<Vec<PathSegment>> {
    let d = d.trim();
    if !d.starts_with(['M', 'm']) || d.ends_with(',') {
        return None;
    }
    let path = parse_segments(d, true);
    (!path.is_empty()).then_some(path)
}

fn parse_segments(d: &str, strict: bool) -> Vec<PathSegment> {
    let mut p = PathParser::new(d);
    let mut cmd = 0;
    let mut out = Vec::new();
    while p.i < p.b.len() {
        if let Some(c) = p.peek_cmd() {
            cmd = c;
            p.i += 1;
        }
        let count = match cmd.to_ascii_uppercase() {
            b'M' | b'L' | b'T' => 2,
            b'H' | b'V' => 1,
            b'C' => 6,
            b'S' | b'Q' => 4,
            b'A' => 7,
            b'Z' => 0,
            _ if strict => return Vec::new(),
            _ => break,
        };
        let mut values = Vec::with_capacity(count);
        for i in 0..count {
            let value = if count == 7 && matches!(i, 3 | 4) {
                if strict {
                    p.skip_sep();
                    if !matches!(p.b.get(p.i), Some(b'0' | b'1')) {
                        return Vec::new();
                    }
                }
                p.flag().map(f64::from)
            } else {
                p.number().and_then(|v| v.parse::<f64>().ok())
            };
            let Some(v) = value.filter(|v| v.is_finite()) else {
                if strict {
                    return Vec::new();
                }
                return out;
            };
            values.push(v);
        }
        out.push(PathSegment {
            command: cmd,
            values,
        });
        cmd = match cmd {
            b'M' => b'L',
            b'm' => b'l',
            b'Z' | b'z' => 0,
            _ => cmd,
        };
    }
    out
}

/// Flatten a path's `d` into device-space subpaths and a parallel `closed` flag list.
#[allow(unused_assignments)] // the macro resets `cur_closed` after the final (loop-exit) finish!()
pub fn flatten_path(d: &str, m: &Affine) -> (Vec<Vec<(f32, f32)>>, Vec<bool>) {
    let mut subpaths: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut closed: Vec<bool> = Vec::new();
    let mut cur: Vec<(f32, f32)> = Vec::new();
    let mut cur_closed = false;
    // User-space cursor + subpath start + last control points (for S/T smoothing).
    let mut px = 0.0f32;
    let mut py = 0.0f32;
    let mut start_x = 0.0f32;
    let mut start_y = 0.0f32;
    let mut last_c: Option<(f32, f32)> = None; // last cubic 2nd control
    let mut last_q: Option<(f32, f32)> = None; // last quad control

    let push = |cur: &mut Vec<(f32, f32)>, m: &Affine, x: f32, y: f32| {
        cur.push(m.apply(x, y));
    };
    macro_rules! finish {
        () => {
            if !cur.is_empty() {
                subpaths.push(std::mem::take(&mut cur));
                closed.push(cur_closed);
            } else {
                cur.clear();
            }
            cur_closed = false;
        };
    }

    let mut p = PathParser::new(d);
    let mut cmd = 0u8;
    loop {
        let next = p.peek_cmd();
        if let Some(c) = next {
            cmd = c;
            p.i += 1;
        } else if cmd == 0 || p.i >= p.b.len() {
            // No new command letter and either nothing parsed yet or input exhausted: stop. (This
            // also terminates after a trailing `Z`, whose branch consumes no coordinates.)
            break;
        }
        let rel = cmd.is_ascii_lowercase();
        match cmd.to_ascii_uppercase() {
            b'M' => {
                let x = match p.num() {
                    Some(v) => v,
                    None => break,
                };
                let y = p.num().unwrap_or(0.0);
                finish!();
                px = if rel { px + x } else { x };
                py = if rel { py + y } else { y };
                start_x = px;
                start_y = py;
                push(&mut cur, m, px, py);
                last_c = None;
                last_q = None;
                // Subsequent coordinate pairs after M are implicit L.
                cmd = if rel { b'l' } else { b'L' };
            }
            b'L' => {
                let x = match p.num() {
                    Some(v) => v,
                    None => break,
                };
                let y = p.num().unwrap_or(0.0);
                px = if rel { px + x } else { x };
                py = if rel { py + y } else { y };
                push(&mut cur, m, px, py);
                last_c = None;
                last_q = None;
            }
            b'H' => {
                let x = match p.num() {
                    Some(v) => v,
                    None => break,
                };
                px = if rel { px + x } else { x };
                push(&mut cur, m, px, py);
                last_c = None;
                last_q = None;
            }
            b'V' => {
                let y = match p.num() {
                    Some(v) => v,
                    None => break,
                };
                py = if rel { py + y } else { y };
                push(&mut cur, m, px, py);
                last_c = None;
                last_q = None;
            }
            b'C' | b'S' => {
                let (x1, y1) = if cmd.eq_ignore_ascii_case(&b'C') {
                    let x1 = match p.num() {
                        Some(v) => v,
                        None => break,
                    };
                    let y1 = p.num().unwrap_or(0.0);
                    let x1 = if rel { px + x1 } else { x1 };
                    let y1 = if rel { py + y1 } else { y1 };
                    (x1, y1)
                } else {
                    // S: reflect last cubic control about current point.
                    match last_c {
                        Some((cx, cy)) => (2.0 * px - cx, 2.0 * py - cy),
                        None => (px, py),
                    }
                };
                let x2 = match p.num() {
                    Some(v) => v,
                    None => break,
                };
                let y2 = p.num().unwrap_or(0.0);
                let ex = p.num().unwrap_or(0.0);
                let ey = p.num().unwrap_or(0.0);
                let x2 = if rel { px + x2 } else { x2 };
                let y2 = if rel { py + y2 } else { y2 };
                let ex = if rel { px + ex } else { ex };
                let ey = if rel { py + ey } else { ey };
                flatten_cubic(&mut cur, m, px, py, x1, y1, x2, y2, ex, ey);
                last_c = Some((x2, y2));
                last_q = None;
                px = ex;
                py = ey;
            }
            b'Q' | b'T' => {
                let (cx, cy) = if cmd.eq_ignore_ascii_case(&b'Q') {
                    let cx = match p.num() {
                        Some(v) => v,
                        None => break,
                    };
                    let cy = p.num().unwrap_or(0.0);
                    let cx = if rel { px + cx } else { cx };
                    let cy = if rel { py + cy } else { cy };
                    (cx, cy)
                } else {
                    match last_q {
                        Some((qx, qy)) => (2.0 * px - qx, 2.0 * py - qy),
                        None => (px, py),
                    }
                };
                let ex = match p.num() {
                    Some(v) => v,
                    None => break,
                };
                let ey = p.num().unwrap_or(0.0);
                let ex = if rel { px + ex } else { ex };
                let ey = if rel { py + ey } else { ey };
                flatten_quad(&mut cur, m, px, py, cx, cy, ex, ey);
                last_q = Some((cx, cy));
                last_c = None;
                px = ex;
                py = ey;
            }
            b'A' => {
                let rx = match p.num() {
                    Some(v) => v,
                    None => break,
                };
                let ry = p.num().unwrap_or(0.0);
                let xrot = p.num().unwrap_or(0.0);
                let large = p.flag().unwrap_or(0.0) != 0.0;
                let sweep = p.flag().unwrap_or(0.0) != 0.0;
                let ex = p.num().unwrap_or(0.0);
                let ey = p.num().unwrap_or(0.0);
                let ex = if rel { px + ex } else { ex };
                let ey = if rel { py + ey } else { ey };
                flatten_arc(&mut cur, m, px, py, rx, ry, xrot, large, sweep, ex, ey);
                last_c = None;
                last_q = None;
                px = ex;
                py = ey;
            }
            b'Z' => {
                cur_closed = true;
                px = start_x;
                py = start_y;
                finish!();
                last_c = None;
                last_q = None;
                // A close command has no implicit numeric repetition. Require a new
                // command to make progress even when the input is malformed.
                cmd = 0;
            }
            _ => {
                // Unknown command: stop to avoid an infinite loop.
                break;
            }
        }
    }
    finish!();
    (subpaths, closed)
}

fn flatten_cubic(
    cur: &mut Vec<(f32, f32)>,
    m: &Affine,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    x3: f32,
    y3: f32,
) {
    for k in 1..=CURVE_SEGMENTS {
        let t = k as f32 / CURVE_SEGMENTS as f32;
        let mt = 1.0 - t;
        let x = mt * mt * mt * x0 + 3.0 * mt * mt * t * x1 + 3.0 * mt * t * t * x2 + t * t * t * x3;
        let y = mt * mt * mt * y0 + 3.0 * mt * mt * t * y1 + 3.0 * mt * t * t * y2 + t * t * t * y3;
        cur.push(m.apply(x, y));
    }
}

fn flatten_quad(
    cur: &mut Vec<(f32, f32)>,
    m: &Affine,
    x0: f32,
    y0: f32,
    cx: f32,
    cy: f32,
    x1: f32,
    y1: f32,
) {
    for k in 1..=CURVE_SEGMENTS {
        let t = k as f32 / CURVE_SEGMENTS as f32;
        let mt = 1.0 - t;
        let x = mt * mt * x0 + 2.0 * mt * t * cx + t * t * x1;
        let y = mt * mt * y0 + 2.0 * mt * t * cy + t * t * y1;
        cur.push(m.apply(x, y));
    }
}

/// Flatten an SVG elliptical arc (endpoint parameterization → center parameterization → segments).
#[allow(clippy::too_many_arguments)]
fn flatten_arc(
    cur: &mut Vec<(f32, f32)>,
    m: &Affine,
    x0: f32,
    y0: f32,
    mut rx: f32,
    mut ry: f32,
    xrot_deg: f32,
    large: bool,
    sweep: bool,
    x1: f32,
    y1: f32,
) {
    if (x0 - x1).abs() < 1e-6 && (y0 - y1).abs() < 1e-6 {
        return;
    }
    if rx.abs() < 1e-6 || ry.abs() < 1e-6 {
        cur.push(m.apply(x1, y1)); // degenerate => straight line
        return;
    }
    rx = rx.abs();
    ry = ry.abs();
    let phi = xrot_deg.to_radians();
    let (sin_p, cos_p) = phi.sin_cos();
    let dx2 = (x0 - x1) / 2.0;
    let dy2 = (y0 - y1) / 2.0;
    let x1p = cos_p * dx2 + sin_p * dy2;
    let y1p = -sin_p * dx2 + cos_p * dy2;
    // Correct out-of-range radii.
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }
    let rx2 = rx * rx;
    let ry2 = ry * ry;
    let num = (rx2 * ry2 - rx2 * y1p * y1p - ry2 * x1p * x1p).max(0.0);
    let den = rx2 * y1p * y1p + ry2 * x1p * x1p;
    let mut coef = if den > 0.0 { (num / den).sqrt() } else { 0.0 };
    if large == sweep {
        coef = -coef;
    }
    let cxp = coef * rx * y1p / ry;
    let cyp = -coef * ry * x1p / rx;
    let cx = cos_p * cxp - sin_p * cyp + (x0 + x1) / 2.0;
    let cy = sin_p * cxp + cos_p * cyp + (y0 + y1) / 2.0;
    let ang = |ux: f32, uy: f32, vx: f32, vy: f32| -> f32 {
        let dot = ux * vx + uy * vy;
        let len = (ux * ux + uy * uy).sqrt() * (vx * vx + vy * vy).sqrt();
        let mut a = (dot / len).clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 {
            a = -a;
        }
        a
    };
    let theta1 = ang(1.0, 0.0, (x1p - cxp) / rx, (y1p - cyp) / ry);
    let mut dtheta = ang(
        (x1p - cxp) / rx,
        (y1p - cyp) / ry,
        (-x1p - cxp) / rx,
        (-y1p - cyp) / ry,
    );
    if !sweep && dtheta > 0.0 {
        dtheta -= std::f32::consts::TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += std::f32::consts::TAU;
    }
    let steps =
        ((dtheta.abs() / std::f32::consts::TAU * CIRCLE_SEGMENTS as f32).ceil() as usize).max(2);
    for k in 1..=steps {
        let t = theta1 + dtheta * (k as f32 / steps as f32);
        let (sin_t, cos_t) = t.sin_cos();
        let x = cos_p * rx * cos_t - sin_p * ry * sin_t + cx;
        let y = sin_p * rx * cos_t + cos_p * ry * sin_t + cy;
        cur.push(m.apply(x, y));
    }
}

// ----------------------------------------------------------------------------------------------
// Shape flatteners (user space). Each returns subpaths; rects/ellipses are closed.
// ----------------------------------------------------------------------------------------------

pub fn flatten_ellipse(cx: f32, cy: f32, rx: f32, ry: f32, m: &Affine) -> Vec<(f32, f32)> {
    let mut pts = Vec::with_capacity(CIRCLE_SEGMENTS);
    for k in 0..CIRCLE_SEGMENTS {
        let a = k as f32 / CIRCLE_SEGMENTS as f32 * std::f32::consts::TAU;
        let (s, c) = a.sin_cos();
        pts.push(m.apply(cx + rx * c, cy + ry * s));
    }
    pts
}

pub fn flatten_rect(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rx: f32,
    ry: f32,
    m: &Affine,
) -> Vec<(f32, f32)> {
    if rx <= 0.0 && ry <= 0.0 {
        return vec![
            m.apply(x, y),
            m.apply(x + w, y),
            m.apply(x + w, y + h),
            m.apply(x, y + h),
        ];
    }
    let rx = rx.min(w / 2.0);
    let ry = ry.min(h / 2.0);
    let seg = 8;
    let mut pts = Vec::new();
    // corner centers and start angles, walking clockwise from top-left's right edge.
    let corners = [
        (x + w - rx, y + ry, -std::f32::consts::FRAC_PI_2), // top-right
        (x + w - rx, y + h - ry, 0.0),                      // bottom-right
        (x + rx, y + h - ry, std::f32::consts::FRAC_PI_2),  // bottom-left
        (x + rx, y + ry, std::f32::consts::PI),             // top-left
    ];
    for &(ccx, ccy, a0) in &corners {
        for k in 0..=seg {
            let a = a0 + (k as f32 / seg as f32) * std::f32::consts::FRAC_PI_2;
            let (s, c) = a.sin_cos();
            pts.push(m.apply(ccx + rx * c, ccy + ry * s));
        }
    }
    // Dashes start at the left end of the top edge, where the last corner stops.
    pts.rotate_right(1);
    pts
}

// ----------------------------------------------------------------------------------------------
impl Affine {
    /// Inverse of this affine, or `None` if singular (degenerate scale).
    pub fn invert(&self) -> Option<Affine> {
        let det = self.a * self.d - self.b * self.c;
        if det.abs() < 1e-9 {
            return None;
        }
        let inv = 1.0 / det;
        Some(Affine {
            a: self.d * inv,
            b: -self.b * inv,
            c: -self.c * inv,
            d: self.a * inv,
            e: (self.c * self.f - self.d * self.e) * inv,
            f: (self.b * self.e - self.a * self.f) * inv,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_composes_all_six_components_and_rejects_invalid_lists() {
        let matrix = parse_transform("translate(7 8) matrix(2,3 4,5 6e0,7)");
        assert_eq!(matrix.apply(2., 3.), (29., 36.));
        for invalid in [
            "matrix(2 0 0 1 0 0px) translate(4 0)",
            "scale(3) matrix(2 0 0 1 0)",
            "matrix(2 0 0 1 0 0 5)",
            "matrix(2,,0 0 1 0 0)",
            "matrix(2 0 0 1 0 0",
        ] {
            assert_eq!(
                parse_transform(invalid).apply(1., 2.),
                (1., 2.),
                "{invalid}"
            );
        }
    }

    #[test]
    fn numeric_input_after_close_does_not_repeat_close() {
        let (paths, closed) = flatten_path("M0 0L3 4Z 1 2", &Affine::identity());
        assert_eq!(paths, [vec![(0., 0.), (3., 4.)]]);
        assert_eq!(closed, [true]);
    }
}
