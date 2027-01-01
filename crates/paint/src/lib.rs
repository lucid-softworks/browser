//! Page rasterization into straight-alpha RGBA8 surfaces. Software is the default.
//! The optional GPU backend records ordered primitives until finish_paint.

#[cfg(feature = "gpu")]
mod gpu;
#[cfg(feature = "gpu")]
pub use gpu::GpuPainter;

/// Canvas 2D display-list rasterizer (turns JS `<canvas>` command lists into RGBA bitmaps).
pub mod canvas;

/// A straight-alpha RGBA8 pixel buffer. `stride` is bytes per row (>= width * 4).
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub pixels: Vec<u8>,
    /// Optional clip rectangle (device px): when set, all primitives are additionally clipped to it
    /// (intersected with the framebuffer bounds). Drives CSS `overflow: hidden`/`clip`/`scroll`. The
    /// painter saves/restores it around a clipping box's subtree.
    pub clip: Option<Rect>,
    corners: Vec<Vec<(usize, [u8; 4], f32)>>,
    #[cfg(feature = "gpu")]
    recording: Option<Box<gpu::Recording>>,
    accelerated: bool,
}

/// An RGBA color, 0..=255 per channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
    pub const WHITE: Color = Color::rgb(255, 255, 255);
    pub const BLACK: Color = Color::rgb(0, 0, 0);
}

