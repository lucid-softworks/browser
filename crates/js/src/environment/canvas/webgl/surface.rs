//! CPU rasterization in lower-left window coordinates. The canvas consumer
//! reads top-down rows, whereas readPixels starts at the bottom.
use super::{
    api::*,
    shader::{Fragment, Gradients, Varyings},
    Color, Rect,
};

// Edge tests and shader invocations have different costs. In particular,
// a thin triangle can cover very few samples inside a large bounding box.
pub(super) struct DrawBudget {
    candidates: usize,
    fragments: usize,
}

impl DrawBudget {
    pub(super) fn new() -> Self {
        Self {
            candidates: 1 << 24,
            fragments: 1 << 24,
        }
    }

    fn scan(&mut self, n: usize) -> bool {
        let Some(left) = self.candidates.checked_sub(n) else {
            return false;
        };
        self.candidates = left;
        true
    }

    fn shade(&mut self) -> bool {
        let Some(left) = self.fragments.checked_sub(1) else {
            return false;
        };
        self.fragments = left;
        true
    }
}

#[derive(Clone, Copy)]
pub(super) struct Vertex {
    pub position: Color,
    pub point_size: f32,
    pub color: Varyings,
}

// A later identical primitive overwrites exactly the fragments written by
// the earlier one, including when the fragment shader discards. Keep the
// last occurrence so intervening geometry still has the right draw order.
// Compare varying bits too, since e.g. signed zero can affect the shader.
pub(super) fn redundant_triangles(vertices: &[Vertex], indices: &[usize]) -> Vec<bool> {
    let mut later = std::collections::HashMap::new();
    let mut skip = vec![false; indices.len() / 3];
    for (i, ids) in indices.as_chunks::<3>().0.iter().enumerate().rev() {
        let tri = ids.map(|j| &vertices[j]);
        let key = tri.map(|v| v.position.map(f32::to_bits));
        if let Some(next) = later.insert(key, tri) {
            skip[i] = tri.iter().zip(next).all(|(a, b)| {
                a.color
                    .iter()
                    .flatten()
                    .zip(b.color.iter().flatten())
                    .all(|(a, b)| a.to_bits() == b.to_bits())
            });
        }
    }
    skip
}

pub(super) struct Surface {
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
    pub(super) depth: Vec<f32>,
    pub viewport: Rect,
    pub scissor: Option<Rect>,
    pub alpha: bool,
    pub bits: [u8; 6],
    pub premultiplied: bool,
    pub has_depth: bool,
    pub has_stencil: bool,
    pub stencil: Vec<u8>,
    pub stencil_test: bool,
    pub stencil_state: [super::state::Stencil; 2],
    pub depth_test: bool,
    pub depth_func: i32,
    pub depth_mask: bool,
    pub depth_range: [f32; 2],
    pub polygon_offset: Option<[f32; 2]>,
    pub blend: bool,
    pub factors: [i32; 4],
    pub equation: [i32; 2],
    pub constant: Color,
    pub mask: [bool; 4],
    pub cull: bool,
    pub cull_face: i32,
    pub winding: i32,
    pub clear_color: Color,
    pub clear_depth: f32,
}

// Keep storage byte-addressable, but round on writes so subsequent
// blending and depth comparisons observe the attachment's actual precision.
fn channel(value: f32, bits: u8) -> u8 {
    let x = value.clamp(0., 1.);
    if bits == 8 {
        return (x * 255.).round() as u8;
    }
    if bits == 0 {
        return 0;
    }
    let max = (1u32 << bits) - 1;
    let quantized = (x * max as f32).round() as u32;
    ((quantized * 255 + max / 2) / max) as u8
}

