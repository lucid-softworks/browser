//! CPU rasterization in lower-left window coordinates. The canvas consumer
//! reads top-down rows, whereas readPixels starts at the bottom.
mod solid;
use super::version2::formats::{self, Class};
use super::{
    shader::{Interpolants, Varyings},
    version2::tests_and_masks::{Planes, Tests},
    Color, Rect,
};
use std::rc::Rc;

#[derive(Clone, Copy)]
pub(super) enum Fragment {
    Normalized(Color),
    Integer([u32; 4]),
}
#[derive(Clone, Copy)]
pub(super) struct Vertex {
    pub point_size: f32,
    pub position: Color,
    pub varyings: Varyings,
}

#[derive(Clone)]
pub(super) struct Surface {
    pub extra: Vec<Surface>,
    pub premultiplied: bool,
    pub dirty: bool,
    pub sample: [f32; 2],
    pub blend: super::version2::Blend,
    pub srgb: bool,
    pub display_p3: bool,
    pub channels: usize,
    pub bits: [u8; 4],
    pub size: [usize; 2],
    pub rgba: Rc<Vec<u8>>,
    pub blocks: Rc<Vec<u8>>,
    pub class: super::version2::formats::Class,
    pub words: Vec<[u32; 4]>,
    pub planes: Planes,
    pub tests: Tests,
    pub viewport: Rect,
    pub scissor: Option<Rect>,
    pub depth_test: bool,
    pub clear_color: Color,
    pub clear_depth: f32,
    pub passed: bool,
    pub flat: u32,
}

fn bytes(mut c: Color, srgb: bool) -> [u8; 4] {
    if srgb {
        for x in &mut c[..3] {
            *x = if *x <= 0.0031308 {
                12.92 * *x
            } else {
                1.055 * x.powf(1. / 2.4) - 0.055
            }
        }
    }
    c.map(|f| (f.clamp(0., 1.) * 255.).round() as u8)
}

type Shade<'a> = dyn FnMut([Interpolants<'_>; 3], Color) -> Option<(Fragment, f32)> + 'a;
// Canvas APIs use the canvas dimensions even when the implementation
// could only allocate a smaller GL drawing buffer.
pub(super) fn scale_pixels(pixels: &[u8], [sw, sh]: [usize; 2], [w, h]: [usize; 2]) -> Vec<u8> {
    let mut out = vec![0; w * h * 4];
    if sw == 0 || sh == 0 || w == 0 || h == 0 {
        return out;
    }
    for y in 0..h {
        let row = ((2 * y + 1) * sh / (2 * h)) * sw;
        for x in 0..w {
            let i = (row + (2 * x + 1) * sw / (2 * w)) * 4;
            let dst = (y * w + x) * 4;
            out[dst..dst + 4].copy_from_slice(&pixels[i..i + 4]);
        }
    }
    out
}