/// An axis-aligned rectangle in device pixels.
#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Framebuffer {
    /// Allocate a fully-opaque black framebuffer of the given size.
    pub fn new(width: u32, height: u32) -> Self {
        Self::solid(width, height, Color::rgb(0, 0, 0))
    }

    /// Allocate directly in the canvas color, avoiding a redundant opaque-black pass.
    pub fn solid(width: u32, height: u32, color: Color) -> Self {
        Self::solid_reusing(width, height, color, Vec::new())
    }

    /// Begin a page, optionally using hardware when compiled in and available.
    /// Call finish_paint before accessing the pixel storage directly.
    pub fn page_reusing(
        width: u32,
        height: u32,
        color: Color,
        pixels: Vec<u8>,
        prefer_gpu: bool,
    ) -> Self {
        #[cfg(feature = "gpu")]
        if prefer_gpu {
            if let Some(gpu) = GpuPainter::shared() {
                return gpu.begin(width, height, color, pixels);
            }
        }
        #[cfg(not(feature = "gpu"))]
        let _ = prefer_gpu;
        Self::solid_reusing(width, height, color, pixels)
    }

    /// Recycle storage only after a shell has released the previous frame.
    /// Every byte is overwritten, including when dimensions change.
    pub fn solid_reusing(width: u32, height: u32, color: Color, mut pixels: Vec<u8>) -> Self {
        let stride = width * 4;
        let size = stride as usize * height as usize;
        let rgba = [color.r, color.g, color.b, color.a];
        if pixels.capacity() < size {
            pixels = if rgba == [color.r; 4] {
                vec![color.r; size]
            } else {
                rgba.repeat(size / 4)
            };
        } else if rgba == [color.r; 4] {
            pixels.clear();
            pixels.resize(size, color.r);
        } else {
            pixels.resize(size, 0);
            pixels.as_chunks_mut::<4>().0.fill(rgba);
        }
        Self {
            width,
            height,
            stride,
            pixels,
            clip: None,
            corners: Vec::new(),
            #[cfg(feature = "gpu")]
            recording: None,
            accelerated: false,
        }
    }

    /// The effective drawable bounds `(x0, y0, x1, y1)`: the framebuffer rect intersected with the
    /// current clip rect (if any).
    #[inline]
    fn bounds(&self) -> (i32, i32, i32, i32) {
        let (mut x0, mut y0) = (0i32, 0i32);
        let (mut x1, mut y1) = (self.width as i32, self.height as i32);
        if let Some(c) = self.clip {
            x0 = x0.max(c.x);
            y0 = y0.max(c.y);
            x1 = x1.min(c.x + c.w);
            y1 = y1.min(c.y + c.h);
        }
        (x0, y0, x1, y1)
    }

    /// True if device pixel `(x, y)` is inside the current clip (and the framebuffer).
    #[inline]
    fn in_clip(&self, x: i32, y: i32) -> bool {
        let (x0, y0, x1, y1) = self.bounds();
        x >= x0 && y >= y0 && x < x1 && y < y1
    }

    /// Resolve deferred draws before reading or modifying pixel bytes. A CPU-only
    /// effect inside a rounded group must preserve the group's original backdrop.
    pub fn finish_paint(&mut self) {
        #[cfg(feature = "gpu")]
        if let Some(recording) = self.recording.take() {
            self.accelerated = recording.resolve(self);
        }
    }

    /// True when this surface received a completed GPU raster pass.
    pub fn accelerated(&self) -> bool {
        self.accelerated
    }

    /// Save the curved part of a clip. Pair a true result with pop_corners
    /// after painting the group, so overlapping children share one AA edge.
    pub fn push_corners(&mut self, rect: Rect, radius: f32) -> bool {
        let radius = radius.min(rect.w.min(rect.h) as f32 * 0.5);
        if radius <= 0. {
            return false;
        }
        #[cfg(feature = "gpu")]
        if self.record(rect, gpu::Op::Push(radius)) {
            return true;
        }
        self.corners
            .push(save_rounded_corners(self, rect, [radius; 4]));
        true
    }

    /// Clip four circular corners. CSS scales all radii by the same
    /// factor if a pair would overlap along any edge.
    pub fn push_corner_radii(&mut self, rect: Rect, radii: [f32; 4]) -> bool {
        if rect.w <= 0 || rect.h <= 0 {
            return false;
        }
        let [a, b, c, d] = radii;
        let scale = 1_f32
            .min(rect.w as f32 / (a + b).max(c + d))
            .min(rect.h as f32 / (a + d).max(b + c));
        // The GPU clip command supports only a uniform radius.
        self.finish_paint();
        self.corners
            .push(save_rounded_corners(self, rect, radii.map(|r| r * scale)));
        true
    }

    pub fn pop_corners(&mut self) {
        #[cfg(feature = "gpu")]
        if let Some(recording) = self.recording.as_mut() {
            recording.pop();
            return;
        }
        if let Some(saved) = self.corners.pop() {
            restore_rounded_corners(self, saved);
        }
    }

    /// Submit one coverage mask per glyph instead of one command per pixel.
    pub fn draw_glyph(&mut self, pen: i32, baseline: i32, glyph: &GlyphBitmap, color: Color) {
        let rect = Rect {
            x: pen + glyph.left,
            y: baseline + glyph.top,
            w: glyph.width as i32,
            h: glyph.height as i32,
        };
        self.draw_mask(rect, &glyph.coverage, color);
    }

    fn draw_mask(&mut self, rect: Rect, mask: &[u8], color: Color) {
        if rect.w <= 0
            || rect.h <= 0
            || color.a == 0
            || mask.len() < rect.w as usize * rect.h as usize
        {
            return;
        }
        #[cfg(feature = "gpu")]
        if self.record_bitmap(rect, mask, rect.w as u32, rect.h as u32, Some(color)) {
            return;
        }
        for (y, row) in mask
            .chunks_exact(rect.w as usize)
            .take(rect.h as usize)
            .enumerate()
        {
            for (x, &cov) in row.iter().enumerate() {
                if cov != 0 {
                    self.blend_coverage(rect.x + x as i32, rect.y + y as i32, cov, color);
                }
            }
        }
    }

    /// Fill the whole buffer with a solid color.
    pub fn clear(&mut self, c: Color) {
        self.finish_paint();
        for px in self.pixels.as_chunks_mut::<4>().0 {
            px[0] = c.r;
            px[1] = c.g;
            px[2] = c.b;
            px[3] = c.a;
        }
    }

    /// Source-over fill of an axis-aligned rect, clipped to the framebuffer (and any clip rect).
    pub fn fill_rect(&mut self, rect: Rect, c: Color) {
        self.fill_span::<false>(rect, c)
    }

    /// Keep gradient rows on the same rounding path as individual gradient samples.
    pub fn fill_gradient_row(&mut self, rect: Rect, c: Color) {
        self.fill_span::<true>(rect, c)
    }

    fn fill_span<const GRADIENT: bool>(&mut self, rect: Rect, c: Color) {
        #[cfg(feature = "gpu")]
        if self.record(rect, gpu::Op::Fill(c, 0., 0.)) {
            return;
        }
        let (cx0, cy0, cx1, cy1) = self.bounds();
        let x0 = rect.x.max(cx0);
        let y0 = rect.y.max(cy0);
        let x1 = (rect.x + rect.w).min(cx1);
        let y1 = (rect.y + rect.h).min(cy1);
        if x1 <= x0 || y1 <= y0 || c.a == 0 {
            return;
        }
        for y in y0..y1 {
            let row = (y as u32 * self.stride) as usize;
            let pixels = self.pixels[row + x0 as usize * 4..row + x1 as usize * 4]
                .as_chunks_mut::<4>()
                .0;
            if c.a == 255 {
                pixels.fill([c.r, c.g, c.b, 255]);
            } else if GRADIENT {
                for pixel in pixels {
                    blend_gradient(pixel, c);
                }
            } else {
                // Premultiply a constant source once. The destination factor
                // uses eight fractional bits so transparent black is identity.
                let alpha = u32::from(c.a);
                let rgb = [c.r, c.g, c.b].map(|v| (u32::from(v) * alpha + 127) / 255);
                for pixel in pixels {
                    if pixel[3] == 255 {
                        for (channel, src) in pixel.iter_mut().zip(rgb) {
                            *channel = (src + ((u32::from(*channel) * (256 - alpha)) >> 8)) as u8;
                        }
                    } else {
                        blend_over(pixel, c);
                    }
                }
            }
        }
    }

    /// Source-over fill of an axis-aligned rect with rounded corners of `radius` px, clipped to
    /// the framebuffer. The radius is clamped to half the smaller side. Pixels outside the
    /// quarter-circle at each corner are skipped; a 1px anti-aliased band softens the corner edge
    /// (coverage scaled by how far inside the circle the pixel center lies). A radius of 0 is a
    /// plain [`fill_rect`](Self::fill_rect).
    pub fn fill_round_rect(&mut self, rect: Rect, radius: f32, c: Color) {
        self.paint_round_rect(rect, radius, c, None);
    }

    /// Paint a uniform border without filling the interior or squaring off corners.
    pub fn stroke_round_rect(&mut self, rect: Rect, radius: f32, width: f32, c: Color) {
        if width > 0.0 && c.a != 0 {
            self.paint_round_rect(rect, radius, c, Some(width));
        }
    }

    fn paint_round_rect(&mut self, rect: Rect, radius: f32, c: Color, stroke: Option<f32>) {
        #[cfg(feature = "gpu")]
        if self.record(rect, gpu::Op::Fill(c, radius, stroke.unwrap_or(0.))) {
            return;
        }
        if radius <= 0.0 && stroke.is_none() {
            self.fill_rect(rect, c);
            return;
        }
        let r = radius
            .min(rect.w as f32 / 2.0)
            .min(rect.h as f32 / 2.0)
            .max(0.0);
        if r <= 0.0 && stroke.is_none() {
            self.fill_rect(rect, c);
            return;
        }
        let (cx0, cy0, cx1, cy1) = self.bounds();
        let x0 = rect.x.max(cx0);
        let y0 = rect.y.max(cy0);
        let x1 = (rect.x + rect.w).min(cx1);
        let y1 = (rect.y + rect.h).min(cy1);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        // Corner circle centers (in device pixels), inset by the radius from each corner.
        let left_cx = rect.x as f32 + r;
        let right_cx = (rect.x + rect.w) as f32 - r;
        let top_cy = rect.y as f32 + r;
        let bottom_cy = (rect.y + rect.h) as f32 - r;
        // Beyond both the corner radius and the stroke width, the inner
        // shape fully covers the outer one. Round outwards so even the
        // first skipped pixel center is at least half a pixel inside.
        let band = stroke.map(|width| width.max(r).ceil() as i32);
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            // Only the end caps need per-pixel coverage for a solid fill.
            if stroke.is_none() && py >= top_cy && py <= bottom_cy {
                self.fill_rect(
                    Rect {
                        x: x0,
                        y,
                        w: x1 - x0,
                        h: 1,
                    },
                    c,
                );
                continue;
            }
            let row = (y as u32 * self.stride) as usize;
            let (left_end, right_start) = match band {
                Some(b) if y - rect.y >= b && rect.y + rect.h - y > b => {
                    let left = rect.x.saturating_add(b).clamp(x0, x1);
                    let right = (rect.x + rect.w).saturating_sub(b).clamp(left, x1);
                    (left, right)
                }
                _ => (x1, x1),
            };
            for x in (x0..left_end).chain(right_start..x1) {
                let px = x as f32 + 0.5;
                // Determine which corner region (if any) this pixel is in.
                let cx = if px < left_cx {
                    Some(left_cx)
                } else if px > right_cx {
                    Some(right_cx)
                } else {
                    None
                };
                let cy = if py < top_cy {
                    Some(top_cy)
                } else if py > bottom_cy {
                    Some(bottom_cy)
                } else {
                    None
                };
                let mut coverage = match (cx, cy) {
                    (Some(cx), Some(cy)) => {
                        // In a corner: distance from the circle center, with 1px AA falloff.
                        let dist = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                        let edge = r - dist; // >0 inside, <0 outside
                        if edge >= 0.5 {
                            255
                        } else if edge <= -0.5 {
                            0
                        } else {
                            (((edge + 0.5) * 255.0).round()).clamp(0.0, 255.0) as u8
                        }
                    }
                    // Straight edges / interior: fully covered.
                    _ => 255,
                };
                if let Some(width) = stroke {
                    let inset = width.max(r);
                    let dx = (px - (rect.x as f32 + rect.w as f32 * 0.5)).abs()
                        - (rect.w as f32 * 0.5 - inset);
                    let dy = (py - (rect.y as f32 + rect.h as f32 * 0.5)).abs()
                        - (rect.h as f32 * 0.5 - inset);
                    let distance =
                        dx.max(0.).hypot(dy.max(0.)) + dx.max(dy).min(0.) - (r - width).max(0.);
                    let inner = ((0.5 - distance).clamp(0., 1.) * 255.).round() as u8;
                    coverage = coverage.saturating_sub(inner);
                }
                if coverage == 0 {
                    continue;
                }
                let i = row + (x as usize) * 4;
                let cc = Color {
                    a: ((c.a as u16 * coverage as u16) / 255) as u8,
                    ..c
                };
                blend_over(&mut self.pixels[i..i + 4], cc);
            }
        }
    }

    /// Paint a shadow outside the original rounded border, including when the
    /// element itself is transparent. Both rectangles are in device pixels.
    pub fn fill_outer_shadow(
        &mut self,
        core: Rect,
        core_radius: f32,
        border: Rect,
        radius: f32,
        blur: f32,
        color: Color,
    ) {
        #[cfg(feature = "gpu")]
        if self.record(
            core,
            gpu::Op::Shadow(color, core_radius, border, radius, blur),
        ) {
            return;
        }
        if core.w <= 0 || core.h <= 0 || color.a == 0 {
            return;
        }
        // Signed distance to the rounded edge, negative inside the box.
        fn distance(rect: Rect, radius: f32, x: f32, y: f32) -> f32 {
            let hw = rect.w as f32 * 0.5;
            let hh = rect.h as f32 * 0.5;
            let r = radius.max(0.).min(hw).min(hh);
            let dx = (x - rect.x as f32 - hw).abs() - hw + r;
            let dy = (y - rect.y as f32 - hh).abs() - hh + r;
            if dx > 0. && dy > 0. {
                (dx * dx + dy * dy).sqrt() - r
            } else {
                dx.max(dy) - r
            }
        }
        let (x0, y0, x1, y1) = self.bounds();
        let feather = blur.max(0.5);
        let pad = feather.ceil() as i32;
        let right = core.x.saturating_add(core.w).saturating_add(pad).min(x1);
        let bottom = core.y.saturating_add(core.h).saturating_add(pad).min(y1);
        let left = core.x.saturating_sub(pad).max(x0);
        if left >= right {
            return;
        }
        // The interior of the original border cannot receive an outer
        // shadow. Only the rounded corners need the distance test inside it.
        let corner = radius.max(0.).ceil() as i32;
        for y in core.y.saturating_sub(pad).max(y0)..bottom {
            let py = y as f32 + 0.5;
            let dy = y.saturating_sub(border.y);
            let inset = if dy < corner || dy >= border.h.saturating_sub(corner) {
                corner
            } else {
                0
            };
            let skip = border.x.saturating_add(inset).clamp(left, right);
            let resume = if y >= border.y && dy < border.h {
                border
                    .x
                    .saturating_add(border.w)
                    .saturating_sub(inset)
                    .clamp(skip, right)
            } else {
                skip
            };
            for x in (left..skip).chain(resume..right) {
                let px = x as f32 + 0.5;
                let outside = (distance(border, radius, px, py) + 0.5).clamp(0., 1.);
                if outside == 0. {
                    continue;
                }
                let edge = distance(core, core_radius, px, py);
                let coverage = if blur <= 0. {
                    // Subtract the covered fraction so coincident edges leave no fringe.
                    (outside - (edge + 0.5).clamp(0., 1.)).max(0.)
                } else {
                    // Approximate the blur with a smooth falloff across the shadow edge.
                    let t = (0.5 - edge / (2. * feather)).clamp(0., 1.);
                    outside * t * t * (3. - 2. * t)
                };
                let a = (color.a as f32 * coverage).round() as u8;
                if a != 0 {
                    let i = (y as u32 * self.stride) as usize + x as usize * 4;
                    blend_over(&mut self.pixels[i..i + 4], Color { a, ..color });
                }
            }
        }
    }

    /// Blit a decoded straight-alpha RGBA8 image into the destination rect `dst`, scaling with
    /// nearest-neighbour sampling and source-over compositing each pixel. `src` is
    /// `src_w * src_h * 4` bytes; out-of-range / empty inputs are ignored. The destination is
    /// clipped to the framebuffer.
    pub fn blit_rgba(&mut self, dst: Rect, src: &[u8], src_w: u32, src_h: u32) {
        #[cfg(feature = "gpu")]
        if self.record_bitmap(dst, src, src_w, src_h, None) {
            return;
        }
        self.blit_rgba_with(dst, src, src_w, src_h, std::convert::identity);
    }

    /// Map visible samples before compositing without copying the decoded image.
    pub fn blit_rgba_with(
        &mut self,
        dst: Rect,
        src: &[u8],
        src_w: u32,
        src_h: u32,
        map: impl Fn(Color) -> Color,
    ) {
        self.finish_paint();
        if src_w == 0 || src_h == 0 || dst.w <= 0 || dst.h <= 0 {
            return;
        }
        if src.len() < (src_w as usize) * (src_h as usize) * 4 {
            return;
        }
        let (cx0, cy0, cx1, cy1) = self.bounds();
        let x0 = dst.x.max(cx0);
        let y0 = dst.y.max(cy0);
        let x1 = (dst.x + dst.w).min(cx1);
        let y1 = (dst.y + dst.h).min(cy1);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        for y in y0..y1 {
            // Map this destination row back to a source row (nearest-neighbour).
            let sy = (((y - dst.y) as i64 * src_h as i64) / dst.h as i64) as u32;
            let sy = sy.min(src_h - 1);
            let drow = (y as u32 * self.stride) as usize;
            let srow = (sy * src_w) as usize * 4;
            for x in x0..x1 {
                let sx = (((x - dst.x) as i64 * src_w as i64) / dst.w as i64) as u32;
                let sx = sx.min(src_w - 1);
                let si = srow + (sx as usize) * 4;
                let c = Color {
                    r: src[si],
                    g: src[si + 1],
                    b: src[si + 2],
                    a: src[si + 3],
                };
                let di = drow + (x as usize) * 4;
                blend_over(&mut self.pixels[di..di + 4], map(c));
            }
        }
    }

    /// Blend a single coverage value (0..=255) of `c` at one pixel. Used by text painting
    /// once a [`GlyphRasterizer`] hands us coverage bitmaps.
    pub fn blend_coverage(&mut self, x: i32, y: i32, coverage: u8, c: Color) {
        #[cfg(feature = "gpu")]
        if self.record(
            Rect { x, y, w: 1, h: 1 },
            gpu::Op::Fill(
                Color {
                    a: (c.a as u16 * coverage as u16 / 255) as u8,
                    ..c
                },
                0.,
                0.,
            ),
        ) {
            return;
        }
        if !self.in_clip(x, y) {
            return;
        }
        let i = (y as u32 * self.stride) as usize + (x as usize) * 4;
        let scaled = Color {
            a: ((c.a as u16 * coverage as u16) / 255) as u8,
            ..c
        };
        blend_over(&mut self.pixels[i..i + 4], scaled);
    }
}