impl Surface {
    pub fn new([w, h]: [usize; 2]) -> Self {
        Self {
            size: [w, h],
            rgba: vec![0; 4 * w * h],
            depth: vec![1.; w * h],
            viewport: [0, 0, w as i32, h as i32],
            scissor: None,
            alpha: true,
            bits: [8, 8, 8, 8, 32, 0],
            premultiplied: true,
            has_depth: true,
            has_stencil: false,
            stencil: vec![],
            stencil_test: false,
            stencil_state: Default::default(),
            depth_test: false,
            depth_func: LESS,
            depth_mask: true,
            depth_range: [0., 1.],
            polygon_offset: None,
            blend: false,
            factors: [ONE, ZERO, ONE, ZERO],
            equation: [FUNC_ADD; 2],
            constant: [0.; 4],
            mask: [true; 4],
            cull: false,
            cull_face: BACK,
            winding: CCW,
            clear_color: [0.; 4],
            clear_depth: 1.,
        }
    }
    pub fn resize(&mut self, size: [usize; 2]) {
        self.size = size;
        let n = size[0] * size[1];
        self.rgba = vec![0; 4 * n];
        if !self.alpha {
            for p in self.rgba.as_chunks_mut::<4>().0 {
                p[3] = 255
            }
        }
        self.stencil = if self.has_stencil { vec![0; n] } else { vec![] };
        self.depth = vec![1.; n];
    }
    pub fn clear_stencil(&mut self, value: u8, mask: u8) {
        if !self.has_stencil {
            return;
        }
        let [l, b, r, t] = self.bounds();
        for y in b..t {
            for x in l..r {
                let i = self.index(x, y);
                self.stencil[i] = (self.stencil[i] & !mask) | (value & mask)
            }
        }
    }
    fn depth_value(&self, z: f32) -> f32 {
        match self.bits[4] {
            16 => (z * 65535.).round() / 65535.,
            24 => (z * 16777215.).round() / 16777215.,
            _ => z,
        }
    }
    fn test(&mut self, i: usize, z: f32, front: bool) -> bool {
        let z = self.depth_value(z);
        let compare = |func, a: f32, b: f32| match func {
            NEVER => false,
            LESS => a < b,
            EQUAL => a == b,
            LEQUAL => a <= b,
            GREATER => a > b,
            NOTEQUAL => a != b,
            GEQUAL => a >= b,
            _ => true,
        };
        let depth = self.has_depth && self.depth_test;
        let pass = !depth || compare(self.depth_func, z, self.depth[i]);
        if self.has_stencil && self.stencil_test {
            let state = self.stencil_state[usize::from(!front)];
            let old = self.stencil[i];
            let mask = state.read as u8;
            let stencil = compare(
                state.func,
                (state.reference as u8 & mask) as f32,
                (old & mask) as f32,
            );
            let op = state.ops[if !stencil {
                0
            } else if !pass {
                1
            } else {
                2
            }];
            let next = match op {
                ZERO => 0,
                REPLACE => state.reference as u8,
                INCR => old.saturating_add(1),
                DECR => old.saturating_sub(1),
                INVERT => !old,
                INCR_WRAP => old.wrapping_add(1),
                DECR_WRAP => old.wrapping_sub(1),
                _ => old,
            };
            let write = state.write as u8;
            self.stencil[i] = (old & !write) | (next & write);
            if !stencil {
                return false;
            }
        }
        if depth && pass && self.depth_mask {
            self.depth[i] = z
        }
        pass
    }
    fn write(&mut self, i: usize, src: Color) {
        let dst: Color = std::array::from_fn(|k| self.rgba[4 * i + k] as f32 / 255.);
        for k in 0..4 {
            if !self.mask[k] || k == 3 && !self.alpha {
                continue;
            }
            let factor = |f| match f {
                ZERO => 0.,
                ONE => 1.,
                SRC_COLOR => src[k],
                ONE_MINUS_SRC_COLOR => 1. - src[k],
                DST_COLOR => dst[k],
                ONE_MINUS_DST_COLOR => 1. - dst[k],
                SRC_ALPHA => src[3],
                ONE_MINUS_SRC_ALPHA => 1. - src[3],
                DST_ALPHA => dst[3],
                ONE_MINUS_DST_ALPHA => 1. - dst[3],
                CONSTANT_COLOR => self.constant[k],
                ONE_MINUS_CONSTANT_COLOR => 1. - self.constant[k],
                CONSTANT_ALPHA => self.constant[3],
                ONE_MINUS_CONSTANT_ALPHA => 1. - self.constant[3],
                SRC_ALPHA_SATURATE if k == 3 => 1.,
                _ => src[3].min(1. - dst[3]),
            };
            let v = if self.blend {
                let j = usize::from(k == 3);
                let a = src[k] * factor(self.factors[2 * j]);
                let b = dst[k] * factor(self.factors[2 * j + 1]);
                match self.equation[j] {
                    FUNC_SUBTRACT => a - b,
                    FUNC_REVERSE_SUBTRACT => b - a,
                    _ => a + b,
                }
            } else {
                src[k]
            };
            self.rgba[4 * i + k] = channel(v, self.bits[k]);
        }
    }
    pub(super) fn bounds(&self) -> [i32; 4] {
        let [w, h] = self.size.map(|d| d as i32);
        let [x, y, a, b] = self.scissor.unwrap_or([0, 0, w, h]);
        [
            x.max(0),
            y.max(0),
            x.saturating_add(a).min(w),
            y.saturating_add(b).min(h),
        ]
    }
    fn index(&self, x: i32, y: i32) -> usize {
        (self.size[1] - 1 - y as usize) * self.size[0] + x as usize
    }
    // A pair of triangles covers the viewport exactly if each spans three
    // different clip-space corners and their missing corners are opposite.
    pub fn covers_viewport(&self, mode: i32, vertices: &[Vertex]) -> bool {
        if self.cull || self.blend || self.depth_test || self.stencil_test {
            return false;
        }
        let (first, second) = match (mode, vertices) {
            (TRIANGLES, [a, b, c, d, e, f]) => ([a, b, c], [d, e, f]),
            (TRIANGLE_STRIP, [a, b, c, d]) => ([a, b, c], [b, c, d]),
            (TRIANGLE_FAN, [a, b, c, d]) => ([a, b, c], [a, c, d]),
            _ => return false,
        };
        let corners = |tri: [&Vertex; 3]| {
            let mut mask = 0u8;
            for v in tri {
                let [x, y, z, w] = v.position;
                if !w.is_normal()
                    || w <= 0.
                    || x.abs() != w
                    || y.abs() != w
                    || !(-w..=w).contains(&z)
                {
                    return 0;
                }
                mask |= 1 << (u8::from(x > 0.) + 2 * u8::from(y > 0.));
            }
            mask
        };
        let a = corners(first);
        let b = corners(second);
        a.count_ones() == 3 && b.count_ones() == 3 && matches!(a ^ b, 0b1001 | 0b0110)
    }