impl Surface {
    pub(super) fn drawing_format(&self) -> i32 {
        if self.channels == 3 {
            super::version2::RGB8
        } else if self.class == Class::Float {
            formats::RGBA16F
        } else if self.srgb {
            super::version2::SRGB8_ALPHA8
        } else {
            super::version2::RGBA8
        }
    }
    pub fn new([w, h]: [usize; 2]) -> Self {
        Self {
            extra: Vec::new(),
            premultiplied: false,
            dirty: false,
            sample: [0.5; 2],
            blend: Default::default(),
            srgb: false,
            display_p3: false,
            channels: 4,
            bits: [8; 4],
            size: [w, h],
            rgba: Rc::new(vec![0; 4 * w * h]),
            blocks: Rc::default(),
            class: Default::default(),
            words: Vec::new(),
            planes: Planes::new([w, h], 32, 0),
            tests: Tests::default(),
            viewport: [0, 0, w as i32, h as i32],
            scissor: None,
            depth_test: false,
            clear_color: [0.; 4],
            clear_depth: 1.,
            passed: false,
            flat: 0,
        }
    }
    pub fn sample_count(&self) -> usize {
        if self.extra.is_empty() {
            0
        } else {
            1 + self.extra.len()
        }
    }
    pub fn enable_multisampling(&mut self) {
        // Rotated four-sample pattern, with independent depth/stencil per sample.
        self.extra = vec![self.clone(); 3];
        self.sample = [0.375, 0.125];
        for (s, xy) in self
            .extra
            .iter_mut()
            .zip([[0.875, 0.375], [0.125, 0.625], [0.625, 0.875]])
        {
            s.sample = xy
        }
    }
    pub fn sample_mut(&mut self, index: usize) -> &mut Self {
        if index == 0 {
            self
        } else {
            &mut self.extra[index - 1]
        }
    }
    // Canvas consumers and the compositor expect straight RGBA. GL
    // readback and framebuffer operations always use the original bytes.
    pub fn canvas_pixels_at(&self, size: [usize; 2]) -> Vec<u8> {
        let pixels = self.straight_pixels();
        if size == self.size {
            pixels
        } else {
            scale_pixels(&pixels, self.size, size)
        }
    }
    pub fn color_space(&self) -> &'static str {
        if self.display_p3 {
            "display-p3"
        } else {
            "srgb"
        }
    }
    pub fn canvas_pixels(&self) -> Vec<u8> {
        let mut data = self.straight_pixels();
        if self.display_p3 {
            super::bitmap::convert(&mut data, "display-p3", "srgb");
        }
        data
    }
    fn straight_pixels(&self) -> Vec<u8> {
        let mut pixels = self.resolved();
        if self.premultiplied && self.channels == 4 {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                let a = u32::from(pixel[3]);
                for c in &mut pixel[..3] {
                    *c = (u32::from(*c) * 255 + a / 2)
                        .checked_div(a)
                        .unwrap_or(0)
                        .min(255) as u8;
                }
            }
        }
        pixels
    }
    pub fn resolved(&self) -> Vec<u8> {
        if self.extra.is_empty() {
            return self.rgba.as_ref().clone();
        }
        let mut result = Vec::with_capacity(self.rgba.len());
        for i in (0..self.rgba.len()).step_by(4) {
            let mut color = [0.; 4];
            for s in std::iter::once(self).chain(&self.extra) {
                for (k, c) in color.iter_mut().enumerate() {
                    *c += 0.25 * s.linear_channel(i / 4, k);
                }
            }
            result.extend(bytes(color, self.srgb));
        }
        result
    }
    pub fn configure_canvas(&mut self, alpha: bool, depth: bool, stencil: bool, antialias: bool) {
        self.planes = Planes::new(
            self.size,
            if depth { 32 } else { 0 },
            if stencil { 8 } else { 0 },
        );
        if !alpha {
            self.channels = 3;
            self.bits[3] = 0;
            for pixel in Rc::make_mut(&mut self.rgba).as_chunks_mut::<4>().0 {
                pixel[3] = 255
            }
        }
        if antialias {
            self.enable_multisampling()
        }
    }
    pub fn rasterize_canvas(
        &mut self,
        no_draw: bool,
        mut run: impl FnMut(&mut Surface) -> bool,
    ) -> bool {
        let n = self.extra.len() + 1;
        let tests = self.tests;
        for k in 0..n {
            if n > 1
                && tests.coverage_enabled
                && ((k as f32 >= (tests.coverage * n as f32).round()) ^ tests.invert)
            {
                continue;
            }
            let viewport = self.viewport;
            let scissor = self.scissor;
            let depth = self.depth_test;
            let blend = self.blend;
            let dst = self.sample_mut(k);
            dst.tests = tests;
            dst.viewport = viewport;
            dst.scissor = scissor;
            dst.depth_test = depth;
            dst.blend = blend;
            let channels = dst.channels;
            if no_draw {
                dst.channels = 0
            }
            let ok = run(dst);
            dst.channels = channels;
            if !ok {
                return false;
            }
        }
        true
    }
    pub fn resize(&mut self, size: [usize; 2]) {
        self.dirty = true;
        self.size = size;
        let n = size[0] * size[1];
        self.rgba = Rc::new(vec![0; 4 * n]);
        self.words = if self.class == Class::Float {
            vec![[0; 4]; n]
        } else {
            Vec::new()
        };
        let [d, s] = self.planes.bits;
        let aa = !self.extra.is_empty();
        self.extra.clear();
        self.configure_canvas(self.channels == 4, d != 0, s != 0, aa);
    }
    pub(super) fn bounds(&self) -> [i32; 4] {
        self.bounds_for(self.size)
    }
    pub(super) fn bounds_for(&self, size: [usize; 2]) -> Rect {
        let [w, h] = size.map(|d| d.min(i32::MAX as usize) as i32);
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
    pub(super) fn store(&mut self, i: usize, mut color: [u8; 4]) {
        for (c, bits) in color.iter_mut().zip(self.bits).take(self.channels) {
            if bits < 8 {
                let max = (1u32 << bits) - 1;
                let packed = (u32::from(*c) * max + 127) / 255;
                *c = ((packed * 255 + max / 2) / max) as u8;
            }
        }
        if self.bits == [10, 10, 10, 2] {
            self.words[i] = color.map(|x| (x as f32 / 255.).to_bits());
        }
        self.dirty = true;
        Rc::make_mut(&mut self.rgba)[i * 4..i * 4 + self.channels]
            .copy_from_slice(&color[..self.channels]);
    }
    // Color write masks apply to drawing and clears, but not blits or uploads.
    fn masked_store(&mut self, i: usize, linear: Color) {
        self.store_color(i, linear, self.tests.color_mask)
    }
    pub(super) fn store_color(&mut self, i: usize, linear: Color, mask: [bool; 4]) {
        if self.class == Class::Float {
            let mut words = self.words[i];
            for k in 0..self.channels {
                if mask[k] {
                    words[k] = formats::round_float(linear[k], self.bits[k]).to_bits();
                }
            }
            self.store(i, bytes(words.map(f32::from_bits), false));
            self.words[i] = words;
            return;
        }
        let mut color = bytes(linear, self.srgb);
        if self.bits == [10, 10, 10, 2] {
            let mut words = self.words[i];
            for k in 0..4 {
                if mask[k] {
                    let scale = if k == 3 { 3. } else { 1023. };
                    words[k] = ((linear[k].clamp(0., 1.) * scale).round() / scale).to_bits()
                }
            }
            self.store(i, words.map(|v| (f32::from_bits(v) * 255.).round() as u8));
            self.words[i] = words;
            return;
        }
        for (k, enabled) in mask.into_iter().enumerate() {
            if !enabled {
                color[k] = self.rgba[i * 4 + k]
            }
        }
        self.store(i, color)
    }
    fn covered(&self, fragment: &Fragment) -> bool {
        // The four sample rows are uniformly spaced at the midpoints of
        // successive quarters. A single-sample surface uses the pixel center.
        match fragment {
            Fragment::Normalized(color) if self.tests.alpha_coverage && self.sample != [0.5; 2] => {
                color[3] >= self.sample[1]
            }
            _ => true,
        }
    }
    // Filtering and blending must use the stored channel precision and
    // linear light. The display byte plane is lossy for packed colors.
    pub(super) fn linear_channel(&self, i: usize, k: usize) -> f32 {
        if !self.words.is_empty() {
            return f32::from_bits(self.words[i][k]);
        }
        let v = self.rgba[4 * i + k] as f32 / 255.;
        if self.srgb && k < 3 {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        } else {
            v
        }
    }
    fn fragment(&mut self, i: usize, fragment: Fragment) {
        let mut color = match fragment {
            Fragment::Normalized(v) => v,
            Fragment::Integer(v) => {
                if self.class.integer() {
                    self.store_integer(i, v, self.tests.color_mask)
                }
                return;
            }
        };
        if self.blend.enabled {
            let dst = std::array::from_fn(|k| self.linear_channel(i, k));
            if self.class != Class::Float {
                color = color.map(|v| v.clamp(0., 1.));
            }
            color = self.blend.apply(color, dst);
        }
        self.masked_store(i, color);
    }
    pub fn blit_integer(
        &mut self,
        pixels: &[[u32; 4]],
        [w, h]: [usize; 2],
        [x0, y0, x1, y1]: Rect,
        [l, b, r, t]: Rect,
    ) {
        let [left, bottom, right, top] = self.bounds();
        let map = |v: i32, a: i32, b: i32, c: i32, d: i32| {
            (c as f64 + (v as f64 + 0.5 - a as f64) * (d as f64 - c as f64) / (b as f64 - a as f64))
                .floor() as i64 as usize
        };
        for y in bottom.max(b.min(t))..top.min(b.max(t)) {
            let sy = map(y, b, t, y0, y1);
            if sy >= h {
                continue;
            }
            for x in left.max(l.min(r))..right.min(l.max(r)) {
                let sx = map(x, l, r, x0, x1);
                if sx < w {
                    self.store_integer(self.index(x, y), pixels[(h - 1 - sy) * w + sx], [true; 4])
                }
            }
        }
    }
    // Read the wide plane directly. The display bytes cannot represent
    // HDR values or the low bits of normalized RGB10_A2.
    pub(super) fn resolved_words(&self, i: usize) -> [u32; 4] {
        let words = self.pixel_words(i);
        if self.extra.is_empty() || self.class.integer() {
            return words;
        }
        std::array::from_fn(|k| {
            let sum = self.extra.iter().fold(f32::from_bits(words[k]), |acc, s| {
                acc + f32::from_bits(s.words[i][k])
            });
            (sum / (1 + self.extra.len()) as f32).to_bits()
        })
    }
    pub fn resolved_wide(&self) -> Option<Vec<Color>> {
        if self.words.is_empty() || self.class.integer() {
            return None;
        }
        Some(
            (0..self.words.len())
                .map(|i| self.resolved_words(i).map(f32::from_bits))
                .collect(),
        )
    }
    pub fn blit(
        &mut self,
        pixels: impl Fn(usize, usize) -> f64 + Copy,
        source_srgb: bool,
        [w, h]: [usize; 2],
        [x0, y0, x1, y1]: Rect,
        [l, b, r, t]: Rect,
        linear: bool,
    ) {
        for sample in &mut self.extra {
            sample.scissor = self.scissor;
            sample.blit(
                pixels,
                source_srgb,
                [w, h],
                [x0, y0, x1, y1],
                [l, b, r, t],
                linear,
            );
        }
        let [left, bottom, right, top] = self.bounds();
        let map = |v: i32, a: i32, b: i32, c: i32, d: i32| {
            c as f64 + (v as f64 + 0.5 - a as f64) * (d as f64 - c as f64) / (b as f64 - a as f64)
        };
        for y in bottom.max(b.min(t))..top.min(b.max(t)) {
            let v = map(y, b, t, y0, y1);
            if v < 0. || v >= h as f64 {
                continue;
            }
            for x in left.max(l.min(r))..right.min(l.max(r)) {
                let u = map(x, l, r, x0, x1);
                if u < 0. || u >= w as f64 {
                    continue;
                }
                let sample = |x: f64, y: f64, k: usize| {
                    let index = (h - 1 - (y as usize).min(h - 1)) * w + (x as usize).min(w - 1);
                    let value = pixels(index, k);
                    if source_srgb && k < 3 {
                        if value <= 0.04045 {
                            value / 12.92
                        } else {
                            ((value + 0.055) / 1.055).powf(2.4)
                        }
                    } else {
                        value
                    }
                };
                let color = std::array::from_fn(|k| {
                    if !linear {
                        return sample(u, v, k) as f32;
                    }
                    let (a, b) = (u - 0.5, v - 0.5);
                    let mix = |p: f64, q: f64, t: f64| p + (q - p) * (t - t.floor());
                    let row = |y| mix(sample(a, y, k), sample(a + 1., y, k), a);
                    mix(row(b), row(b + 1.), b) as f32
                });
                self.store_color(self.index(x, y), color, [true; 4]);
            }
        }
    }
    pub fn clear(&mut self, color: bool, depth: bool) {
        for s in &mut self.extra {
            s.scissor = self.scissor;
            s.clear_color = self.clear_color;
            s.clear_depth = self.clear_depth;
            s.tests = self.tests;
            s.clear(color, depth)
        }
        let [l, b, r, t] = self.bounds();
        let c = self.clear_color;
        for y in b..t {
            for x in l..r {
                let i = self.index(x, y);
                if color {
                    self.masked_store(i, c)
                }
                if depth {
                    self.planes
                        .clear(x, y, Some(self.clear_depth), None, self.tests)
                }
            }
        }
    }
    pub fn read(&self, [x, y, w, h]: Rect, out: &mut [u8]) {
        if w == 0 || h == 0 {
            return;
        }
        for (j, pixel) in out
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .take(w as usize * h as usize)
            .enumerate()
        {
            let u = x.saturating_add((j % w as usize) as i32);
            let v = y.saturating_add((j / w as usize) as i32);
            if (u as usize) < self.size[0] && (v as usize) < self.size[1] {
                let i = self.index(u, v) * 4;
                pixel.copy_from_slice(&self.rgba[i..i + 4]);
                if !self.extra.is_empty() {
                    for (k, c) in pixel.iter_mut().enumerate() {
                        let total = *c as u16
                            + self.extra.iter().map(|s| s.rgba[i + k] as u16).sum::<u16>();
                        *c = ((total + 2) / 4) as u8;
                    }
                }
            }
        }
    }

    // With no varyings, equal clip coordinates produce identical fragments,
    // including discard decisions. Keep only the last copy so overlapping
    // triangles at other depths still see the original drawing order.
    pub fn compact_opaque_triangles(&self, vertices: &mut Vec<Vertex>) {
        if self.blend.enabled || self.depth_test || self.tests.stencil {
            return;
        }
        let mut seen = std::collections::HashSet::new();
        let mut start = vertices.len() / 3 * 3;
        let end = start;
        for i in (0..end).step_by(3).rev() {
            let key: [[u32; 4]; 3] =
                std::array::from_fn(|k| vertices[i + k].position.map(f32::to_bits));
            if seen.insert(key) {
                start -= 3;
                if start != i {
                    vertices.copy_within(i..i + 3, start);
                }
            }
        }
        vertices.copy_within(start..end, 0);
        vertices.truncate(end - start);
    }

    // Two triangles cover the viewport exactly if they use the four
    // clip-space corners and share a diagonal. Reject overlapping pairs
    // that share a horizontal or vertical edge instead.
    pub(super) fn covers_viewport(vertices: &[Vertex]) -> bool {
        if vertices.len() != 6 {
            return false;
        }
        let mut masks = [0u8; 2];
        for (i, v) in vertices.iter().enumerate() {
            let [x, y, z, w] = v.position;
            if w != 1. || x.abs() != 1. || y.abs() != 1. || !(-1. ..=1.).contains(&z) {
                return false;
            }
            masks[i / 3] |= 1 << (usize::from(x > 0.) + 2 * usize::from(y > 0.));
        }
        masks.iter().all(|m| m.count_ones() == 3) && matches!(masks[0] & masks[1], 0b1001 | 0b0110)
    }

    pub(super) fn fill_viewport(&mut self, color: Color, budget: &mut usize) -> bool {
        let [w, h] = self.size.map(|d| d as i32);
        let rect = [0, 0, w, h];
        let work = self.size[0] * self.size[1] * 2;
        if self.viewport != rect
            || self.bounds() != rect
            || self.tests.cull
            || self.tests.stencil
            || self.depth_test
            || self.blend.enabled
            || self.tests.color_mask != [true; 4]
            || self.bits != [8; 4]
            || self.channels != 4
            || self.class != super::version2::formats::Class::Unorm
            || !self.words.is_empty()
            || work == 0
            || work > *budget
        {
            return false;
        }
        *budget -= work;
        if self.covered(&Fragment::Normalized(color)) {
            self.passed = true;
            self.dirty = true;
            let pixels = Rc::make_mut(&mut self.rgba);
            pixels[..4].copy_from_slice(&bytes(color, self.srgb));
            // Doubling the initialized prefix keeps large writes in memcpy.
            let mut filled = 4;
            while filled < pixels.len() {
                let n = filled.min(pixels.len() - filled);
                pixels.copy_within(..n, filled);
                filled += n;
            }
        }
        true
    }

    pub fn primitives(
        &mut self,
        mode: i32,
        vertices: &[Vertex],
        v: &[usize],
        budget: &mut usize,
        shade: &mut Shade<'_>,
    ) -> bool {
        match mode {
            0 => v.iter().all(|&p| self.point(vertices[p], budget, shade)),
            1 => v
                .as_chunks::<2>()
                .0
                .iter()
                .all(|&[a, b]| self.segment(vertices[a], vertices[b], budget, shade)),
            2 | 3 => {
                v.windows(2)
                    .all(|p| self.segment(vertices[p[0]], vertices[p[1]], budget, shade))
                    && (mode != 2
                        || v.len() < 2
                        || self.segment(vertices[v[v.len() - 1]], vertices[v[0]], budget, shade))
            }
            4 => v
                .as_chunks::<3>()
                .0
                .iter()
                .all(|&tri| self.draw(tri.map(|i| vertices[i]), budget, shade)),
            5 => v.windows(3).enumerate().all(|(i, p)| {
                self.draw(
                    [p[i % 2], p[1 - i % 2], p[2]].map(|j| vertices[j]),
                    budget,
                    shade,
                )
            }),
            6 => (2..v.len())
                .all(|i| self.draw([v[0], v[i - 1], v[i]].map(|j| vertices[j]), budget, shade)),
            _ => unreachable!(),
        }
    }

    fn point(&mut self, v: Vertex, budget: &mut usize, shade: &mut Shade<'_>) -> bool {
        let [x, y, z, w] = v.position;
        if !v.position.iter().all(|c| c.is_finite()) || w <= 0. || z.abs() > w {
            return true;
        }
        let size = if v.point_size.is_nan() {
            1.
        } else {
            v.point_size.clamp(1., super::MAX_POINT_SIZE)
        };
        let [vx, vy, width, height] = self.viewport.map(|n| n as f32);
        let cx = vx + (x / w + 1.) * width * 0.5;
        let cy = vy + (y / w + 1.) * height * 0.5;
        let [l, b, r, t] = self.bounds();
        // Cover samples in the square centered at the projected vertex.
        // The point coordinate origin is the upper left of the square.
        let bounds = |center: f32, sample: f32| {
            let start = center - sample;
            ((start - size * 0.5).floor() as i32).saturating_add(1)
                ..((start + size * 0.5).floor() as i32).saturating_add(1)
        };
        let xs = bounds(cx, self.sample[0]);
        let ys = bounds(cy, self.sample[1]);
        let depth = self.tests.map_depth(z / w);
        for y in b.max(ys.start)..t.min(ys.end) {
            for x in l.max(xs.start)..r.min(xs.end) {
                if *budget == 0 {
                    return false;
                }
                *budget -= 1;
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let values = std::array::from_fn(|k| Interpolants {
                    vertices: [&v.varyings; 3],
                    provoking: &v.varyings,
                    flat: self.flat,
                    depth_range: self.tests.range,
                    point_coord: [
                        0.5 + (px + (k == 1) as u8 as f32 - cx) / size,
                        0.5 - (py + (k == 2) as u8 as f32 - cy) / size,
                    ],
                    ..Default::default()
                });
                let Some((fragment, z)) = shade(values, [px, py, depth, 1. / w]) else {
                    continue;
                };
                if self.covered(&fragment)
                    && self
                        .planes
                        .test([x, y], z, false, self.tests, self.depth_test)
                {
                    self.passed = true;
                    self.fragment(self.index(x, y), fragment);
                }
            }
        }
        true
    }

    // Clip first, then walk the major axis in window coordinates. Cap work
    // even for a huge viewport entirely outside the drawing buffer.
    fn segment(
        &mut self,
        mut a: Vertex,
        mut b: Vertex,
        budget: &mut usize,
        shade: &mut Shade<'_>,
    ) -> bool {
        let provoking = b.varyings;
        let mix = |a: Color, b: Color, t: f32| std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t);
        for axis in 0..3 {
            for sign in [-1., 1.] {
                let d = |v: Vertex| v.position[3] + sign * v.position[axis];
                let (p, q) = (d(a), d(b));
                if !p.is_finite() || !q.is_finite() || p < 0. && q < 0. {
                    return true;
                }
                if (p < 0.) != (q < 0.) {
                    let t = p / (p - q);
                    let hit = Vertex {
                        point_size: 1.,
                        position: mix(a.position, b.position, t),
                        varyings: std::array::from_fn(|i| mix(a.varyings[i], b.varyings[i], t)),
                    };
                    if p < 0. {
                        a = hit
                    } else {
                        b = hit
                    }
                }
            }
        }
        if a.position[3] <= 0. || b.position[3] <= 0. {
            return true;
        }
        let [x, y, w, h] = self.viewport.map(|x| x as f32);
        let project = |[u, v, z, q]: Color| {
            [
                x + (u / q + 1.) * w * 0.5,
                y + (v / q + 1.) * h * 0.5,
                self.tests.map_depth(z / q),
                1. / q,
            ]
        };
        let (p, q) = (project(a.position), project(b.position));
        let steps = (p[0] - q[0]).abs().max((p[1] - q[1]).abs()).ceil().max(1.) as usize;
        let Some(left) = budget.checked_sub(steps) else {
            return false;
        };
        *budget = left;
        let [l, bottom, r, top] = self.bounds();
        let sample = self.sample;
        let mut emit = |x: i32, y: i32, t: f32| {
            let [_, _, z, inv] = mix(p, q, t);
            let index = self.index(x, y);
            let Some((fragment, z)) = shade(
                [Interpolants {
                    vertices: [&a.varyings, &b.varyings, &b.varyings],
                    provoking: &provoking,
                    flat: self.flat,
                    weights: [(1. - t) * p[3], t * q[3], 0.],
                    sum: inv,
                    front_facing: true,
                    point_coord: [0.; 2],
                    depth_range: self.tests.range,
                }; 3],
                [x as f32 + 0.5, y as f32 + 0.5, z, inv],
            ) else {
                return;
            };
            if !self.covered(&fragment)
                || !self
                    .planes
                    .test([x, y], z, false, self.tests, self.depth_test)
            {
                return;
            }
            self.passed = true;
            self.fragment(index, fragment);
        };
        if sample == [0.5; 2] {
            for i in 0..steps {
                let t = i as f32 / steps as f32;
                let [x, y, ..] = mix(p, q, t);
                let (x, y) = (x.floor() as i32, y.floor() as i32);
                if x >= l && x < r && y >= bottom && y < top {
                    emit(x, y, t);
                }
            }
        } else {
            // Each sample must lie within the unit-width rectangle around the
            // segment. Walk its longer axis so even diagonals take linear work.
            let d = [q[0] - p[0], q[1] - p[1]];
            let len2 = d[0] * d[0] + d[1] * d[1];
            if len2 == 0. || !len2.is_finite() {
                return true;
            }
            let half = 0.5 * len2.sqrt();
            let major = usize::from(d[1].abs() > d[0].abs());
            let minor = 1 - major;
            let low = [l, bottom];
            let high = [r, top];
            let start = (p[major].min(q[major]) - 1.).floor() as i32;
            let end = (p[major].max(q[major]) + 1.).ceil() as i32;
            for u in low[major].max(start)..high[major].min(end) {
                let du = u as f32 + sample[major] - p[major];
                // Slope magnitude <= 1 puts covered samples within sqrt(2)/2
                // of the centerline along the minor axis.
                let center = (p[minor] + du / d[major] * d[minor]).floor() as i32;
                for v in low[minor].max(center.saturating_sub(1))
                    ..high[minor].min(center.saturating_add(2))
                {
                    let dv = v as f32 + sample[minor] - p[minor];
                    let along = du * d[major] + dv * d[minor];
                    let across = dv * d[major] - du * d[minor];
                    if (0.0..len2).contains(&along) && (-half..half).contains(&across) {
                        let [x, y] = if major == 0 { [u, v] } else { [v, u] };
                        emit(x, y, along / len2);
                    }
                }
            }
        }
        true
    }

    // Clip in homogeneous space before the perspective divide. This also
    // keeps the bounding rectangle finite when input vertices cross w=0.
    pub fn draw(
        &mut self,
        vertices: [Vertex; 3],
        budget: &mut usize,
        shade: &mut Shade<'_>,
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
                            varyings: std::array::from_fn(|i| {
                                mix(prev.varyings[i], next.varyings[i])
                            }),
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
            if !self.raster(
                [polygon[0], polygon[i - 1], polygon[i]],
                &vertices[2].varyings,
                budget,
                shade,
            ) {
                return false;
            }
        }
        true
    }

    fn window_position(&self, [u, t, z, q]: Color) -> Color {
        let [x, y, w, h] = self.viewport.map(|n| n as f32);
        // Quantize to SUBPIXEL_BITS so adjacent triangles agree on sample ownership.
        let snap = |v: f32| (v * 16.).round() / 16.;
        [
            snap(x + (u / q + 1.) * w * 0.5),
            snap(y + (t / q + 1.) * h * 0.5),
            self.tests.map_depth(z / q),
            1. / q,
        ]
    }

    fn raster(
        &mut self,
        mut v: [Vertex; 3],
        provoking: &Varyings,
        budget: &mut usize,
        shade: &mut Shade<'_>,
    ) -> bool {
        for vertex in &mut v {
            if vertex.position[3] <= 0. {
                return true;
            }
            vertex.position = self.window_position(vertex.position);
        }
        let edge = |a: Color, b: Color, x: f32, y: f32| {
            let [ax, ay, ..] = a.map(f64::from);
            let [bx, by, ..] = b.map(f64::from);
            ((bx - ax) * (y as f64 - ay) - (by - ay) * (x as f64 - ax)) as f32
        };
        let [a, b, c] = v.map(|p| p.position);
        let area = edge(a, b, c[0], c[1]);
        // Capture the facing before normalizing winding for edge tests.
        let back = (area < 0.) ^ self.tests.clockwise;
        if area == 0. || !area.is_finite() || self.tests.culled(back) {
            return true;
        }
        if area < 0. {
            v.swap(1, 2)
        }
        let [a, b, c] = v.map(|p| p.position);
        let bias = if self.tests.offset_enabled {
            let dzdx = ((b[2] - a[2]) * (c[1] - a[1]) - (c[2] - a[2]) * (b[1] - a[1])) / area.abs();
            let dzdy = ((c[2] - a[2]) * (b[0] - a[0]) - (b[2] - a[2]) * (c[0] - a[0])) / area.abs();
            let [factor, units] = self.tests.offset;
            factor * dzdx.abs().max(dzdy.abs()) + units * self.planes.resolution()
        } else {
            0.
        };
        let edges = [(b, c), (c, a), (a, b)];
        let [l, bottom, r, top] = self.bounds();
        let l = l.max(a[0].min(b[0]).min(c[0]).floor() as i32);
        let r = r.min(a[0].max(b[0]).max(c[0]).ceil() as i32);
        let bottom = bottom.max(a[1].min(b[1]).min(c[1]).floor() as i32);
        let top = top.min(a[1].max(b[1]).max(c[1]).ceil() as i32);
        if r <= l || top <= bottom {
            return true;
        }
        let Some(left) = budget.checked_sub((r - l) as usize * (top - bottom) as usize) else {
            return false;
        };
        *budget = left;
        for y in bottom..top {
            for x in l..r {
                let e = edges
                    .map(|(a, b)| edge(a, b, x as f32 + self.sample[0], y as f32 + self.sample[1]));
                if e.iter().zip(edges).any(|(&d, (a, b))| {
                    d < 0. || d == 0. && (b[1] > a[1] || b[1] == a[1] && b[0] < a[0])
                }) {
                    continue;
                }
                let i = self.index(x, y);
                let z =
                    ((a[2] * e[0] + b[2] * e[1] + c[2] * e[2]) / area.abs() + bias).clamp(0., 1.);
                // Coverage and depth are per sample. All covered samples of
                // this primitive share a fragment evaluation location. Prefer
                // the pixel center, then a covered sample for edge pixels.
                let (e, location) = if self.sample == [0.5; 2] {
                    (e, self.sample)
                } else {
                    [
                        [0.5, 0.5],
                        [0.375, 0.125],
                        [0.875, 0.375],
                        [0.125, 0.625],
                        [0.625, 0.875],
                    ]
                    .into_iter()
                    .find_map(|xy| {
                        let d = edges.map(|(a, b)| edge(a, b, x as f32 + xy[0], y as f32 + xy[1]));
                        d.iter().all(|&v| v >= 0.).then_some((d, xy))
                    })
                    .unwrap_or((e, self.sample))
                };
                // Perspective-correct helper positions one pixel away supply
                // the derivatives for implicit mipmap level selection.
                let interpolate = |e: [f32; 3]| {
                    let weights = [a[3] * e[0], b[3] * e[1], c[3] * e[2]];
                    Interpolants {
                        vertices: [&v[0].varyings, &v[1].varyings, &v[2].varyings],
                        provoking,
                        flat: self.flat,
                        weights,
                        sum: weights.iter().sum(),
                        front_facing: !back,
                        point_coord: [0.; 2],
                        depth_range: self.tests.range,
                    }
                };
                let dx = std::array::from_fn(|k| e[k] + edges[k].0[1] - edges[k].1[1]);
                let dy = std::array::from_fn(|k| e[k] + edges[k].1[0] - edges[k].0[0]);
                let inv = (a[3] * e[0] + b[3] * e[1] + c[3] * e[2]) / area.abs();
                let Some((fragment, z)) = shade(
                    [interpolate(e), interpolate(dx), interpolate(dy)],
                    [x as f32 + location[0], y as f32 + location[1], z, inv],
                ) else {
                    continue;
                };
                if !self.covered(&fragment)
                    || !self
                        .planes
                        .test([x, y], z, back, self.tests, self.depth_test)
                {
                    continue;
                }
                self.passed = true;
                self.fragment(i, fragment);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webgl2_multisample_lines_resolve_each_coverage_level() {
        for vertical in [false, true] {
            for (offset, red) in [(-0.5, 0), (-0.25, 64), (0., 128), (0.25, 191), (0.5, 255)] {
                let mut s = Surface::new([2, 2]);
                s.viewport = [0, 0, 2, 2];
                s.enable_multisampling();
                let [a, b] = [-1., 1.].map(|u| Vertex {
                    point_size: 1.,
                    position: if vertical {
                        [offset, -u, 0., 1.]
                    } else {
                        [u, offset, 0., 1.]
                    },
                    varyings: Varyings::default(),
                });
                let mut budget = 16;
                assert!(s.rasterize_canvas(false, |dst| dst.segment(
                    a,
                    b,
                    &mut budget,
                    &mut |_, pos| Some((Fragment::Normalized([1., 0., 0., 1.]), pos[2]))
                )));
                let pixels = s.resolved();
                for i in 0..2 {
                    let index = if vertical {
                        s.index(1, i)
                    } else {
                        s.index(i, 1)
                    };
                    assert_eq!(pixels[4 * index], red);
                }
            }
        }
    }

    #[test]
    fn webgl2_solid_quad_requires_shared_diagonal_and_full_coverage() {
        let [a, b, c, d] = [[-1., -1.], [1., -1.], [1., 1.], [-1., 1.]].map(|[x, y]| Vertex {
            point_size: 1.,
            position: [x, y, 0., 1.],
            varyings: Varyings::default(),
        });
        assert!(Surface::covers_viewport(&[a, b, c, a, c, d]));
        assert!(Surface::covers_viewport(&[d, b, a, c, d, b]));
        assert!(!Surface::covers_viewport(&[a, b, c, a, b, d]));
        assert!(!Surface::covers_viewport(&[a, b, c, a, b, c]));
        let mut clipped = d;
        clipped.position[2] = 2.;
        assert!(!Surface::covers_viewport(&[a, b, c, a, c, clipped]));

        let mut s = Surface::new([7, 3]);
        let old = s.rgba.clone();
        let color = [0., 0.5, 1., 1.];
        let mut budget = 42;
        s.scissor = Some([0, 0, 6, 3]);
        assert!(!s.fill_viewport(color, &mut budget));
        s.scissor = None;
        s.tests.color_mask[0] = false;
        assert!(!s.fill_viewport(color, &mut budget));
        s.tests.color_mask[0] = true;
        s.depth_test = true;
        assert!(!s.fill_viewport(color, &mut budget));
        s.depth_test = false;
        assert!(s.fill_viewport(color, &mut budget));
        assert!(s.passed && s.dirty);
        assert_eq!(budget, 0);
        assert_eq!(**old, vec![0; 84]);
        assert_eq!(*s.rgba, [0, 128, 255, 255].repeat(21));
    }

    #[test]
    fn webgl2_opaque_triangle_compaction_preserves_last_write_order() {
        let mut surface = Surface::new([2, 2]);
        let triangle = |z| {
            [[-1., -1.], [1., -1.], [0., 1.]].map(|[x, y]| Vertex {
                point_size: 1.,
                position: [x, y, z, 1.],
                varyings: Varyings::default(),
            })
        };
        let mut vertices = [triangle(0.), triangle(0.5), triangle(0.)].concat();
        surface.blend.enabled = true;
        surface.compact_opaque_triangles(&mut vertices);
        assert_eq!(vertices.len(), 9);
        surface.blend.enabled = false;
        surface.compact_opaque_triangles(&mut vertices);
        assert_eq!(vertices.len(), 6);
        assert_eq!(vertices[0].position[2], 0.5);
        assert_eq!(vertices[3].position[2], 0.);
    }

    #[test]
    fn webgl_subpixel_shared_diagonal_covers_each_sample_once() {
        let mut s = Surface::new([256, 256]);
        let mut budget = 256 * 256 * 2;
        let mut hits = vec![0; 256 * 256];
        let [a, b, c, d] =
            [[-1., -1.], [1., -1.], [0.9999999, 1.], [-1., 1.]].map(|[x, y]| Vertex {
                position: [x, y, 0., 1.],
                point_size: 1.,
                varyings: Varyings::default(),
            });
        for triangle in [[a, b, c], [c, d, a]] {
            assert!(s.draw(triangle, &mut budget, &mut |_, p| {
                hits[p[1] as usize * 256 + p[0] as usize] += 1;
                Some((Fragment::Normalized([1.; 4]), p[2]))
            }));
        }
        assert!(hits.iter().all(|&n| n == 1));
    }

    #[test]
    fn webgl_clips_to_frustum_and_depth_tests_interpolated_fragments() {
        let mut s = Surface::new([4, 4]);
        s.depth_test = true;
        let mut budget = 1024;
        // The long edges lie outside the viewport. At window coordinates
        // (1.5, 1.5) the two varying components both equal 1.5/8.
        let varying = |value| {
            let mut values = Varyings::default();
            values[0] = value;
            values
        };
        let vertices = [
            Vertex {
                point_size: 1.,
                position: [-1., -1., 0., 1.],
                varyings: varying([0., 0., 0., 1.]),
            },
            Vertex {
                point_size: 1.,
                position: [3., -1., 0., 1.],
                varyings: varying([1., 0., 0., 1.]),
            },
            Vertex {
                point_size: 1.,
                position: [-1., 3., 0., 1.],
                varyings: varying([0., 1., 0., 1.]),
            },
        ];
        assert!(s.draw(vertices, &mut budget, &mut |v, p| Some((
            Fragment::Normalized(std::array::from_fn(|i| v[0].component(i))),
            p[2]
        ))));
        let solid = |z| {
            vertices.map(|mut v| {
                v.position[2] = z;
                v.varyings[0] = [0., 0., 1., 1.];
                v
            })
        };
        assert!(s.draw(solid(0.5), &mut budget, &mut |v, p| Some((
            Fragment::Normalized(std::array::from_fn(|i| v[0].component(i))),
            p[2]
        ))));
        assert!(s.draw(solid(-2.), &mut budget, &mut |v, p| Some((
            Fragment::Normalized(std::array::from_fn(|i| v[0].component(i))),
            p[2]
        ))));
        let mut pixel = [0; 4];
        s.read([1, 1, 1, 1], &mut pixel);
        assert_eq!(pixel, [48, 48, 0, 255]);
        let mut nonlinear = Surface::new([4, 4]);
        assert!(nonlinear.draw(vertices, &mut budget, &mut |v, p| Some((
            Fragment::Normalized(std::array::from_fn(|i| v[0].component(i).powi(2))),
            p[2]
        ))));
        nonlinear.read([1, 1, 1, 1], &mut pixel);
        assert_eq!(pixel, [9, 9, 0, 255]);
        assert!(s.draw(solid(-0.5), &mut budget, &mut |v, p| Some((
            Fragment::Normalized(std::array::from_fn(|i| v[0].component(i))),
            p[2]
        ))));
        s.read([1, 1, 1, 1], &mut pixel);
        assert_eq!(pixel, [0, 0, 255, 255]);
    }
}