fn restore_rounded_corners(fb: &mut Framebuffer, corners: Vec<(usize, [u8; 4], f32)>) {
    // Restore the part of the parent outside the curve. Saving just the
    // affected corner pixels keeps this independent of the panel's length.
    for (i, before, coverage) in corners {
        for (channel, old) in fb.pixels[i..i + 4].iter_mut().zip(before) {
            *channel = (old as f32 + (*channel as f32 - old as f32) * coverage).round() as u8;
        }
    }
}

fn save_rounded_corners(fb: &Framebuffer, r: Rect, radii: [f32; 4]) -> Vec<(usize, [u8; 4], f32)> {
    let mut saved = Vec::new();
    let (x0, y0, x1, y1) = fb.bounds();
    let right = r.x.saturating_add(r.w);
    let bottom = r.y.saturating_add(r.h);
    for (i, radius) in radii.into_iter().enumerate() {
        if radius <= 0. {
            continue;
        }
        let size = radius.ceil() as i32;
        let left = matches!(i, 0 | 3);
        let top = i < 2;
        let x_start = if left {
            r.x
        } else {
            right.saturating_sub(size)
        };
        let y_start = if top {
            r.y
        } else {
            bottom.saturating_sub(size)
        };
        for y in y0.max(y_start)..y1.min(y_start.saturating_add(size)) {
            let dy = (radius - (if top { y - r.y } else { bottom - y - 1 }) as f32 - 0.5).max(0.);
            for x in x0.max(x_start)..x1.min(x_start.saturating_add(size)) {
                let dx =
                    (radius - (if left { x - r.x } else { right - x - 1 }) as f32 - 0.5).max(0.);
                let coverage = (radius + 0.5 - dx.hypot(dy)).clamp(0., 1.);
                if coverage < 1. {
                    let offset = y as usize * fb.stride as usize + x as usize * 4;
                    saved.push((
                        offset,
                        fb.pixels[offset..offset + 4].try_into().unwrap(),
                        coverage,
                    ));
                }
            }
        }
    }
    saved
}