    pub fn fill_viewport(&mut self, color: Color) {
        let [l, b, r, t] = self.bounds();
        let [x, y, w, h] = self.viewport;
        self.fill(
            [
                l.max(x),
                b.max(y),
                r.min(x.saturating_add(w)),
                t.min(y.saturating_add(h)),
            ],
            Some(color),
            false,
        );
    }

    pub fn clear(&mut self, color: bool, depth: bool) {
        self.fill(self.bounds(), color.then_some(self.clear_color), depth);
    }

    fn fill(&mut self, [l, b, r, t]: Rect, color: Option<Color>, depth: bool) {
        if l >= r || b >= t {
            return;
        }
        let width = (r - l) as usize;
        let mut mask = self.mask;
        mask[3] &= self.alpha;
        let color = color.map(|c| std::array::from_fn::<_, 4, _>(|i| channel(c[i], self.bits[i])));
        let start = self.index(l, t - 1);
        let stride = self.size[0];
        let rows = (t - b) as usize;
        let mut bulk = false;
        if let Some(mut pixel) = color {
            if !self.alpha {
                pixel[3] = 255;
            }
            if mask[..3] == [true; 3] && (!self.alpha || mask[3]) {
                // Seed one pixel and double the initialized span with each
                // copy. Whole-width clears can cover the buffer in one span.
                let begin = start * 4;
                let length = 4 * width * if width == stride { rows } else { 1 };
                let span = &mut self.rgba[begin..begin + length];
                span[..4].copy_from_slice(&pixel);
                let mut n = 4;
                while n < length {
                    span.copy_within(..n.min(length - n), n);
                    n *= 2;
                }
                if width != stride {
                    for row in 1..rows {
                        self.rgba
                            .copy_within(begin..begin + length, begin + 4 * row * stride);
                    }
                }
                bulk = true;
            }
        }
        let depth = depth && self.has_depth && self.depth_mask;
        if !depth && (bulk || color.is_none()) {
            return;
        }
        let clear_depth = self.depth_value(self.clear_depth);
        for row in 0..rows {
            let i = start + row * stride;
            if depth {
                self.depth[i..i + width].fill(clear_depth);
            }
            if let Some(c) = color.filter(|_| !bulk) {
                for pixel in self.rgba[4 * i..4 * (i + width)].as_chunks_mut::<4>().0 {
                    for j in 0..4 {
                        if mask[j] {
                            pixel[j] = c[j];
                        }
                    }
                }
            }
        }
    }
    pub fn read(&self, rect: Rect, out: &mut [u8]) {
        self.read_strided(rect, rect[2] as usize * 4, out);
    }

    // Intersect in window coordinates. Pixels outside the source, row
    // padding, and the rest of the destination view must be left untouched.
    pub fn read_strided(&self, [x, y, w, h]: Rect, stride: usize, out: &mut [u8]) {
        let left = x.max(0);
        let right = x.saturating_add(w).min(self.size[0] as i32);
        let bottom = y.max(0);
        let top = y.saturating_add(h).min(self.size[1] as i32);
        if left >= right || bottom >= top {
            return;
        }
        let len = (right - left) as usize * 4;
        for v in bottom..top {
            let src = self.index(left, v) * 4;
            let dst = (v - y) as usize * stride + (left - x) as usize * 4;
            out[dst..dst + len].copy_from_slice(&self.rgba[src..src + len]);
        }
    }

    // Clip in homogeneous space before the perspective divide. This also
    // keeps the bounding rectangle finite when input vertices cross w=0.
    pub fn draw(
        &mut self,
        vertices: [Vertex; 3],
        budget: &mut DrawBudget,
        shade: &mut impl FnMut(&Varyings, Fragment, &Gradients) -> Option<Color>,
    ) -> bool {
        if vertices
            .iter()
            .any(|v| !v.position.iter().all(|x| x.is_finite()))
        {
            return true;
        }
        let mut polygon = vertices.to_vec();
        let mut clipped = Vec::with_capacity(10);
        for axis in 0..3 {
            for sign in [-1., 1.] {
                let distance = |v: Vertex| v.position[3] + v.position[axis] * sign;
                let Some(mut prev) = polygon.last().copied() else {
                    return true;
                };
                for &next in &polygon {
                    let a = distance(prev);
                    let b = distance(next);
                    if (a < 0.) != (b < 0.) {
                        let t = a / (a - b);
                        let mix =
                            |p: Color, q: Color| std::array::from_fn(|i| p[i] + t * (q[i] - p[i]));
                        clipped.push(Vertex {
                            point_size: 1.,
                            position: mix(prev.position, next.position),
                            color: std::array::from_fn(|i| mix(prev.color[i], next.color[i])),
                        });
                    }
                    if b >= 0. {
                        clipped.push(next)
                    }
                    prev = next;
                }
                std::mem::swap(&mut polygon, &mut clipped);
                clipped.clear();
            }
        }
        for i in 2..polygon.len() {
            if !self.raster([polygon[0], polygon[i - 1], polygon[i]], budget, shade) {
                return false;
            }
        }
        true
    }