/// Composite a sampled gradient color, rounding after combining both
/// contributions to avoid a systematic dark bias on overlapping fades.
pub fn blend_gradient(dst: &mut [u8], src: Color) {
    let a = u32::from(src.a);
    for (out, value) in dst.iter_mut().zip([src.r, src.g, src.b, 255]) {
        *out = ((u32::from(value) * a + u32::from(*out) * (255 - a) + 127) / 255) as u8;
    }
}

/// Straight-alpha source-over compositing of `src` onto one RGBA destination pixel.
fn blend_over(dst: &mut [u8], src: Color) {
    if src.a == 255 {
        dst[0] = src.r;
        dst[1] = src.g;
        dst[2] = src.b;
        dst[3] = 255;
        return;
    }
    if src.a == 0 {
        return;
    }
    let sa = src.a as u32;
    let ia = 255 - sa;
    dst[0] = ((src.r as u32 * sa + dst[0] as u32 * ia) / 255) as u8;
    dst[1] = ((src.g as u32 * sa + dst[1] as u32 * ia) / 255) as u8;
    dst[2] = ((src.b as u32 * sa + dst[2] as u32 * ia) / 255) as u8;
    dst[3] = (sa + dst[3] as u32 * ia / 255).min(255) as u8;
}

/// A rasterized glyph: a coverage (alpha) bitmap plus where to place it relative to the
/// pen position and how far to advance afterwards. Units are device pixels.
#[derive(Clone)]
pub struct GlyphBitmap {
    pub width: usize,
    pub height: usize,
    pub left: i32,
    pub top: i32,
    pub advance: f32,
    pub coverage: Vec<u8>,
}