    fn raster(
        &mut self,
        mut v: [Vertex; 3],
        budget: &mut DrawBudget,
        shade: &mut impl FnMut(&Varyings, Fragment, &Gradients) -> Option<Color>,
    ) -> bool {
        let [x, y, w, h] = self.viewport.map(|n| n as f32);
        for vertex in &mut v {
            let [u, t, z, q] = vertex.position;
            if q <= 0. {
                return true;
            }
            vertex.position = [
                // Snap both ends of shared edges to the reported four-bit
                // subpixel grid, including intersections created by clipping.
                ((x + (u / q + 1.) * w * 0.5) * 16.).round() / 16.,
                ((y + (t / q + 1.) * h * 0.5) * 16.).round() / 16.,
                (z / q + 1.) * 0.5,
                1. / q,
            ];
        }
        let edge = |a: Color, b: Color, x: f32, y: f32| {
            // Keep both products exact on the subpixel grid. Opposite
            // orientations must agree whether a sample is on the edge.
            let [ax, ay, _, _] = a.map(f64::from);
            let [bx, by, _, _] = b.map(f64::from);
            ((bx - ax) * (y as f64 - ay) - (by - ay) * (x as f64 - ax)) as f32
        };
        let [a, b, c] = v.map(|p| p.position);
        let area = edge(a, b, c[0], c[1]);
        if area == 0. || !area.is_finite() {
            return true;
        }
        let front = (area > 0.) == (self.winding == CCW);
        if self.cull && (self.cull_face == FRONT_AND_BACK || front == (self.cull_face == FRONT)) {
            return true;
        }
        if area < 0. {
            v.swap(1, 2)
        }
        let [a, b, c] = v.map(|p| p.position);
        let edges = [(b, c), (c, a), (a, b)];
        // Depth is affine in window space. The offset combines the steepest
        // depth slope with a constant measured in depth-buffer units.
        let offset = self.polygon_offset.map_or(0., |[factor, units]| {
            let dzdx = (b[2] - a[2]) * (c[1] - a[1]) - (c[2] - a[2]) * (b[1] - a[1]);
            let dzdy = (c[2] - a[2]) * (b[0] - a[0]) - (b[2] - a[2]) * (c[0] - a[0]);
            let slope = dzdx.abs().max(dzdy.abs()) / area.abs()
                * (self.depth_range[1] - self.depth_range[0]);
            // Largest adjacent f32 spacing below one in the depth buffer.
            factor * slope
                + units
                    * if self.bits[4] == 16 {
                        1. / 65535.
                    } else {
                        f32::EPSILON * 0.5
                    }
        });
        // Screen-space partial derivatives of interpolated texture coordinates.
        let gradients = std::array::from_fn(|j| {
            std::array::from_fn(|axis| {
                std::array::from_fn(|k| {
                    edges
                        .iter()
                        .enumerate()
                        .map(|(corner, (a, b))| {
                            let delta = if axis == 0 { a[1] - b[1] } else { b[0] - a[0] };
                            delta * v[corner].color[j][k]
                        })
                        .sum::<f32>()
                        / area.abs()
                })
            })
        });
        let [l, bottom, r, top] = self.bounds();
        let l = l.max(a[0].min(b[0]).min(c[0]).floor() as i32);
        let r = r.min(a[0].max(b[0]).max(c[0]).ceil() as i32);
        let bottom = bottom.max(a[1].min(b[1]).min(c[1]).floor() as i32);
        let top = top.min(a[1].max(b[1]).max(c[1]).ceil() as i32);
        if r <= l || top <= bottom {
            return true;
        }
        if !budget.scan((r - l) as usize * (top - bottom) as usize) {
            return false;
        }
        for y in bottom..top {
            for x in l..r {
                let e = edges.map(|(a, b)| edge(a, b, x as f32 + 0.5, y as f32 + 0.5));
                if e.iter().zip(edges).any(|(&d, (a, b))| {
                    d < 0. || d == 0. && (b[1] > a[1] || b[1] == a[1] && b[0] < a[0])
                }) {
                    continue;
                }
                if !budget.shade() {
                    return false;
                }
                let i = self.index(x, y);
                let z = (a[2] * e[0] + b[2] * e[1] + c[2] * e[2]) / area.abs();
                let z = self.depth_range[0] + z * (self.depth_range[1] - self.depth_range[0]);

                let weights = [a[3] * e[0], b[3] * e[1], c[3] * e[2]];
                let sum = weights.iter().sum::<f32>();
                let vars = std::array::from_fn(|j| {
                    std::array::from_fn(|k| {
                        (v[0].color[j][k] * weights[0]
                            + v[1].color[j][k] * weights[1]
                            + v[2].color[j][k] * weights[2])
                            / sum
                    })
                });
                if let Some(src) = shade(
                    &vars,
                    Fragment {
                        depth_range: self.depth_range,
                        coord: [x as f32 + 0.5, y as f32 + 0.5, z, sum / area.abs()],
                        front,
                        point: [0.; 2],
                    },
                    &gradients,
                ) {
                    if self.test(i, (z + offset).clamp(0., 1.), front) {
                        self.write(i, src.map(|v| v.clamp(0., 1.)))
                    }
                }
            }
        }
        true
    }
}

impl Surface {
    pub fn point(
        &mut self,
        v: Vertex,
        budget: &mut DrawBudget,
        shade: &mut impl FnMut(&Varyings, Fragment, &Gradients) -> Option<Color>,
    ) -> bool {
        let [u, t, z, q] = v.position;
        if q <= 0.
            || !q.is_finite()
            || !u.is_finite()
            || !t.is_finite()
            || !(-q..=q).contains(&z)
            || !v.point_size.is_finite()
        {
            return true;
        }
        let [vx, vy, w, h] = self.viewport.map(|x| x as f32);
        let size = v.point_size.round().clamp(1., 64.);
        let left = (vx + (u / q + 1.) * w * 0.5 - size * 0.5 + 0.5).floor();
        let bottom = (vy + (t / q + 1.) * h * 0.5 - size * 0.5 + 0.5).floor();
        let depth =
            self.depth_range[0] + (z / q + 1.) * 0.5 * (self.depth_range[1] - self.depth_range[0]);
        let [l, b, r, top] = self.bounds();
        for y in b.max(bottom as i32)..top.min((bottom + size) as i32) {
            for x in l.max(left as i32)..r.min((left + size) as i32) {
                if !budget.scan(1) || !budget.shade() {
                    return false;
                }
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let fragment = Fragment {
                    depth_range: self.depth_range,
                    coord: [px, py, depth, 1. / q],
                    front: true,
                    point: [(px - left) / size, 1. - (py - bottom) / size],
                };
                if let Some(color) = shade(&v.color, fragment, &[[[0.; 4]; 2]; 8]) {
                    let i = self.index(x, y);
                    if self.test(i, depth, true) {
                        self.write(i, color.map(|c| c.clamp(0., 1.)))
                    }
                }
            }
        }
        true
    }