/// Abstraction over whatever turns text into pixels. Today this is backed by a reused
/// crate; the eventual all-Rust rewrite swaps the implementation, not the callers.
pub trait GlyphRasterizer {
    /// Distances above and below the baseline, in device pixels.
    fn line_extents(&self, _px: f32) -> Option<(f32, f32)> {
        None
    }

    /// Horizontal adjustment before the second glyph of an unshaped pair.
    fn kerning(&self, _left: char, _right: char, _px: f32) -> f32 {
        0.
    }

    /// Shape a supported run and return its width. When painting, emit glyphs at
    /// offsets from the run's left baseline. Measurement needs no bitmaps.
    fn shape_run(
        &self,
        _text: &str,
        _px: f32,
        _weight: f32,
        _spacing: f32,
        _paint: Option<&mut dyn FnMut(f32, f32, GlyphBitmap)>,
    ) -> Option<f32> {
        None
    }

    /// Rasterize a single character at `px` pixels. Returns `None` for glyphs with no
    /// outline (e.g. space) — callers should still advance the pen by `advance`.
    fn rasterize(&self, ch: char, px: f32) -> Option<GlyphBitmap>;
    /// Rasterize at a fractional offset relative to the rounded pen position.
    /// Bitmap-only fonts can retain whole-pixel placement.
    fn rasterize_offset(&self, ch: char, px: f32, _dx: f32) -> Option<GlyphBitmap> {
        self.rasterize(ch, px)
    }
    /// Try synthesizing weight on the outline before rasterization.
    /// Returning None asks the painter to expand bitmap coverage instead.
    fn rasterize_bold_offset(&self, _ch: char, _px: f32, _dx: f32) -> Option<GlyphBitmap> {
        None
    }
    /// Horizontal advance for a character at `px` pixels (used for spaces / metrics).
    fn advance(&self, ch: char, px: f32) -> f32;
}