    pub fn line(
        &mut self,
        a: Vertex,
        b: Vertex,
        _width: f32,
        budget: &mut DrawBudget,
        shade: &mut impl FnMut(&Varyings, Fragment, &Gradients) -> Option<Color>,
    ) -> bool {
        let [x, y, w, h] = self.viewport.map(|v| v as f32);
        let project = |v: Vertex| {
            [
                x + (v.position[0] / v.position[3] + 1.) * w * 0.5,
                y + (v.position[1] / v.position[3] + 1.) * h * 0.5,
            ]
        };
        if a.position[3] <= 0. || b.position[3] <= 0. {
            return true;
        }
        let [u, v] = project(a);
        let [r, t] = project(b);
        let steps = ((r - u).abs().max((t - v).abs()).ceil() as usize).max(1);
        if !budget.scan(steps) {
            return false;
        }
        let [l, bt, rt, top] = self.bounds();
        for j in 0..steps {
            let f = j as f32 / steps as f32;
            let x = (u + f * (r - u)).floor() as i32;
            let y = (v + f * (t - v)).floor() as i32;
            if x < l || x >= rt || y < bt || y >= top {
                continue;
            }
            let wa = (1. - f) / a.position[3];
            let wb = f / b.position[3];
            let vars = std::array::from_fn(|i| {
                std::array::from_fn(|k| (a.color[i][k] * wa + b.color[i][k] * wb) / (wa + wb))
            });
            let z = (a.position[2] * wa + b.position[2] * wb + 1.) * 0.5;
            if !(0.0..=1.0).contains(&z) {
                continue;
            }
            let z = self.depth_range[0] + z * (self.depth_range[1] - self.depth_range[0]);
            if !budget.shade() {
                return false;
            }
            let fragment = Fragment {
                depth_range: self.depth_range,
                coord: [x as f32 + 0.5, y as f32 + 0.5, z, wa + wb],
                front: true,
                point: [0.; 2],
            };
            let Some(src) = shade(&vars, fragment, &[[[0.; 4]; 2]; 8]) else {
                continue;
            };
            let i = self.index(x, y);
            if (0.0..=1.0).contains(&z) && self.test(i, z, true) {
                self.write(i, src)
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webgl_viewport_coverage_requires_complementary_triangles() {
        let mut surface = Surface::new([6, 5]);
        let [a, b, c, d] = [
            [-1., -1., 0., 1.],
            [2., -2., 0., 2.],
            [-1., 1., 0., 1.],
            [1., 1., 0., 1.],
        ]
        .map(|position| Vertex {
            position,
            point_size: 1.,
            color: [[0.; 4]; 8],
        });
        assert!(surface.covers_viewport(TRIANGLES, &[a, b, c, b, c, d]));
        assert!(surface.covers_viewport(TRIANGLE_STRIP, &[a, b, c, d]));
        assert!(surface.covers_viewport(TRIANGLE_FAN, &[a, b, d, c]));
        assert!(!surface.covers_viewport(TRIANGLES, &[a, b, c, a, b, d]));
        assert!(!surface.covers_viewport(TRIANGLE_STRIP, &[a, b, c, a]));
        for position in [[1., 1., 2., 1.], [0.5, 1., 0., 1.], [1., 1., 0., -1.]] {
            assert!(!surface.covers_viewport(TRIANGLE_STRIP, &[a, b, c, Vertex { position, ..d }]));
        }
        for mode in [CULL_FACE, DEPTH_TEST, STENCIL_TEST, BLEND] {
            surface.cull = mode == CULL_FACE;
            surface.depth_test = mode == DEPTH_TEST;
            surface.stencil_test = mode == STENCIL_TEST;
            surface.blend = mode == BLEND;
            assert!(!surface.covers_viewport(TRIANGLE_STRIP, &[a, b, c, d]));
        }
    }

    #[test]
    fn webgl_two_triangles_shade_each_covered_sample_once() {
        let mut surface = Surface::new([8, 8]);
        let [a, b, c, d] = [
            [-1., -1., 0., 1.],
            [1., -1., 0., 1.],
            [-1., 1., 0., 1.],
            [1., 1., 0., 1.],
        ]
        .map(|position| Vertex {
            position,
            point_size: 1.,
            color: [[0.; 4]; 8],
        });
        let mut budget = DrawBudget {
            candidates: 128,
            fragments: 64,
        };
        let mut calls = 0;
        for tri in [[a, b, c], [b, d, c]] {
            assert!(surface.draw(tri, &mut budget, &mut |_, _, _| {
                calls += 1;
                None
            }));
        }
        assert_eq!((calls, budget.candidates, budget.fragments), (64, 0, 0));
        for (candidates, fragments) in [(63, 64), (64, 0)] {
            let mut short = DrawBudget {
                candidates,
                fragments,
            };
            assert!(!surface.draw([a, b, c], &mut short, &mut |_, _, _| panic!(
                "exhausted budget"
            )));
        }
    }

    #[test]
    fn webgl_clipped_shared_diagonal_covers_each_sample_exactly_once() {
        let mut surface = Surface::new([256, 256]);
        for delta in [f32::EPSILON, -f32::EPSILON, 0.00001, -0.00001] {
            let [a, b, c, d] = [[-1., -1.], [1., -1.], [1., 1.], [-1., 1.]].map(|[x, y]| Vertex {
                position: [x + delta, y, 0., 1.],
                point_size: 1.,
                color: [[0.; 4]; 8],
            });
            let mut counts = vec![0u8; 256 * 256];
            let mut budget = DrawBudget::new();
            for tri in [[a, b, c], [a, c, d]] {
                assert!(surface.draw(tri, &mut budget, &mut |_, f, _| {
                    counts[f.coord[0] as usize + 256 * f.coord[1] as usize] += 1;
                    None
                }));
            }
            assert!(counts.iter().all(|&hits| hits == 1));
        }
    }
    #[test]
    fn webgl_polygon_offset_changes_depth_but_not_flat_slope() {
        let mut surface = Surface::new([4, 4]);
        surface.depth_test = true;
        surface.depth_func = LEQUAL;
        let mut budget = DrawBudget::new();
        let mut draw = |surface: &mut Surface, slope: f32, offset: Option<[f32; 2]>| {
            surface.polygon_offset = offset;
            let verts =
                [[-1., -1., 0., 1.], [1., -1., slope, 1.], [-1., 1., 0., 1.]].map(|position| {
                    Vertex {
                        position,
                        point_size: 1.,
                        color: [[0.; 4]; 8],
                    }
                });
            let color = if offset.is_none() {
                [1., 0., 0., 1.]
            } else {
                [0., 1., 0., 1.]
            };
            assert!(surface.draw(verts, &mut budget, &mut |_, _, _| Some(color)));
        };
        for (slope, offset, green) in [
            (0., [1., 0.], true),
            (0., [0., 2.], false),
            (0.5, [1., 0.], false),
            (0.5, [-1., 0.], true),
        ] {
            surface.clear(true, true);
            draw(&mut surface, slope, None);
            draw(&mut surface, slope, Some(offset));
            let mut out = [0; 4];
            surface.read([0, 0, 1, 1], &mut out);
            assert_eq!(
                out,
                if green {
                    [0, 255, 0, 255]
                } else {
                    [255, 0, 0, 255]
                }
            );
        }
    }

    #[test]
    fn webgl_point_coverage_clips_the_square_and_rejects_outside_depth() {
        let mut target = Surface::new([1, 1]);
        for (position, point_size, covered) in [
            ([-1., -1., 0., 1.], 1., true),
            ([1.01, 0., 0., 1.], 2., true),
            ([0., -1.01, 0., 1.], 2., true),
            ([0., 0., 1.01, 1.], 2., false),
            ([3., 0., 0., 1.], 2., false),
        ] {
            target.clear(true, false);
            let point = Vertex {
                position,
                point_size,
                color: [[0.; 4]; 8],
            };
            let mut budget = DrawBudget {
                candidates: 1,
                fragments: 1,
            };
            assert!(target.point(point, &mut budget, &mut |_, _, _| Some([1.; 4])));
            assert_eq!(target.rgba[0] == 255, covered);
        }
    }

    #[test]
    fn webgl_clips_to_frustum_and_depth_tests_interpolated_fragments() {
        let mut s = Surface::new([4, 4]);
        s.depth_test = true;
        let mut budget = DrawBudget::new();
        // The long edges lie outside the viewport. At window coordinates
        // (1.5, 1.5) the two varying components both equal 1.5/8.
        let vertices = [
            Vertex {
                point_size: 1.,
                position: [-1., -1., 0., 1.],
                color: [[0., 0., 0., 1.]; 8],
            },
            Vertex {
                point_size: 1.,
                position: [3., -1., 0., 1.],
                color: [[1., 0., 0., 1.]; 8],
            },
            Vertex {
                point_size: 1.,
                position: [-1., 3., 0., 1.],
                color: [[0., 1., 0., 1.]; 8],
            },
        ];
        assert!(s.draw(vertices, &mut budget, &mut |v, _, _| Some(v[0])));
        let solid = |z| {
            vertices.map(|mut v| {
                v.position[2] = z;
                v.color = [[0., 0., 1., 1.]; 8];
                v
            })
        };
        assert!(s.draw(solid(0.5), &mut budget, &mut |v, _, _| Some(v[0])));
        assert!(s.draw(solid(-2.), &mut budget, &mut |v, _, _| Some(v[0])));
        let mut pixel = [0; 4];
        s.read([1, 1, 1, 1], &mut pixel);
        assert_eq!(pixel, [48, 48, 0, 255]);
        assert!(s.draw(solid(-0.5), &mut budget, &mut |v, _, _| Some(v[0])));
        s.read([1, 1, 1, 1], &mut pixel);
        assert_eq!(pixel, [0, 0, 255, 255]);
    }
}

#[test]
fn webgl_repeated_triangles_keep_last_and_compare_varyings() {
    let v = Vertex {
        position: [1.; 4],
        color: [[0.; 4]; 8],
        point_size: 1.,
    };
    let indices: [usize; 14] = std::array::from_fn(|i| i);
    let mut verts = [v; 14];
    verts[3].position[0] = 0.;
    verts[7].color[1][0] = -0.;
    assert_eq!(
        redundant_triangles(&verts, &indices),
        [false, false, false, false]
    );
    verts[7].color[1][0] = 0.;
    assert_eq!(
        redundant_triangles(&verts, &indices),
        [true, false, true, false]
    );
}