#[cfg(test)]
mod tests {
    #[test]
    fn solid_frame_matches_clear() {
        for color in [
            Color::rgb(255, 255, 255),
            Color {
                r: 12,
                g: 42,
                b: 35,
                a: 80,
            },
        ] {
            let mut expected = Framebuffer::new(13, 3);
            expected.clear(color);
            assert_eq!(Framebuffer::solid(13, 3, color).pixels, expected.pixels);
            let old = vec![91; 1024];
            let ptr = old.as_ptr();
            let reused = Framebuffer::solid_reusing(13, 3, color, old);
            assert_eq!(reused.pixels.as_ptr(), ptr);
            assert_eq!(reused.pixels, expected.pixels);
        }
    }

    use super::*;

    #[test]
    fn coincident_rounded_shadow_leaves_no_fringe() {
        let mut fb = Framebuffer::new(18, 18);
        let rect = Rect {
            x: 1,
            y: 1,
            w: 16,
            h: 16,
        };
        let before = fb.pixels.clone();
        fb.fill_outer_shadow(rect, 5., rect, 5., 0., Color::WHITE);
        assert_eq!(fb.pixels, before);
    }

    #[test]
    fn outer_shadow_clips_the_interior_but_preserves_rounded_corners() {
        let mut fb = Framebuffer::new(20, 20);
        let border = Rect {
            x: 3,
            y: 3,
            w: 14,
            h: 14,
        };
        let shadow = Rect {
            x: 1,
            y: 1,
            w: 18,
            h: 18,
        };
        fb.clip = Some(Rect {
            x: 2,
            y: 0,
            w: 18,
            h: 20,
        });
        fb.fill_outer_shadow(shadow, 0., border, 5., 0., Color::WHITE);
        let sample = |x: usize, y: usize| fb.pixels[(20 * y + x) * 4];
        assert_eq!(sample(1, 10), 0);
        assert_eq!(sample(2, 10), 255);
        assert_eq!(sample(3, 3), 255);
        assert_eq!(sample(3, 10), 0);
        assert_eq!(sample(10, 3), 0);
        assert_eq!(sample(16, 16), 255);
        assert_eq!(sample(17, 10), 255);
    }

    #[test]
    fn fill_rect_is_clipped_and_opaque() {
        let mut fb = Framebuffer::new(4, 4);
        fb.fill_rect(
            Rect {
                x: -1,
                y: -1,
                w: 2,
                h: 2,
            },
            Color::rgb(10, 20, 30),
        );
        // Pixel (0,0) should be painted; clipped negative region ignored.
        assert_eq!(&fb.pixels[0..4], &[10, 20, 30, 255]);
        // Pixel (2,2) untouched (still opaque black).
        let i = (2 * fb.stride + 2 * 4) as usize;
        assert_eq!(&fb.pixels[i..i + 4], &[0, 0, 0, 255]);
    }

    #[test]
    fn clip_rect_limits_fills_and_glyphs() {
        let mut fb = Framebuffer::new(8, 8);
        // Clip to a 2x2 region at (2,2). A full-buffer fill only paints inside it.
        fb.clip = Some(Rect {
            x: 2,
            y: 2,
            w: 2,
            h: 2,
        });
        fb.fill_rect(
            Rect {
                x: 0,
                y: 0,
                w: 8,
                h: 8,
            },
            Color::rgb(9, 9, 9),
        );
        // A glyph coverage pixel outside the clip is dropped too.
        fb.blend_coverage(0, 0, 255, Color::rgb(1, 2, 3));
        let at = |fb: &Framebuffer, x: u32, y: u32| {
            let i = (y * fb.stride + x * 4) as usize;
            [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
        };
        assert_eq!(at(&fb, 2, 2), [9, 9, 9], "inside clip painted");
        assert_eq!(at(&fb, 3, 3), [9, 9, 9], "inside clip painted");
        assert_eq!(at(&fb, 0, 0), [0, 0, 0], "outside clip + glyph dropped");
        assert_eq!(at(&fb, 4, 4), [0, 0, 0], "outside clip untouched");
    }

    #[test]
    fn blit_rgba_scales_with_nearest_neighbour() {
        // A 2x2 source: red, green / blue, white. Blit it filling a 4x4 buffer.
        let mut fb = Framebuffer::new(4, 4);
        fb.clear(Color::BLACK);
        let src: Vec<u8> = vec![
            255, 0, 0, 255, /* red   */ 0, 255, 0, 255, /* green */
            0, 0, 255, 255, /* blue  */ 255, 255, 255, 255, /* white */
        ];
        fb.blit_rgba(
            Rect {
                x: 0,
                y: 0,
                w: 4,
                h: 4,
            },
            &src,
            2,
            2,
        );
        let px = |x: usize, y: usize| {
            let i = (y as u32 * fb.stride) as usize + x * 4;
            &fb.pixels[i..i + 4]
        };
        // Each source pixel maps to the corresponding 2x2 quadrant.
        assert_eq!(px(0, 0), &[255, 0, 0, 255]); // top-left = red
        assert_eq!(px(3, 0), &[0, 255, 0, 255]); // top-right = green
        assert_eq!(px(0, 3), &[0, 0, 255, 255]); // bottom-left = blue
        assert_eq!(px(3, 3), &[255, 255, 255, 255]); // bottom-right = white
    }

    #[test]
    fn blit_rgba_composites_alpha_and_clips() {
        let mut fb = Framebuffer::new(2, 2);
        fb.clear(Color::BLACK);
        // A 1x1 half-transparent white image blitted over the whole (black) buffer.
        let src = vec![255u8, 255, 255, 128];
        // Destination extends past the buffer; must be clipped without panicking.
        fb.blit_rgba(
            Rect {
                x: 0,
                y: 0,
                w: 10,
                h: 10,
            },
            &src,
            1,
            1,
        );
        // ~50% white over black.
        assert!(fb.pixels[0] > 120 && fb.pixels[0] < 135);
    }

    #[test]
    fn round_rect_corner_is_clear_center_filled() {
        // A 16x16 rounded rect with a large radius. The very corner pixel is outside the
        // quarter-circle (untouched black), while the center is fully filled.
        let mut fb = Framebuffer::new(16, 16);
        fb.clear(Color::BLACK);
        fb.fill_round_rect(
            Rect {
                x: 0,
                y: 0,
                w: 16,
                h: 16,
            },
            8.0,
            Color::rgb(255, 0, 0),
        );
        let px = |x: usize, y: usize| {
            let i = (y as u32 * fb.stride) as usize + x * 4;
            &fb.pixels[i..i + 4]
        };
        // Top-left corner pixel: outside the circle → still black.
        assert_eq!(px(0, 0), &[0, 0, 0, 255]);
        // Center: fully red.
        assert_eq!(px(8, 8), &[255, 0, 0, 255]);
    }

    #[test]
    fn clipped_round_strokes_keep_fractional_edges_and_blend_once() {
        let mut fb = Framebuffer::new(24, 16);
        fb.clear(Color::BLACK);
        let ink = Color {
            a: 128,
            ..Color::WHITE
        };
        let rect = Rect {
            x: -1,
            y: 0,
            w: 24,
            h: 16,
        };
        fb.clip = Some(Rect {
            x: 0,
            y: 4,
            w: 23,
            h: 8,
        });
        fb.stroke_round_rect(rect, 3.5, 1.5, ink);
        let red = |x: usize, y: usize| fb.pixels[y * fb.stride as usize + x * 4];
        assert_eq!(red(0, 8), 63);
        assert_eq!(red(1, 8), 0);
        assert_eq!(red(20, 8), 0);
        assert_eq!(red(21, 8), 63);
        assert_eq!(red(22, 8), 128);
        assert_eq!(red(22, 12), 0);

        // Overlapping side bands must never composite a translucent pixel twice.
        let mut narrow = Framebuffer::new(5, 16);
        narrow.clear(Color::BLACK);
        narrow.stroke_round_rect(
            Rect {
                x: 0,
                y: 0,
                w: 5,
                h: 16,
            },
            1.0,
            3.0,
            ink,
        );
        for x in 0..5 {
            assert_eq!(narrow.pixels[8 * narrow.stride as usize + x * 4], 128);
        }
    }

    #[test]
    fn round_rect_zero_radius_is_plain_fill() {
        let mut fb = Framebuffer::new(4, 4);
        fb.clear(Color::BLACK);
        fb.fill_round_rect(
            Rect {
                x: 0,
                y: 0,
                w: 4,
                h: 4,
            },
            0.0,
            Color::rgb(10, 20, 30),
        );
        assert_eq!(&fb.pixels[0..4], &[10, 20, 30, 255]);
    }

    #[test]
    fn translucent_fill_and_sampled_gradient_preserve_channel_precision() {
        let mut fb = Framebuffer::new(1, 1);
        fb.clear(Color::rgb(50, 100, 200));
        let source = Color {
            r: 85,
            g: 127,
            b: 222,
            a: 128,
        };
        fb.fill_rect(
            Rect {
                x: 0,
                y: 0,
                w: 1,
                h: 1,
            },
            source,
        );
        assert_eq!(&fb.pixels[..4], &[68, 114, 211, 255]);
        let mut pixel = [51, 101, 201, 255];
        blend_gradient(
            &mut pixel,
            Color {
                r: 0,
                g: 0,
                b: 0,
                a: 60,
            },
        );
        assert_eq!(pixel, [39, 77, 154, 255]);
    }

    #[test]
    fn opacity_scaled_fill_blends() {
        // Filling with a half-alpha color over black yields ~50% gray (proves alpha scaling for
        // the opacity-threading path, which pre-scales each fill's alpha).
        let mut fb = Framebuffer::new(1, 1);
        fb.clear(Color::BLACK);
        fb.fill_rect(
            Rect {
                x: 0,
                y: 0,
                w: 1,
                h: 1,
            },
            Color {
                r: 255,
                g: 255,
                b: 255,
                a: 128,
            },
        );
        assert!(
            fb.pixels[0] > 120 && fb.pixels[0] < 135,
            "got {}",
            fb.pixels[0]
        );
    }

    #[test]
    fn coverage_blends_halfway() {
        let mut fb = Framebuffer::new(1, 1);
        fb.clear(Color::BLACK);
        fb.blend_coverage(0, 0, 128, Color::WHITE);
        // ~50% white over black.
        assert!(fb.pixels[0] > 120 && fb.pixels[0] < 135);
    }
}
