use crate::*;
mod surfaces;
pub(crate) use surfaces::{reads_backdrop, Collector};
pub use surfaces::{PageLayers, PageSurface};

/// Recursively paint a layout box and its children, translating every box by the fixed
/// pixel offset `(ox, oy)` and vertically clipping to `[clip_top, clip_bottom]`.
///
/// For each box, in order: (a) fill the border box with `background_color` (if any);
/// (b) paint the four border edges; (c) draw text content at the content rect. Then recurse.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_box(
    fb: &mut Framebuffer,
    fonts: Fonts,
    b: &layout::LayoutBox,
    ox: f32,
    oy: f32,
    clip_top: f32,
    clip_bottom: f32,
    images: &PageImages,
    generated_images: &GeneratedImages,
    video: &mut Option<media::Capture>,
    canvas_bitmaps: &HashMap<dom::NodeId, DecodedImage>,
    svg_bitmaps: &HashMap<dom::NodeId, DecodedImage>,
    mask_bitmaps: &HashMap<layout::BoxOrigin, DecodedImage>,
    bg_bitmaps: &HashMap<layout::BoxOrigin, BoxBackground>,
    canvas_bg_node: Option<dom::NodeId>,
    sel_ranges: &[Option<(usize, usize)>],
    run_idx: &mut usize,
    sel_styles: &HashMap<dom::NodeId, SelStyle>,
    collector: Option<&mut Collector<'_>>,
) {
    // The base device-space transform is a pure translation by the scroll offset. CSS `transform`
    // declarations compose additional affines on top per-box.
    let xf = Affine::translate(ox, oy);
    paint_box_opacity(
        fb,
        fonts,
        b,
        &xf,
        clip_top,
        clip_bottom,
        images,
        generated_images,
        video,
        canvas_bitmaps,
        svg_bitmaps,
        mask_bitmaps,
        bg_bitmaps,
        canvas_bg_node,
        64 * 1024 * 1024,
        1.0,
        sel_ranges,
        run_idx,
        (0.0, fb.width as f32),
        None,
        None,
        sel_styles,
        collector,
        false,
    );
}

/// A highlighted run's resolved (forced-colors-aware) highlight-pseudo colors — `(background, text,
/// underline)` — for a `::selection` or `::highlight(name)`, keyed by the originating element's node
/// id. `None` components are absent (e.g. no underline; a `::selection` never carries one). Empty for
/// a plain mouse-drag selection, which paints the default highlight.
pub(crate) type SelStyle = (
    Option<(u8, u8, u8)>,
    Option<(u8, u8, u8)>,
    Option<(u8, u8, u8)>,
);

/// Forced-colors backplate pre-pass: paint each text line's Canvas backplate spanning the full line
/// box (the nearest block ancestor's content width), BEFORE any glyphs are drawn. A single line can
/// hold several inline fragments (each its own text box); painting per-fragment in the main pass
/// would let a later fragment's full-width backplate erase an earlier fragment's text. Running this
/// first puts every backplate beneath all glyphs. Only active in forced colors mode; a no-op
/// otherwise. Axis-aligned (scroll-translated) boxes only — CSS-transformed subtrees are skipped.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_backplates(
    fb: &mut Framebuffer,
    b: &layout::LayoutBox,
    ox: f32,
    oy: f32,
    clip_top: f32,
    clip_bottom: f32,
    line_x: (f32, f32),
    has_bg_image: bool,
) {
    // The backplate exists to keep text legible over a background IMAGE. With no image the canvas is
    // a flat system color and a Canvas backplate would be invisible (and the WPT refs only simulate
    // backplates for the image cases), so skip the pre-pass entirely.
    if !style::forced_colors_active() || !has_bg_image {
        return;
    }
    fn walk(
        fb: &mut Framebuffer,
        b: &layout::LayoutBox,
        xf: &Affine,
        clip_top: f32,
        clip_bottom: f32,
        line_x: (f32, f32),
    ) {
        // A CSS transform makes the mapping non-axis-aligned; backplates under one are rare — skip
        // the subtree rather than mis-place them.
        if b.style
            .extras
            .as_deref()
            .and_then(|e| e.transform)
            .is_some()
        {
            return;
        }
        let border = b.dimensions.border_box();
        let content = b.dimensions.content;
        // A block establishes the line-box extent for its inline descendants.
        let line_x = if b.style.display_block {
            let (lx, _) = xf.apply(content.x, content.y);
            let (rx, _) = xf.apply(content.x + content.width, content.y);
            (lx.min(rx), lx.max(rx))
        } else {
            line_x
        };
        let is_backplate = b.style.visible
            && matches!(b.content, layout::BoxContent::Text(_))
            && b.style.background_color == Some((255, 255, 255));
        if is_backplate {
            let (_, dy0) = xf.apply(border.x, border.y);
            let (_, dy1) = xf.apply(border.x + border.width, border.y + border.height);
            let (y0, y1) = (dy0.min(dy1), dy0.max(dy1));
            if y1 > clip_top && y0 < clip_bottom {
                fb.fill_rect(
                    Rect {
                        x: line_x.0.round() as i32,
                        y: y0.round() as i32,
                        w: (line_x.1 - line_x.0).round().max(0.0) as i32,
                        h: (y1 - y0).round().max(1.0) as i32,
                    },
                    Color {
                        r: 255,
                        g: 255,
                        b: 255,
                        a: 255,
                    },
                );
            }
        }
        for child in &b.children {
            walk(fb, child, xf, clip_top, clip_bottom, line_x);
        }
    }
    walk(
        fb,
        b,
        &Affine::translate(ox, oy),
        clip_top,
        clip_bottom,
        line_x,
    );
}

/// A 2D affine mapping a CSS-space point `(x, y)` to a device-space point: `x' = a*x + c*y + e`,
/// `y' = b*x + d*y + f`. Used to remap painted geometry for CSS `transform` (and to carry the
/// scroll translation). Translate + scale stay axis-aligned (painted exactly); rotation/skew make
/// it non-axis-aligned (background/border rects rasterized as transformed quads; text supports exact quarter turns).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Affine {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

impl Affine {
    /// Layout has already applied translations. Share the remaining transform
    /// and its origin between painting and hit testing.
    pub(crate) fn for_box(b: &layout::LayoutBox) -> Option<Self> {
        let extras = b.style.extras.as_deref()?;
        let m = extras.transform?;
        let origin = extras.transform_origin;
        let border = b.dimensions.border_box();
        let ox = border.x + origin.fraction.0 * border.width + origin.offset.0;
        let oy = border.y + origin.fraction.1 * border.height + origin.offset.1;
        // Layout already shifted this subtree by the resolved translation.
        // Apply the remaining transform around its shifted origin.
        let pivot = Affine {
            a: m[0],
            b: m[1],
            c: m[2],
            d: m[3],
            e: m[4],
            f: m[5],
        };
        let to_origin = Affine::translate(ox, oy);
        let from_origin = Affine::translate(-ox, -oy);
        Some(to_origin.then(&pivot).then(&from_origin))
    }

    pub(crate) fn unmap(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let det = self.a * self.d - self.b * self.c;
        if det == 0. || !det.is_finite() {
            return None;
        }
        let (x, y) = (x - self.e, y - self.f);
        Some((
            (self.d * x - self.c * y) / det,
            (self.a * y - self.b * x) / det,
        ))
    }

    fn translate(tx: f32, ty: f32) -> Affine {
        Affine {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            e: tx,
            f: ty,
        }
    }
    /// Map a CSS point to device space.
    pub(crate) fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }
    /// `self` ∘ `m`: apply `m` first (in CSS space), then `self`.
    fn then(&self, m: &Affine) -> Affine {
        Affine {
            a: self.a * m.a + self.c * m.b,
            b: self.b * m.a + self.d * m.b,
            c: self.a * m.c + self.c * m.d,
            d: self.b * m.c + self.d * m.d,
            e: self.a * m.e + self.c * m.f + self.e,
            f: self.b * m.e + self.d * m.f + self.f,
        }
    }
    /// True if the linear part has no rotation/skew (axis-aligned: b == c == 0), so a rect stays a
    /// rect and can be filled with the fast axis-aligned primitives.
    fn is_axis_aligned(&self) -> bool {
        self.b.abs() < 1e-4 && self.c.abs() < 1e-4
    }
}

/// Map a CSS-space rect `(x, y, w, h)` through an axis-aligned affine into a device `Rect`.
/// Opposite corners suffice when the transform preserves or swaps the axes.
pub(crate) fn xf_rect(xf: &Affine, x: f32, y: f32, w: f32, h: f32) -> Rect {
    let (x0, y0) = xf.apply(x, y);
    let (x1, y1) = xf.apply(x + w, y + h);
    let (lx, rx) = (x0.min(x1), x0.max(x1));
    let (ty, by) = (y0.min(y1), y0.max(y1));
    Rect {
        x: lx.round() as i32,
        y: ty.round() as i32,
        // Adjacent grid areas must snap their shared edge to the same
        // pixel, including when the track width is fractional.
        w: (rx.round() as i32).saturating_sub(lx.round() as i32),
        h: (by.round() as i32).saturating_sub(ty.round() as i32),
    }
}

// Replaced content snaps the fitted edges, not the size in isolation. Adjacent
// images with a fractional width must agree on the same shared device pixel.
fn image_rect(xf: &Affine, x: f32, y: f32, w: f32, h: f32) -> Rect {
    let (left, top) = xf.apply(x, y);
    let (right, bottom) = xf.apply(x + w, y + h);
    let x = left.round() as i32;
    let y = top.round() as i32;
    Rect {
        x,
        y,
        w: (right.round() as i32).saturating_sub(x),
        h: (bottom.round() as i32).saturating_sub(y),
    }
}

fn filter_rgb(mut rgb: [f32; 3], filters: &[style::ColorMatrix]) -> [f32; 3] {
    for m in filters {
        rgb = m.map(|[r, g, b, k]| (r * rgb[0] + g * rgb[1] + b * rgb[2] + k).clamp(0., 1.));
    }
    rgb
}

fn image_sample(mut color: Color, filters: &[style::ColorMatrix], opacity: f32) -> Color {
    if !filters.is_empty() {
        let rgb = [color.r, color.g, color.b].map(|v| f32::from(v) / 255.);
        [color.r, color.g, color.b] = filter_rgb(rgb, filters).map(|v| (v * 255.).round() as u8);
    }
    color.a = scale_alpha(color.a, opacity);
    color
}

/// Map device pixel centers back into the replaced element. A transformed
/// bounding rectangle alone loses both the orientation and the source axes.
fn paint_transformed_image(
    fb: &mut Framebuffer,
    xf: &Affine,
    b: &layout::LayoutBox,
    img: &DecodedImage,
    opacity: f32,
) {
    let r = b.dimensions.content;
    let det = xf.a * xf.d - xf.b * xf.c;
    if det == 0. || !det.is_finite() || img.w == 0 || img.h == 0 || r.width <= 0. || r.height <= 0.
    {
        return;
    }
    let (ox, oy) = xf.apply(r.x, r.y);
    let (dx, dy) = (xf.a * r.width, xf.b * r.width);
    let (ex, ey) = (xf.c * r.height, xf.d * r.height);
    let span = |origin: f32, a: f32, b: f32, limit: u32| {
        let start = origin + a.min(0.) + b.min(0.);
        let end = origin + a.max(0.) + b.max(0.);
        (start.floor() as i32).max(0)..(end.ceil() as i32).min(limit as i32)
    };
    let xs = span(ox, dx, ex, fb.width);
    let ys = span(oy, dy, ey, fb.height);
    let (left, top, width, height) = image_target(b, img, r.width, r.height);
    for y in ys {
        for x in xs.clone() {
            let u = x as f32 + 0.5 - ox;
            let v = y as f32 + 0.5 - oy;
            let px = (xf.d * u - xf.c * v) / det;
            let py = (xf.a * v - xf.b * u) / det;
            if !(0.0..r.width).contains(&px) || !(0.0..r.height).contains(&py) {
                continue;
            }
            let sx = (px - left) / width;
            let sy = (py - top) / height;
            if !(0.0..1.0).contains(&sx) || !(0.0..1.0).contains(&sy) {
                continue;
            }
            let ix = ((sx * img.w as f32) as u32).min(img.w - 1);
            let iy = ((sy * img.h as f32) as u32).min(img.h - 1);
            let i = (iy as usize * img.w as usize + ix as usize) * 4;
            let filters = b.style.image_filters.as_deref().unwrap_or_default();
            let [r, g, b, a] = img.rgba[i..i + 4] else {
                unreachable!()
            };
            fb.blend_coverage(
                x,
                y,
                255,
                image_sample(Color { r, g, b, a }, filters, opacity),
            );
        }
    }
}

fn image_target(
    b: &layout::LayoutBox,
    img: &DecodedImage,
    width: f32,
    height: f32,
) -> (f32, f32, f32, f32) {
    let Some(fit) = b.style.image_fit else {
        return (0., 0., width, height);
    };
    let natural = (img.w as f32, img.h as f32);
    let ratio = Some(natural.0 / natural.1.max(1.));
    let (w, h) = match fit {
        layout::ImageFit::Natural => natural,
        layout::ImageFit::ScaleDown if natural.0 <= width && natural.1 <= height => natural,
        layout::ImageFit::Cover => fit_size(ratio, width, height, style::BgSize::Cover),
        layout::ImageFit::Contain | layout::ImageFit::ScaleDown => {
            fit_size(ratio, width, height, style::BgSize::Contain)
        }
    };
    let center = style::BgLen::Pct(0.5);
    let (x, y) = b
        .style
        .extras
        .as_ref()
        .and_then(|e| e.object_position)
        .unwrap_or((center, center));
    (bg_offset(x, width, w), bg_offset(y, height, h), w, h)
}

/// Scale a u8 alpha by an effective opacity in 0.0..=1.0.
pub(crate) fn scale_alpha(a: u8, opacity: f32) -> u8 {
    round_channel(a as f32 * opacity.clamp(0.0, 1.0))
}

/// Fit an end marker without splitting combining sequences or emoji.
fn ellipsize<'a>(
    text: &'a str,
    available: f32,
    marker_width: f32,
    font: &dyn GlyphRasterizer,
    px: f32,
    spacing: f32,
    word_spacing: f32,
    at_line_start: bool,
) -> &'a str {
    let mut width = marker_width;
    let mut previous = None;
    for (start, cluster) in layout::grapheme_indices(text) {
        for ch in cluster.chars() {
            if let Some(left) = previous {
                width += font.kerning(left, ch, px);
            }
            width += font.advance(ch, px)
                + spacing
                + if matches!(ch, ' ' | '\u{a0}') {
                    word_spacing
                } else {
                    0.
                };
            previous = Some(ch);
        }
        if width > available {
            // When the first character cannot fit with the marker, clip it instead.
            if start == 0 && at_line_start {
                return cluster;
            }
            return &text[..start];
        }
    }
    text
}

/// Paint a box, multiplying every painted alpha by `effective_opacity` (the product of this
/// box's and all ancestor `opacity` values). This approximates group opacity without an offscreen
/// layer: each fill/blit/glyph is composited at the scaled alpha rather than the whole subtree
/// being flattened first, so overlapping descendants may show seams — acceptable for our purposes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_box_opacity(
    fb: &mut Framebuffer,
    fonts: Fonts,
    b: &layout::LayoutBox,
    xf: &Affine,
    clip_top: f32,
    clip_bottom: f32,
    images: &PageImages,
    generated_images: &GeneratedImages,
    video: &mut Option<media::Capture>,
    canvas_bitmaps: &HashMap<dom::NodeId, DecodedImage>,
    svg_bitmaps: &HashMap<dom::NodeId, DecodedImage>,
    mask_bitmaps: &HashMap<layout::BoxOrigin, DecodedImage>,
    bg_bitmaps: &HashMap<layout::BoxOrigin, BoxBackground>,
    canvas_bg_node: Option<dom::NodeId>,
    mask_budget: usize,
    parent_opacity: f32,
    sel_ranges: &[Option<(usize, usize)>],
    run_idx: &mut usize,
    // Device-px content left/right of the nearest block ancestor — the line-box extent a forced
    // colors backplate spans (the WPT refs paint a full-width Canvas block behind each text line,
    // not just the glyph run).
    line_x: (f32, f32),
    ellipsis_end: Option<(f32, &layout::PaintStyle)>,
    inherited_fill: Option<&dyn Fn(i32, i32) -> Color>,
    sel_styles: &HashMap<dom::NodeId, SelStyle>,
    mut collector: Option<&mut Collector<'_>>,
    surface_root: bool,
) {
    if let Some(c) = collector.as_deref_mut().filter(|c| c.candidate(b)) {
        let transform = Affine::for_box(b).map_or(*xf, |local| xf.then(&local));
        let clip = intersect_clip(fb.clip, surfaces::viewport(fb));
        if let Some(r) = surfaces::local_bounds(b, transform, fb)
            .filter(|r| (r.w as usize * r.h as usize * 4) <= c.budget && clip.w > 0 && clip.h > 0)
        {
            let mut local = Framebuffer::solid(
                r.w as u32,
                r.h as u32,
                Color {
                    r: 0,
                    g: 0,
                    b: 0,
                    a: 0,
                },
            );
            c.budget -= local.pixels.len();
            let offset = Affine::translate(-r.x as f32, -r.y as f32);
            paint_box_opacity(
                &mut local,
                fonts,
                b,
                &offset,
                0.,
                r.h as f32,
                images,
                generated_images,
                video,
                canvas_bitmaps,
                svg_bitmaps,
                mask_bitmaps,
                bg_bitmaps,
                canvas_bg_node,
                mask_budget,
                1.,
                sel_ranges,
                run_idx,
                (0., r.w as f32),
                None,
                None,
                sel_styles,
                None,
                true,
            );
            c.split(fb);
            c.push(
                local,
                transform.then(&Affine::translate(r.x as f32, r.y as f32)),
                parent_opacity * b.style.opacity.clamp(0., 1.),
                clip,
                b.node.map(|n| n.0),
            );
            return;
        }
    }
    // This box's opacity multiplies into the inherited (effective) opacity for itself + subtree.
    let opacity = if surface_root {
        1.
    } else {
        parent_opacity * b.style.opacity.clamp(0.0, 1.0)
    };

    let border = b.dimensions.border_box();
    let content = b.dimensions.content;
    // A block establishes the line-box extent for its inline descendants (used by the backplate).
    let line_x = if b.style.display_block {
        let (lx, _) = xf.apply(content.x, content.y);
        let (rx, _) = xf.apply(content.x + content.width, content.y);
        (lx.min(rx), lx.max(rx))
    } else {
        line_x
    };
    let radius = b.style.border_radius_for(border.width, border.height);
    let extras = b.style.extras.as_deref();

    // The backdrop covers the viewport before the dialog's own clips apply.
    if let Some(style::Rgba { r, g, b, a }) = extras.and_then(|e| e.modal_backdrop) {
        fb.fill_rect(
            Rect {
                x: 0,
                y: 0,
                w: fb.width as i32,
                h: fb.height as i32,
            },
            Color { r, g, b, a },
        );
    }
    // Fast-path: the common no-transform box keeps the incoming affine. A CSS `transform` composes
    // an extra affine pivoted at the transform-origin (in this box's border-box space), so the box
    // *and its whole subtree* are remapped by that affine (translate/scale exactly; rotate/skew via
    // transformed quads for fills).
    let local_xf;
    let xf: &Affine = if let Some(transform) = Affine::for_box(b).filter(|_| !surface_root) {
        local_xf = xf.then(&transform);
        &local_xf
    } else {
        xf
    };

    let axis = xf.is_axis_aligned();
    // Anchor all descendant runs to one background, including across line breaks.
    let clipped = extras.filter(|e| e.clip_to_text && !style::forced_colors_active());
    let bounds = clipped.map(|_| xf_rect(xf, border.x, border.y, border.width, border.height));
    let sampler = clipped
        .and_then(|e| e.background_gradient.as_ref())
        .zip(bounds)
        .map(|(g, r)| gradient_sampler(g, r));
    let sample = |x: i32, y: i32| {
        if let Some(ref grad) = sampler {
            let c = grad(x as f32 + 0.5, y as f32 + 0.5);
            Color {
                r: c.r,
                g: c.g,
                b: c.b,
                a: scale_alpha(c.a, opacity),
            }
        } else {
            let (r, g, bv) = b.style.background_color.unwrap_or_default();
            Color {
                r,
                g,
                b: bv,
                a: if b.style.background_color.is_some() {
                    scale_alpha(b.style.background_alpha, opacity)
                } else {
                    0
                },
            }
        }
    };
    let text_background: Option<&dyn Fn(i32, i32) -> Color> = if clipped.is_some() {
        Some(&sample)
    } else {
        inherited_fill
    };
    // Device-space vertical extent of the box (for the visible-band clip). With a non-axis-aligned
    // transform we conservatively take the bounding box of the four mapped corners.
    let (top, bottom) = {
        let y0 = border.y.min(content.y);
        let y1 = (border.y + border.height).max(content.y + content.height);
        let x0 = border.x.min(content.x);
        let x1 = (border.x + border.width).max(content.x + content.width);
        let corners = [
            xf.apply(x0, y0),
            xf.apply(x1, y0),
            xf.apply(x0, y1),
            xf.apply(x1, y1),
        ];
        let mut t = f32::MAX;
        let mut bt = f32::MIN;
        for (_, cy) in corners {
            t = t.min(cy);
            bt = bt.max(cy);
        }
        (t, bt)
    };
    let offscreen = bottom < clip_top || top >= clip_bottom;

    // Cull the whole offscreen subtree — don't even recurse — so a long page (e.g. browserscore's
    // 14M-px DOM with every <details> open) doesn't walk thousands of off-viewport boxes per frame.
    // Overflowing descendants can still intersect the viewport. Selection also
    // requires visiting every text run to preserve global run indices.
    if offscreen && !b.may_overflow_vertically && sel_ranges.is_empty() {
        return;
    }

    // Save only visible pixels. Nested masks share a bounded scratch budget.
    let outer_clip = fb.clip;
    if let Some(r) = b.clip_rect() {
        fb.clip = Some(intersect_clip(
            outer_clip,
            xf_rect(xf, r.x, r.y, r.width, r.height),
        ));
    }
    let mask = extras
        .and_then(|e| e.mask_gradient.as_deref())
        .filter(|_| axis)
        .and_then(|gradient| {
            let dst = xf_rect(xf, border.x, border.y, border.width, border.height);
            Backdrop::capture(fb, dst, mask_budget).map(|layer| (layer, gradient, dst))
        });
    let remaining_budget = mask_budget - mask.as_ref().map_or(0, |(m, _, _)| m.pixels.len());
    // Include visible overflow. Save the clipped backdrop and paint the group
    // over transparent black so gaps between descendants stay transparent.
    let filters = extras
        .and_then(|e| e.group_filters.as_deref())
        .unwrap_or_default();
    // A fixed, clipped stacking context with a fade can paint into its own
    // transparent surface. Quantize coverage there before compositing it
    // with the scrolling backdrop, as in the layered renderer.
    fn contains_gradient(b: &layout::LayoutBox) -> bool {
        b.style
            .extras
            .as_deref()
            .is_some_and(|e| e.background_gradient.is_some())
            || b.children.iter().any(contains_gradient)
    }
    let isolate = !surface_root
        && b.style.fixed
        && b.style.clips_overflow
        && contains_gradient(b)
        && !surfaces::reads_backdrop(b);
    let layer = if !filters.is_empty() || isolate {
        let viewport = Rect {
            x: 0,
            y: 0,
            w: fb.width as i32,
            h: fb.height as i32,
        };
        Backdrop::capture(fb, viewport, remaining_budget)
    } else {
        None
    };
    let remaining_budget = remaining_budget - layer.as_ref().map_or(0, |l| l.pixels.len());
    if let Some(layer) = &layer {
        layer.for_each_row(fb, |_, row, _| row.fill(0));
    }

    // `visibility: hidden`/`collapse` keeps the box in layout (so children still position and the
    // run counter still advances below) but paints none of its OWN content. Children are recursed
    // regardless — `visibility` inherits, but a descendant can opt back in with `visibility: visible`.
    let mut grid_colors = None;
    if !offscreen && opacity > 0.0 && b.style.visible {
        // Captions take part in wrapper geometry, outside the table grid.
        let mut border = border;
        // CSS2 §10.6.1: padding and borders of a non-replaced inline
        // start at the content area. Half-leading belongs to the line.
        if matches!(b.content, layout::BoxContent::Text(_)) {
            // Align the painted content area with the same baseline as the
            // glyphs. Line height changes the half-leading, not the extent
            // of an inline's background, padding or border.
            let natural = b.style.normal_text_height.unwrap_or(b.style.font_size);
            if b.style.vertical_flow {
                // Half-leading belongs to the cross axis. Preserve the full
                // inline advance even for a sideways run spanning many glyphs.
                border.x += (b.dimensions.content.width - natural) * 0.5;
                border.width += natural - b.dimensions.content.width;
                if axis && xf.d == 1. && b.style.background_color.is_some() {
                    let (_, y) = xf.apply(border.x, border.y);
                    border.height = (y + border.height).round() - y.round();
                }
            } else {
                if let Some(height) = b.style.line_height {
                    // Use the same strut as the normal baseline. A named
                    // face includes its own leading, while the platform
                    // fallback uses the em box. Extra CSS leading is split
                    // equally above and below the painted content.
                    let strut = if b.style.normal_text_height.is_some()
                        && fonts.family_face(b.style.font_family.as_deref()).is_some()
                    {
                        natural
                    } else {
                        b.style.font_size
                    };
                    border.y += (height - strut) * 0.5;
                }
                border.height += natural - b.dimensions.content.height;
                // Use shared horizontal edges for adjacent inline backgrounds.
                if axis && xf.a == 1. && b.style.background_color.is_some() {
                    let (x, _) = xf.apply(border.x, border.y);
                    border.width = (x + border.width).round() - x.round();
                }
            }
        }
        if (b.style.is_table_cell || b.style.vertical_flow) && axis && xf.a == 1. && xf.d == 1. {
            // Snap grid and vertical line boundaries. Two adjacent half-pixel
            // tracks must share the same physical edge.
            let (x, y) = xf.apply(border.x, border.y);
            border.width = (x + border.width).round() - x.round();
            border.height = (y + border.height).round() - y.round();
        }
        if let Some((top, bottom)) = extras.and_then(|e| e.table_captions) {
            border.y += top;
            border.height = (border.height - top - bottom).max(0.);
        }
        // In forced colors mode the cascade keeps a visited link's color/border as LinkText (so
        // getComputedStyle can't leak visited state); map that LinkText to VisitedText for painting.
        let vlink = |c: (u8, u8, u8)| {
            if b.style.visited_link && c == (0, 0, 238) {
                (85, 26, 139)
            } else {
                c
            }
        };
        if let Some(ex) = extras.filter(|ex| axis && ex.backdrop_blur > 0.) {
            let dst = xf_rect(xf, border.x, border.y, border.width, border.height);
            blur_backdrop(
                fb,
                dst,
                radius * xf.a.abs(),
                ex.backdrop_blur * xf.a.abs(),
                &ex.backdrop_colors,
                opacity,
            );
        }
        // (0) OUTER box-shadows: painted BEFORE the background so the box sits on top.
        if let Some(ex) = extras {
            for sh in &ex.box_shadows {
                if !sh.inset {
                    paint_box_shadow(fb, xf, &b.dimensions, radius, sh, opacity);
                }
            }
        }

        let clip_background = axis
            && extras.and_then(|e| e.corner_radii).is_some_and(|radii| {
                let dst = xf_rect(xf, border.x, border.y, border.width, border.height);
                fb.push_corner_radii(dst, radii.map(|r| r * xf.a.abs()))
            });
        if let Some(row) = b.style.row_background {
            let color = Color {
                r: row.r,
                g: row.g,
                b: row.b,
                a: scale_alpha(row.a, opacity),
            };
            fill_box(
                fb,
                xf,
                border.x,
                border.y,
                border.width,
                border.height,
                0.,
                color,
                axis,
            );
        }

        // (a) Background fills the border box: a gradient if set, else the solid color. When the box
        // carries a `mask-image`, the background is composited only through the mask's opaque pixels
        // (the icon technique: `background: currentColor; mask: url(icon.svg)`) — see `paint_masked_bg`.
        let paint_background = |fb: &mut Framebuffer| {
            let mask_cov = b.origin().and_then(|n| mask_bitmaps.get(&n));
            if let Some(cov) = mask_cov {
                if let Some((r, g, bl)) = b.style.background_color {
                    // Masked solid background: stamp the color through the coverage alpha.
                    let c = Color {
                        r,
                        g,
                        b: bl,
                        a: scale_alpha(b.style.background_alpha, opacity),
                    };
                    paint_masked_bg(fb, xf, border, cov, c, axis);
                } else if let Some(grad) = extras.and_then(|e| e.background_gradient.as_ref()) {
                    // Gradient-as-background under a mask is out of scope (the icon technique uses a solid
                    // color). Paint the gradient unmasked so something shows. Rare.
                    paint_gradient_fill(fb, xf, border, radius, grad, opacity, axis);
                }
            } else if let Some((r, g, bl)) = b.style.background_color {
                let c = Color {
                    r,
                    g,
                    b: bl,
                    a: scale_alpha(b.style.background_alpha, opacity),
                };
                // Forced-colors backplate: a per-line text fragment's Canvas background is painted by the
                // separate `paint_backplates` pre-pass (full line-box width, before any glyphs), so skip
                // it here — re-painting it now would overwrite an earlier inline fragment's glyphs.
                let _ = line_x;
                let is_backplate = matches!(b.content, layout::BoxContent::Text(_))
                    && (r, g, bl) == (255, 255, 255)
                    && style::forced_colors_active();
                // The canvas already painted the propagated color underneath its image.
                // Filling the originating box again would cover that image.
                let on_canvas = canvas_bg_node.is_some() && b.node == canvas_bg_node;
                if !is_backplate && !on_canvas {
                    let area = match extras.and_then(|e| e.color_clip) {
                        Some(layout::BackgroundBox::Content) => b.dimensions.content,
                        Some(layout::BackgroundBox::Padding) => b.dimensions.padding_box(),
                        _ => border,
                    };
                    let inset = (area.x - border.x).max(area.y - border.y);
                    fill_box(
                        fb,
                        xf,
                        area.x,
                        area.y,
                        area.width,
                        area.height,
                        (radius - inset).max(0.),
                        c,
                        axis,
                    );
                }
            }

            if let Some(ex) = extras.filter(|e| e.background_images.is_empty()) {
                if let Some(grad) = ex
                    .background_gradient
                    .as_ref()
                    .filter(|_| mask_cov.is_none())
                {
                    // The default background positioning area is the padding box.
                    let border = if b.dimensions.border_box() == border {
                        b.dimensions.padding_box()
                    } else {
                        border
                    };
                    if let Some(([w, h], (x, y))) = ex.gradient_tile.filter(|_| axis) {
                        let width = resolve_bg_len(w, border.width).unwrap_or(border.width);
                        let height = resolve_bg_len(h, border.height).unwrap_or(border.height);
                        if width > 0. && height > 0. {
                            let tile = layout::Rect {
                                x: border.x + bg_offset(x, border.width, width),
                                y: border.y + bg_offset(y, border.height, height),
                                width,
                                height,
                            };
                            let saved = fb.clip;
                            fb.clip = Some(intersect_clip(
                                saved,
                                xf_rect(xf, border.x, border.y, border.width, border.height),
                            ));
                            paint_gradient_fill(fb, xf, tile, 0., grad, opacity, axis);
                            fb.clip = saved;
                        }
                    } else if !ex.gradient_boxes.is_empty() && axis {
                        paint_box_gradients(
                            fb,
                            xf,
                            &b.dimensions,
                            radius,
                            grad,
                            &ex.gradient_boxes,
                            opacity,
                        );
                    } else {
                        paint_gradient_fill(fb, xf, border, radius, grad, opacity, axis);
                    }
                }
            }

            // (a2) `background-image: url(...)`: composed per-box into a border-box-sized bitmap (image
            // placed/tiled per size/repeat/position; transparent elsewhere), blitted source-over atop the
            // background color. Axis-aligned only (rotated boxes skip the image — rare).
            if axis {
                if let Some(bg) = b.origin().and_then(|n| bg_bitmaps.get(&n)) {
                    let img = &bg.bitmap;
                    let dst = xf_rect(xf, border.x, border.y, border.width, border.height);
                    if dst.w > 0 && dst.h > 0 && dst.y < clip_bottom as i32 {
                        if opacity >= 0.999 {
                            fb.blit_rgba(dst, &img.rgba, img.w, img.h);
                        } else {
                            let mut scaled = img.rgba.clone();
                            for px in scaled.as_chunks_mut::<4>().0 {
                                px[3] = scale_alpha(px[3], opacity);
                            }
                            fb.blit_rgba(dst, &scaled, img.w, img.h);
                        }
                    }
                }
            }

            // The first CSS background layer is frontmost. Paint it even
            // if the underlying image failed to load.
            if mask_cov.is_none() {
                if let Some(grad) = extras
                    .filter(|e| !e.background_images.is_empty())
                    .and_then(|e| e.background_gradient.as_ref())
                {
                    paint_gradient_fill(fb, xf, border, radius, grad, opacity, axis);
                }
            }
        };
        if clipped.is_none() {
            if let Some(cells) = extras.and_then(|ex| ex.table_cell_clips.as_deref()) {
                // A track shares a single image origin across its cells.
                // Border spacing belongs to the table's background alone.
                let saved = fb.clip;
                for cell in cells {
                    let clip = xf_rect(
                        xf,
                        border.x + cell.x,
                        border.y + cell.y,
                        cell.width,
                        cell.height,
                    );
                    fb.clip = Some(intersect_clip(saved, clip));
                    paint_background(fb);
                }
                fb.clip = saved;
            } else {
                paint_background(fb);
            }
        }
        // (b) Borders. Collapsed cells reserve half of each winning
        // stroke in layout and paint it centered on the shared grid line.
        let e = b.dimensions.border;
        let (r, g, b_channel) = b.style.border_color;
        let colors = b
            .style
            .border_colors
            .unwrap_or(
                [style::Rgba {
                    r,
                    g,
                    b: b_channel,
                    a: 255,
                }; 4],
            )
            .map(|c| {
                let (r, g, b) = vlink((c.r, c.g, c.b));
                Color {
                    r,
                    g,
                    b,
                    a: scale_alpha(c.a, opacity),
                }
            });
        // A missing side (including a sliced inline edge) has no join.
        // Its computed color must not change how the other sides snap.
        let widths = [e.top, e.right, e.bottom, e.left];
        let mut painted = colors.iter().zip(widths).filter(|(_, w)| *w > 0.);
        let bc = painted.next().map_or(colors[0], |(color, _)| *color);
        let collapsed_cell = b.style.is_table_cell
            && b.style.border_collapse == style::BorderCollapse::Collapse
            && (e.top > 0.0 || e.right > 0.0 || e.bottom > 0.0 || e.left > 0.0);
        if collapsed_cell {
            grid_colors = Some(colors);
        } else if radius == 0.
            && (painted.any(|(c, _)| *c != bc)
                || b.style
                    .border_styles
                    .iter()
                    .zip(widths)
                    .any(|(kind, width)| {
                        width > 0.
                            && matches!(
                                kind,
                                style::BorderStyle::Groove
                                    | style::BorderStyle::Ridge
                                    | style::BorderStyle::Double
                            )
                    }))
        {
            // Adjacent differently colored borders meet along the diagonal between
            // outer and inner corners. A zero-size box collapses each side into a
            // triangle, as used for dropdown arrows with transparent side borders.
            let (x, y) = (border.x, border.y);
            let (right, bottom) = (x + border.width, y + border.height);
            let outer = [
                xf.apply(x, y),
                xf.apply(right, y),
                xf.apply(right, bottom),
                xf.apply(x, bottom),
            ];
            let inner = [
                xf.apply(x + e.left, y + e.top),
                xf.apply(right - e.right, y + e.top),
                xf.apply(right - e.right, bottom - e.bottom),
                xf.apply(x + e.left, bottom - e.bottom),
            ];
            for (i, thickness) in widths.into_iter().enumerate() {
                if thickness > 0. && colors[i].a != 0 {
                    let j = (i + 1) % 4;
                    let point = |k: usize, t: f32| {
                        (
                            outer[k].0 + (inner[k].0 - outer[k].0) * t,
                            outer[k].1 + (inner[k].1 - outer[k].1) * t,
                        )
                    };
                    let mut stripe = |start, end, color| {
                        fill_quad(
                            fb,
                            [
                                point(i, start),
                                point(j, start),
                                point(j, end),
                                point(i, end),
                            ],
                            color,
                        )
                    };
                    let color = colors[i];
                    match b.style.border_styles[i] {
                        style::BorderStyle::Double if thickness >= 3. => {
                            let fraction = (thickness / 3.).round() / thickness;
                            stripe(0., fraction, color);
                            stripe(1. - fraction, 1., color);
                        }
                        kind @ (style::BorderStyle::Groove | style::BorderStyle::Ridge)
                            if thickness >= 2. =>
                        {
                            // Opposing bevels meet halfway through the border.
                            let dark = |c: u8| ((c as u16 * 2) / 3) as u8;
                            let light = |c: u8| ((c as u16 * 2 + 255) / 3) as u8;
                            let low = Color {
                                r: dark(color.r),
                                g: dark(color.g),
                                b: dark(color.b),
                                ..color
                            };
                            let high = Color {
                                r: light(color.r),
                                g: light(color.g),
                                b: light(color.b),
                                ..color
                            };
                            let inset = (kind == style::BorderStyle::Groove) == matches!(i, 0 | 3);
                            stripe(0., 0.5, if inset { low } else { high });
                            stripe(0.5, 1., if inset { high } else { low });
                        }
                        _ => stripe(0., 1., color),
                    }
                }
            }
        } else if axis
            && radius > 0.
            && e.top > 0.
            && e.top == e.bottom
            && e.top == e.left
            && e.top == e.right
            && colors.iter().all(|c| *c == bc)
        {
            let dst = xf_rect(xf, border.x, border.y, border.width, border.height);
            let scale = xf.a.abs();
            fb.stroke_round_rect(dst, radius * scale, e.top * scale, bc);
        } else {
            if e.top > 0.0 {
                fill_box(
                    fb,
                    xf,
                    border.x,
                    border.y,
                    border.width,
                    e.top,
                    radius.min(e.top.max(1.0)),
                    colors[0],
                    axis,
                );
            }
            if e.bottom > 0.0 {
                fill_box(
                    fb,
                    xf,
                    border.x,
                    border.y + border.height - e.bottom,
                    border.width,
                    e.bottom,
                    radius.min(e.bottom.max(1.0)),
                    colors[2],
                    axis,
                );
            }
            if e.left > 0.0 {
                fill_box(
                    fb,
                    xf,
                    border.x,
                    border.y,
                    e.left,
                    border.height,
                    0.0,
                    colors[3],
                    axis,
                );
            }
            if e.right > 0.0 {
                fill_box(
                    fb,
                    xf,
                    border.x + border.width - e.right,
                    border.y,
                    e.right,
                    border.height,
                    0.0,
                    colors[1],
                    axis,
                );
            }
        }

        if clip_background {
            fb.pop_corners();
        }
        if let Some((width, color, offset)) = extras.and_then(|ex| ex.outline) {
            // Negative offsets can move the inner edge to the center on each axis.
            let dx = width + offset.max(-border.width * 0.5);
            let dy = width + offset.max(-border.height * 0.5);
            let dst = xf_rect(
                xf,
                border.x - dx,
                border.y - dy,
                border.width + 2. * dx,
                border.height + 2. * dy,
            );
            let scale = xf.a.abs();
            let outer_radius = if radius > 0. {
                (radius + width + offset).max(0.)
            } else {
                0.
            };
            fb.stroke_round_rect(
                dst,
                outer_radius * scale,
                width * scale,
                Color {
                    r: color.r,
                    g: color.g,
                    b: color.b,
                    a: scale_alpha(color.a, opacity),
                },
            );
        }

        // Inset shadows sit above the background and below the content.
        if let Some(ex) = extras {
            for sh in &ex.box_shadows {
                if sh.inset {
                    paint_box_shadow(fb, xf, &b.dimensions, radius, sh, opacity);
                }
            }
        }

        // (c) Text content, at the content rect's baseline. Don't paint into the console area.
        // For arbitrary skew and non-quadrant angles only the origin is transformed.
        if let layout::BoxContent::Text(s) = &b.content {
            // Draw the run in the same face layout measured it with: the first `font-family` that
            // names a loaded `@font-face`, else the system font. Drawing in the system font instead
            // would mis-render any web-font text (e.g. a fallback face whose 'F' glyph spells PASS).
            let font = fonts
                .pick(b.style.font_family.as_deref(), b.style.font_weight)
                .with_kerning(b.style.kerning)
                .with_combination(
                    b.style.vertical_flow
                        && b.glyph_rotation == layout::GlyphRotation::None
                        && b.style.text_combine_upright != style::TextCombineUpright::None,
                );
            let (dx, dy) = xf.apply(content.x, content.y);
            if dy < clip_bottom || xf.b < 0. || xf.d < 0. {
                // Scale font size by the affine's average linear magnitude so scale() enlarges text.
                let sx = (xf.a * xf.a + xf.b * xf.b).sqrt();
                let sy = (xf.c * xf.c + xf.d * xf.d).sqrt();
                let scale = ((sx + sy) * 0.5).max(0.01);
                let fs = b.style.font_size * scale;
                let ta = scale_alpha(255, opacity);
                let tc = vlink(b.style.color);
                // A run covered by a resolved `::selection` (a programmatic getSelection() highlight,
                // keyed by the originating element) carries its own background + text colors. When the
                // whole run is selected, repaint its glyphs in the `::selection` text color.
                let sel_style = b.node.and_then(|n| sel_styles.get(&n)).copied();
                let sel_range = sel_ranges.get(*run_idx).copied().flatten();
                let fully_selected =
                    matches!(sel_range, Some((0, ce)) if ce > 0 && ce >= s.chars().count());
                let (glyph, alpha) = match (fully_selected, sel_style, b.style.text_fill) {
                    (true, Some((_, Some(fg), _)), _) => (fg, 255),
                    (_, _, Some(c)) if !style::forced_colors_active() => ((c.r, c.g, c.b), c.a),
                    _ => (tc, b.style.color_alpha),
                };
                let color = Color {
                    r: glyph.0,
                    g: glyph.1,
                    b: glyph.2,
                    a: scale_alpha(alpha, opacity),
                };
                let x = dx;
                let ascent = font.line_baseline(s, b.style.font_size, b.style.line_height) * scale;
                let baseline = (dy + ascent).round();
                // Selection highlight: if this run (identified by its DFS index) has a selected
                // character sub-range, fill a rect behind those glyphs BEFORE drawing the text so the
                // glyphs stay legible on top. Advance widths use the SAME scaled font size +
                // letter-spacing the glyph painter uses, so the band lines up exactly. A `::selection`
                // background (opaque) overrides the default translucent mouse-selection blue; a
                // transparent `::selection` background paints no box.
                if !s.is_empty() {
                    if let Some((cs, ce)) = sel_range {
                        let ls = b.style.letter_spacing * scale;
                        let mut hx0 = x;
                        let mut pen = x;
                        for (i, ch) in s.chars().enumerate() {
                            if i == cs {
                                hx0 = pen;
                            }
                            pen += font.advance(ch, fs)
                                + ls
                                + if matches!(ch, ' ' | '\u{a0}') {
                                    b.style.word_spacing * scale
                                } else {
                                    0.
                                };
                            if i + 1 == ce {
                                break;
                            }
                        }
                        // If the range starts at 0, hx0 stays at the run's left edge.
                        let hx1 = pen;
                        let top = dy.round() as i32;
                        // A `::selection` highlight spans the run's full line box (matching an
                        // element background — the WPT refs simulate it with one); the default
                        // mouse-selection band uses the glyph-ish `1.25em`.
                        let h = if sel_style.is_some() {
                            let (_, by) = xf.apply(content.x, content.y + content.height);
                            (by - dy).round().max(1.0) as i32
                        } else {
                            (fs * 1.25).round().max(1.0) as i32
                        };
                        let w = (hx1 - hx0).round() as i32;
                        let hl = match sel_style {
                            Some((Some(bg), _, _)) => Some(Color {
                                r: bg.0,
                                g: bg.1,
                                b: bg.2,
                                a: ta,
                            }),
                            Some((None, _, _)) => None, // transparent highlight background
                            None => Some(Color {
                                r: 74,
                                g: 144,
                                b: 255,
                                a: scale_alpha(102, opacity),
                            }),
                        };
                        if w > 0 {
                            if let Some(hl) = hl {
                                fb.fill_rect(
                                    Rect {
                                        x: hx0.round() as i32,
                                        y: top,
                                        w,
                                        h,
                                    },
                                    hl,
                                );
                            }
                        }
                    }
                }
                // Only shorten painted glyphs. Selection, copying and scroll geometry
                // continue to use the original text and its full advance.
                let right = dx + content.width * sx;
                let overflow = ellipsis_end.filter(|(end, _)| dx < *end && right > *end);
                let mut marker_x = None;
                let mut x = x;
                let shortened = overflow.map(|(end, owner)| {
                    let marker = owner.text_ellipsis.as_deref().unwrap_or_default();
                    let width = fonts.measure_width(
                        marker,
                        owner.font_size * scale,
                        owner.font_weight,
                        owner.font_family.as_deref(),
                        owner.kerning,
                    ) + marker.chars().count() as f32 * owner.letter_spacing * scale;

                    if owner.ellipsis_rtl {
                        // Keep a suffix of the visually ordered run. Its right
                        // edge stays fixed as the leftmost clusters disappear.
                        let mut start = s.len();
                        let mut pen = right;
                        let mut next = None;
                        for (index, cluster) in layout::grapheme_indices(s).rev() {
                            let mut left = pen;
                            for ch in cluster.chars().rev() {
                                left -= font.advance(ch, fs) + b.style.letter_spacing * scale;
                                if let Some(c) = next {
                                    left -= font.kerning(ch, c, fs);
                                }
                                if matches!(ch, ' ' | '\u{a0}') {
                                    left -= b.style.word_spacing * scale;
                                }
                                next = Some(ch);
                            }
                            if left < end + width - 0.01 {
                                break;
                            }
                            start = index;
                            pen = left;
                        }
                        x = pen;
                        marker_x = Some(pen - width);
                        return &s[start..];
                    }
                    ellipsize(
                        s,
                        end - dx,
                        width,
                        &font,
                        fs,
                        b.style.letter_spacing * scale,
                        b.style.word_spacing * scale,
                        dx <= line_x.0 + 0.01,
                    )
                });
                if let Some(layers) = &b.style.text_shadows {
                    for shadow in layers.iter().rev() {
                        let c = shadow.color;
                        let tint = Color {
                            r: c.r,
                            g: c.g,
                            b: c.b,
                            a: scale_alpha(c.a, opacity),
                        };
                        let left = x + shadow.dx * scale;
                        let base = baseline + shadow.dy * scale;
                        let draw = |fb: &mut Framebuffer, x, y, color| {
                            draw_run_with_fill(
                                fb,
                                &font,
                                shortened.unwrap_or(s),
                                x,
                                y,
                                fs,
                                color,
                                font.synthetic_bold(),
                                b.style.italic,
                                b.style.letter_spacing * scale,
                                b.style.word_spacing * scale,
                                None,
                                None,
                                shadow.blur > 0.,
                                layout::GlyphRotation::None,
                            );
                        };
                        if shadow.blur > 0. {
                            paint_blurred_text(
                                fb,
                                (left, base),
                                (content.width * sx, fs),
                                shadow.blur * scale * 0.5,
                                tint,
                                draw,
                            );
                        } else {
                            draw(fb, left, base, tint);
                        }
                    }
                }
                let mut underline = b.style.underline.then(|| {
                    // A propagated decoration remains on the originating
                    // baseline when the current run is raised or lowered.
                    let line = b.style.underline_style;
                    let raise = if line.propagated {
                        match b.style.vertical_align {
                            style::VerticalAlign::Raise(value) => value * scale,
                            style::VerticalAlign::Super => fs * 0.3,
                            style::VerticalAlign::Sub => -fs * 0.3,
                            _ => 0.,
                        }
                    } else {
                        0.
                    };
                    Underline::new(line, baseline + raise, fs, scale)
                });
                // Shape in horizontal font coordinates. The rasterizer maps the resulting
                // coverage back into the physical strip, including glyph overhang.
                use layout::GlyphRotation as Rotation;
                // Express the mapped origin in the unrotated raster space.
                // The writing mode and the CSS transform both rotate the
                // glyph coverage, so compose them before sampling each pixel.
                let (tx, ty, turns) = if xf.a.abs() < 1e-5 && xf.d.abs() < 1e-5 && xf.b * xf.c < 0.
                {
                    if xf.b > 0. {
                        (dy, -dx, 1)
                    } else {
                        (-dy, dx, 3)
                    }
                } else if xf.b.abs() < 1e-5 && xf.c.abs() < 1e-5 && xf.a < 0. && xf.d < 0. {
                    (-dx, -dy, 2)
                } else {
                    (x, dy, 0)
                };
                let (pen, base, local) = match b.glyph_rotation {
                    Rotation::None => (tx, (ty + ascent).round(), 0),
                    // Snap the physical line edge before applying the font ascent,
                    // matching the pixel boundary used by vertical backgrounds.
                    Rotation::Clockwise => {
                        (ty, -(tx + content.width * sx).round() + ascent.round(), 1)
                    }
                    Rotation::HalfTurn => (
                        -tx - content.width * sx,
                        (-ty - content.height * sy + ascent).round(),
                        2,
                    ),
                    Rotation::Counterclockwise => {
                        (-ty - content.height * sy, (tx + ascent).round(), 3)
                    }
                };
                let rotation = [
                    Rotation::None,
                    Rotation::Clockwise,
                    Rotation::HalfTurn,
                    Rotation::Counterclockwise,
                ][(turns + local) % 4];
                let end_x = draw_run_with_fill(
                    fb,
                    &font,
                    shortened.unwrap_or(s),
                    pen,
                    base,
                    fs,
                    color,
                    font.synthetic_bold(),
                    b.style.italic,
                    b.style.letter_spacing * scale,
                    b.style.word_spacing * scale,
                    text_background,
                    underline.as_mut().filter(|_| b.style.skip_ink),
                    false,
                    rotation,
                );
                if let Some((_, owner)) = overflow {
                    let marker = owner.text_ellipsis.as_deref().unwrap_or_default();
                    let face = fonts
                        .pick(owner.font_family.as_deref(), owner.font_weight)
                        .with_kerning(owner.kerning);
                    // A text-overflow marker participates in ::first-line.
                    let (r, g, b) = vlink(
                        extras
                            .and_then(|e| e.overflow_marker_color)
                            .map_or(owner.color, |c| (c.r, c.g, c.b)),
                    );
                    draw_run_with_fill(
                        fb,
                        &face,
                        marker,
                        marker_x.unwrap_or(end_x),
                        base,
                        owner.font_size * scale,
                        Color {
                            r,
                            g,
                            b,
                            a: scale_alpha(owner.color_alpha, opacity),
                        },
                        face.synthetic_bold(),
                        owner.italic,
                        owner.letter_spacing * scale,
                        owner.word_spacing * scale,
                        None,
                        None,
                        false,
                        rotation,
                    );
                }
                let run_w = (end_x - pen).max(0.0);
                // A highlight pseudo (`::highlight(name)`/`::selection`) may carry its own underline.
                if run_w > 0.0 {
                    if let (true, Some((_, _, Some(uc)))) = (fully_selected, sel_style) {
                        let thickness = (fs / 14.0).clamp(1.0, 2.0).round().max(1.0) as i32;
                        fb.fill_rect(
                            Rect {
                                x: x.round() as i32,
                                y: (baseline + 1.0).round() as i32,
                                w: run_w.round() as i32,
                                h: thickness,
                            },
                            Color {
                                r: uc.0,
                                g: uc.1,
                                b: uc.2,
                                a: ta,
                            },
                        );
                    }
                }
                if run_w > 0.0 {
                    let thickness = (fs / 14.0).clamp(1.0, 2.0).round().max(1.0) as i32;
                    if let Some(line) = underline {
                        let color = b.style.underline_style.color.map_or(color, |c| Color {
                            r: c.r,
                            g: c.g,
                            b: c.b,
                            a: scale_alpha(c.a, opacity),
                        });
                        line.paint(
                            fb,
                            x - b.style.underline_leading * scale,
                            end_x.min(
                                ellipsis_end
                                    .filter(|(_, owner)| !owner.ellipsis_rtl)
                                    .map_or(f32::INFINITY, |(end, _)| end),
                            ),
                            color,
                        );
                    }
                    if b.style.line_through {
                        let my = (baseline - fs * 0.3).round() as i32;
                        fb.fill_rect(
                            Rect {
                                x: x.round() as i32,
                                y: my,
                                w: run_w.round() as i32,
                                h: thickness,
                            },
                            color,
                        );
                    }
                    if b.style.overline {
                        // A line above the text, near the top of the em box (~0.8em above baseline).
                        let oy = (baseline - fs * 0.8).round() as i32;
                        fb.fill_rect(
                            Rect {
                                x: x.round() as i32,
                                y: oy,
                                w: run_w.round() as i32,
                                h: thickness,
                            },
                            color,
                        );
                    }
                }
            }
        }

        // (c1b) Geometric bullets and textual list markers.
        if let layout::BoxContent::Marker(s) = &b.content {
            let (dx, dy) = xf.apply(content.x, content.y);
            if dy < clip_bottom && !s.is_empty() {
                let sx = (xf.a * xf.a + xf.b * xf.b).sqrt();
                let sy = (xf.c * xf.c + xf.d * xf.d).sqrt();
                let scale = ((sx + sy) * 0.5).max(0.01);
                let fs = b.style.font_size * scale;
                let ta = scale_alpha(255, opacity);
                let color = Color {
                    r: b.style.color.0,
                    g: b.style.color.1,
                    b: b.style.color.2,
                    a: ta,
                };
                match s.as_ref() {
                    "•" | "◦" => {
                        let radius = content.width * scale * 0.5;
                        let (cx, cy) = xf.apply(
                            content.x + content.width * 0.5,
                            content.y + content.height * 0.5,
                        );
                        if s.as_ref() == "•" {
                            fill_circle(fb, cx, cy, radius, color);
                        } else {
                            paint_circle(
                                fb,
                                cx,
                                cy,
                                radius + scale * 0.5,
                                (radius - scale * 0.5).max(0.),
                                color,
                            );
                        }
                    }
                    "▪" => fill_box(
                        fb,
                        xf,
                        content.x,
                        content.y,
                        content.width,
                        content.height,
                        0.,
                        color,
                        axis,
                    ),
                    _ => {
                        let font = fonts
                            .pick(b.style.font_family.as_deref(), b.style.font_weight)
                            .with_kerning(b.style.kerning);
                        let baseline =
                            dy + text_baseline(&font, fs, b.style.line_height.map(|v| v * scale));
                        draw_run(
                            fb,
                            &font,
                            s,
                            dx,
                            baseline,
                            fs,
                            color,
                            font.synthetic_bold(),
                            b.style.italic,
                            b.style.letter_spacing * scale,
                        );
                    }
                }
            }
        }

        // (c2) Caret: the focused-field text cursor. A solid thin bar filling the content rect in
        // the foreground color (mapped through the affine like any other box).
        if matches!(b.content, layout::BoxContent::Caret) {
            let ca = scale_alpha(255, opacity);
            let cc = Color {
                r: b.style.color.0,
                g: b.style.color.1,
                b: b.style.color.2,
                a: ca,
            };
            fill_box(
                fb,
                xf,
                content.x,
                content.y,
                content.width,
                content.height,
                0.0,
                cc,
                axis,
            );
        }

        // (c3) Form widget: a checkbox/radio, range slider, color swatch, or progress/meter bar,
        // drawn as primitive shapes (no glyphs) in the content rect.
        if let layout::BoxContent::Widget(kind) = &b.content {
            paint_widget(fb, xf, content, *kind, &b.style, opacity);
        }

        // (d) Replaced image content: blit the decoded pixels into the content rect, scaled.
        let image_node = match &b.content {
            layout::BoxContent::Image(id) => Some(*id),
            layout::BoxContent::Marker(_) => match b.origin() {
                Some(layout::BoxOrigin::Marker(id)) => Some(id),
                _ => None,
            },
            _ => None,
        };
        if let Some(ref node) = image_node {
            let dst = image_rect(xf, content.x, content.y, content.width, content.height);
            let transformed = !axis || xf.a < 0. || xf.d < 0.;
            if transformed || dst.y < clip_bottom as i32 {
                // A <canvas> resolves to its rasterized display-list bitmap, an inline <svg> to its
                // rasterized subtree bitmap, everything else to a decoded <img>. All composite
                // identically.
                let bitmap = match b.origin() {
                    Some(
                        origin @ (layout::BoxOrigin::BeforeImage(..)
                        | layout::BoxOrigin::AfterImage(..)
                        | layout::BoxOrigin::Marker(_)),
                    ) => generated_images
                        .get(&origin)
                        .map(|(_, image)| image.as_ref()),
                    _ => svg_bitmaps
                        .get(node)
                        .or_else(|| {
                            generated_images
                                .get(&layout::BoxOrigin::Element(*node))
                                .map(|(_, image)| image.as_ref())
                        })
                        .or_else(|| canvas_bitmaps.get(node))
                        .or_else(|| images.get(node).map(AsRef::as_ref)),
                };
                match bitmap {
                    Some(img) if transformed => paint_transformed_image(fb, xf, b, img, opacity),
                    Some(img) => {
                        let saved = fb.clip;
                        // The UA stylesheet clips replaced content by default.
                        // Explicit visible overflow exposes the full fitted object.
                        let clip_object = b.style.has_overflow_clip();
                        let corners = if clip_object && radius > 0. && axis {
                            let edge = b.dimensions.border;
                            let pad = b.dimensions.padding;
                            let inset = (edge.top + pad.top)
                                .max(edge.left + pad.left)
                                .max(edge.right + pad.right)
                                .max(edge.bottom + pad.bottom);
                            fb.push_corners(dst, (radius - inset) * xf.a.abs())
                        } else {
                            false
                        };
                        let mut target = dst;
                        if b.style.image_fit.is_some() && dst.w > 0 && dst.h > 0 {
                            let (x, y, w, h) = image_target(b, img, content.width, content.height);
                            target = image_rect(xf, content.x + x, content.y + y, w, h);
                            if clip_object {
                                fb.clip = Some(intersect_clip(saved, dst));
                            }
                        }
                        let plain = opacity >= 0.999 && b.style.image_filters.is_none();
                        let reserved = plain
                            && b.node.is_some()
                            && video.as_mut().is_some_and(|v| v.reserve(fb, *node, target));
                        if !reserved {
                            let raster = !b.style.is_svg
                                && !canvas_bitmaps.contains_key(node)
                                && img.svg_bytes.is_none()
                                && img.w > 0
                                && img.h > 0;
                            let scaled;
                            let (dst, pixels, w, h) = if raster
                                && (target.w != img.w as i32 || target.h != img.h as i32)
                            {
                                let viewport = Rect {
                                    x: 0,
                                    y: 0,
                                    w: fb.width as i32,
                                    h: fb.height as i32,
                                };
                                let visible =
                                    intersect_clip(Some(intersect_clip(fb.clip, viewport)), target);
                                scaled = scaled_pixels(img, target, dst, visible);
                                (visible, &scaled, visible.w as u32, visible.h as u32)
                            } else {
                                (target, &img.rgba, img.w, img.h)
                            };
                            if plain {
                                fb.blit_rgba(dst, pixels, w, h);
                            } else {
                                fb.blit_rgba_with(dst, pixels, w, h, |c| {
                                    image_sample(
                                        c,
                                        b.style.image_filters.as_deref().unwrap_or_default(),
                                        opacity,
                                    )
                                });
                            }
                        }
                        if corners {
                            fb.pop_corners();
                        }
                        fb.clip = saved;
                    }
                    // An untouched canvas has a transparent bitmap.
                    None if b.style.is_canvas => {}
                    None => {
                        let ph = Color {
                            r: 140,
                            g: 140,
                            b: 150,
                            a: scale_alpha(120, opacity),
                        };
                        if dst.w > 0 && dst.h > 0 {
                            fb.fill_rect(
                                Rect {
                                    x: dst.x,
                                    y: dst.y,
                                    w: dst.w,
                                    h: 1,
                                },
                                ph,
                            );
                            fb.fill_rect(
                                Rect {
                                    x: dst.x,
                                    y: dst.y + dst.h - 1,
                                    w: dst.w,
                                    h: 1,
                                },
                                ph,
                            );
                            fb.fill_rect(
                                Rect {
                                    x: dst.x,
                                    y: dst.y,
                                    w: 1,
                                    h: dst.h,
                                },
                                ph,
                            );
                            fb.fill_rect(
                                Rect {
                                    x: dst.x + dst.w - 1,
                                    y: dst.y,
                                    w: 1,
                                    h: dst.h,
                                },
                                ph,
                            );
                        }
                    }
                }
            }
        }
    }

    // Advance the text-run counter for every non-empty Text run, INDEPENDENT of offscreen culling /
    // opacity, so it stays in lockstep with `collect_text_runs`' DFS order (which the selection
    // ranges were built against).
    if let layout::BoxContent::Text(s) = &b.content {
        if !s.is_empty() {
            *run_idx += 1;
        }
    }

    // CSS `overflow` clipping: clip this box's descendants to its padding box (intersected with any
    // outer clip), then restore. A quarter turn swaps the axes but still leaves a rectangular clip. This is
    // what hides `overflow:hidden` content — including the `width:1px;overflow:hidden` "screen
    // reader only" idiom whose text would otherwise leak and disrupt layout.
    let saved_clip = fb.clip;
    let mut corners = false;
    let swaps_axes = xf.a.abs() < 1e-4 && xf.d.abs() < 1e-4;
    if b.style.has_overflow_clip() && (axis || swaps_axes) {
        let (mut pb, clip_insets) = b.overflow_clip_geometry();
        if let Some((top, bottom)) = extras.and_then(|e| e.table_captions) {
            pb.y += top;
            pb.height = (pb.height - top - bottom).max(0.);
        }
        let mut r = xf_rect(xf, pb.x, pb.y, pb.width, pb.height);
        let mut axes = b.style.overflow_clip_axes();
        if swaps_axes {
            axes.swap(0, 1);
        }
        if !axes[0] {
            r.x = 0;
            r.w = fb.width as i32;
        }
        if !axes[1] {
            r.y = 0;
            r.h = fb.height as i32;
        }
        fb.clip = Some(intersect_clip(saved_clip, r));
        let round_clip = axes == [true; 2] && !b.children.is_empty();
        if let Some(radii) = extras
            .and_then(|e| e.corner_radii)
            .filter(|_| axis && round_clip)
        {
            let e = clip_insets;
            let edges = [
                e.left.max(e.top),
                e.right.max(e.top),
                e.right.max(e.bottom),
                e.left.max(e.bottom),
            ];
            corners = fb.push_corner_radii(
                r,
                std::array::from_fn(|i| (radii[i] - edges[i]).max(0.) * xf.a.abs()),
            );
        } else if radius > 0. && round_clip {
            let edges = clip_insets;
            let inset = edges.top.max(edges.bottom).max(edges.left).max(edges.right);
            let scale = if axis { xf.a.abs() } else { xf.c.abs() };
            corners = fb.push_corners(r, (radius - inset) * scale);
        }
    }
    let track_clip = fb.clip;
    if axis && b.style.scroll_tracks != [0; 2] {
        // Hidden scrollbars still reduce the visible area of descendants
        // that explicitly override inherited visibility.
        let mut port = b.dimensions.padding_box();
        let [x, y] = b.style.scroll_tracks.map(f32::from);
        port.x += (-y).max(0.);
        port.y += (-x).max(0.);
        port.width = (port.width - y.abs()).max(0.);
        port.height = (port.height - x.abs()).max(0.);
        fb.clip = Some(intersect_clip(
            track_clip,
            xf_rect(xf, port.x, port.y, port.width, port.height),
        ));
    }
    let grid_clip = fb.clip;
    for child in &b.children {
        // Caption boxes are siblings of the grid inside the wrapper.
        if child.style.extras.as_ref().is_some_and(|e| e.is_caption) {
            fb.clip = saved_clip;
        }
        paint_box_opacity(
            fb,
            fonts,
            child,
            xf,
            clip_top,
            clip_bottom,
            images,
            generated_images,
            video,
            canvas_bitmaps,
            svg_bitmaps,
            mask_bitmaps,
            bg_bitmaps,
            canvas_bg_node,
            remaining_budget,
            opacity,
            sel_ranges,
            run_idx,
            line_x,
            if b.style.overflow_clip_axes()[0]
                && b.style.text_ellipsis.is_some()
                && xf.is_axis_aligned()
            {
                let end = if b.style.ellipsis_rtl {
                    content.x
                } else {
                    content.x + content.width
                };
                Some((xf.apply(end, content.y).0, &b.style))
            } else if matches!(
                b.content,
                layout::BoxContent::Anonymous | layout::BoxContent::Inline
            ) {
                ellipsis_end
            } else {
                None
            },
            text_background,
            sel_styles,
            // A backdrop saved by an ancestor must be restored into the same buffer.
            if !corners
                && layer.is_none()
                && mask.is_none()
                && text_background.is_none()
                && ellipsis_end.is_none()
            {
                collector.as_deref_mut()
            } else {
                None
            },
            false,
        );
        fb.clip = grid_clip;
    }
    fb.clip = track_clip;
    let scrollbar_colors = extras.and_then(|e| e.scrollbar_colors);
    let scrollbar_color = |index: usize, fallback: Color| {
        scrollbar_colors.map_or(fallback, |pair| {
            let c = pair[index];
            Color {
                r: c.r,
                g: c.g,
                b: c.b,
                a: scale_alpha(c.a, opacity),
            }
        })
    };
    // The opaque classic tracks cover the scrolling contents and background.
    if axis && b.style.visible && !offscreen && opacity > 0. && b.style.scroll_tracks != [0; 2] {
        let p = b.dimensions.padding_box();
        let [x, y] = b.style.scroll_tracks.map(f32::from);
        let color = scrollbar_color(
            1,
            Color {
                r: 240,
                g: 240,
                b: 240,
                a: scale_alpha(255, opacity),
            },
        );
        if x != 0. {
            fb.fill_rect(
                xf_rect(
                    xf,
                    p.x,
                    if x < 0. { p.y } else { p.y + p.height - x },
                    p.width,
                    x.abs(),
                ),
                color,
            );
        }
        if y != 0. {
            fb.fill_rect(
                xf_rect(
                    xf,
                    if y < 0. { p.x } else { p.x + p.width - y },
                    p.y,
                    y.abs(),
                    p.height,
                ),
                color,
            );
        }
    }
    // Keep the thumb stationary relative to the scrollport, inside its
    // ancestor clips and rounded corners. Use a thin overlay at the lower
    // edge so showing it never changes the layout or scroll extent.
    if axis && b.style.visible && !offscreen && opacity > 0. {
        if let Some((range, offset)) = b.style.extras.as_deref().and_then(|e| e.horizontal_scroll) {
            let port = b.dimensions.padding_box();
            let track = xf_rect(xf, port.x, port.y, port.width, port.height);
            if track.w > 2 && track.h >= 8 {
                let fraction = (offset / range).clamp(0., 1.);
                let length = ((track.w as f32 * port.width / (port.width + range)).round() as i32)
                    .clamp(16.min(track.w / 2), track.w - 1);
                let travel = ((track.w - length) as f32 * fraction).round() as i32;
                let x = if xf.a < 0. {
                    track.w - length - travel
                } else {
                    travel
                };
                let y = if xf.d < 0. { 0 } else { track.h - 4 };
                fb.fill_round_rect(
                    Rect {
                        x: track.x + x,
                        y: track.y + y,
                        w: length,
                        h: 4,
                    },
                    2.,
                    scrollbar_color(
                        0,
                        Color {
                            r: 128,
                            g: 128,
                            b: 128,
                            a: scale_alpha(200, opacity),
                        },
                    ),
                );
            }
        }
    }
    if corners {
        fb.pop_corners();
    }
    fb.clip = outer_clip;
    // Collapsed grid lines are a shared table layer. Paint after the
    // cell contents, outside the cell's own overflow clip.
    if let Some(colors) = grid_colors {
        let e = b.dimensions.border;
        let x = border.x - e.left;
        let y = border.y - e.top;
        let w = border.width + e.left + e.right;
        let h = border.height + e.top + e.bottom;
        for ((x, y, w, h), color) in [
            (x, y, w, 2. * e.top),
            (x + w - 2. * e.right, y, 2. * e.right, h),
            (x, y + h - 2. * e.bottom, w, 2. * e.bottom),
            (x, y, 2. * e.left, h),
        ]
        .into_iter()
        .zip(colors)
        {
            if w > 0. && h > 0. && color.a != 0 {
                fill_box(fb, xf, x, y, w, h, 0., color, axis);
            }
        }
        if let Some(corners) = extras.and_then(|e| e.collapsed_corners) {
            let right = x + w - 2. * e.right;
            let bottom = y + h - 2. * e.bottom;
            for ((x, y, half_w, half_h), color) in [
                (x, y, e.left, e.top),
                (right, y, e.right, e.top),
                (right, bottom, e.right, e.bottom),
                (x, bottom, e.left, e.bottom),
            ]
            .into_iter()
            .zip(corners)
            {
                if half_w > 0. && half_h > 0. && color.a != 0 {
                    let color = Color {
                        r: color.r,
                        g: color.g,
                        b: color.b,
                        a: scale_alpha(color.a, opacity),
                    };
                    fill_box(fb, xf, x, y, 2. * half_w, 2. * half_h, 0., color, axis);
                }
            }
        }
    }
    // Interpolate with the backdrop once, after all children have painted.
    if let Some(layer) = layer {
        layer.composite_filtered(fb, filters);
    }
    if let Some((mask, gradient, dst)) = mask {
        mask.composite_mask(fb, gradient, dst);
    }
}

// Blur glyph coverage before tinting. Include a halo outside the clip
// so a clipped glyph can still cast a shadow into the visible region.
fn paint_blurred_text(
    fb: &mut Framebuffer,
    (left, baseline): (f32, f32),
    (advance, em): (f32, f32),
    sigma: f32,
    color: Color,
    draw: impl FnOnce(&mut Framebuffer, f32, f32, Color),
) {
    if color.a == 0 || sigma <= 0. {
        return;
    }
    let sigma = sigma.min(128.);
    let halo = (3. * sigma).ceil();
    let x = (left - em - halo).floor().max(-halo);
    let y = (baseline - 1.5 * em - halo).floor().max(-halo);
    let right = (left + advance + em + halo)
        .ceil()
        .min(fb.width as f32 + halo);
    let bottom = (baseline + em + halo).ceil().min(fb.height as f32 + halo);
    let (w, h) = ((right - x) as u32, (bottom - y) as u32);
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 16 * 1024 * 1024 {
        return;
    }
    let mut mask = Framebuffer::new(w, h);
    draw(&mut mask, left - x, baseline - y, Color::WHITE);
    let coverage = image::GrayImage::from_fn(w, h, |i, j| {
        image::Luma([mask.pixels[((j * w + i) * 4) as usize]])
    });
    let blurred = if sigma <= 3. {
        image::imageops::blur(&coverage, sigma)
    } else {
        image::imageops::fast_blur(&coverage, sigma)
    };
    fb.finish_paint();
    for (i, j, pixel) in blurred.enumerate_pixels() {
        if pixel[0] != 0 {
            fb.blend_coverage(x as i32 + i as i32, y as i32 + j as i32, pixel[0], color);
        }
    }
}

/// Blur only the visible portion of the border box. Sampling from the
/// existing framebuffer before painting the panel keeps its children sharp.
fn blur_backdrop(
    fb: &mut Framebuffer,
    dst: Rect,
    radius: f32,
    sigma: f32,
    filters: &[style::ColorMatrix],
    opacity: f32,
) {
    let area = intersect_clip(
        Some(intersect_clip(fb.clip, dst)),
        Rect {
            x: 0,
            y: 0,
            w: fb.width as i32,
            h: fb.height as i32,
        },
    );
    if area.w == 0 || area.h == 0 || sigma <= 0. {
        return;
    }
    fb.finish_paint();
    let corners = fb.push_corners(dst, radius);
    let stride = fb.stride as usize;
    let start = area.y as usize * stride + area.x as usize * 4;
    let row_bytes = area.w as usize * 4;
    let mut source = Vec::with_capacity(row_bytes * area.h as usize);
    for row in fb.pixels[start..].chunks(stride).take(area.h as usize) {
        source.extend_from_slice(&row[..row_bytes]);
    }
    let input = image::RgbaImage::from_raw(area.w as u32, area.h as u32, source).unwrap();
    let mut blurred = image::imageops::fast_blur(&input, sigma.min(area.w.max(area.h) as f32));
    if !filters.is_empty() {
        for pixel in blurred.pixels_mut() {
            let [r, g, b, a] = pixel.0;
            if a != 0 {
                let alpha = f32::from(a);
                let rgb = [r, g, b].map(|v| f32::from(v) / alpha);
                let filtered = filter_rgb(rgb, filters).map(|v| (v * alpha).round() as u8);
                pixel.0[..3].copy_from_slice(&filtered);
            }
        }
    }
    for (row, samples) in fb.pixels[start..]
        .chunks_mut(stride)
        .zip(blurred.as_raw().chunks_exact(row_bytes))
    {
        if opacity >= 1. {
            row[..row_bytes].copy_from_slice(samples);
        } else {
            for (old, &new) in row.iter_mut().zip(samples) {
                *old = (*old as f32 + (new as f32 - *old as f32) * opacity).round() as u8;
            }
        }
    }
    if corners {
        fb.pop_corners();
    }
}

struct Backdrop {
    area: Rect,
    pixels: Vec<u8>,
}

impl Backdrop {
    fn capture(fb: &mut Framebuffer, dst: Rect, budget: usize) -> Option<Self> {
        let clip = intersect_clip(fb.clip, dst);
        let area = intersect_clip(
            Some(clip),
            Rect {
                x: 0,
                y: 0,
                w: fb.width as i32,
                h: fb.height as i32,
            },
        );
        let row_bytes = (area.w as usize).checked_mul(4)?;
        let length = row_bytes.checked_mul(area.h as usize)?;
        if length > budget {
            return None;
        }
        fb.clip = Some(area);
        if length == 0 {
            return None;
        }
        fb.finish_paint();
        let mut pixels = Vec::with_capacity(length);
        for y in area.y..area.y + area.h {
            let start = y as usize * fb.stride as usize + area.x as usize * 4;
            pixels.extend_from_slice(&fb.pixels[start..start + row_bytes]);
        }
        Some(Self { area, pixels })
    }

    fn for_each_row(&self, fb: &mut Framebuffer, mut visit: impl FnMut(i32, &mut [u8], &[u8])) {
        let area = self.area;
        let row_bytes = area.w as usize * 4;
        for (y, saved) in (area.y..area.y + area.h).zip(self.pixels.chunks_exact(row_bytes)) {
            let start = y as usize * fb.stride as usize + area.x as usize * 4;
            let row = &mut fb.pixels[start..start + row_bytes];
            visit(y, row, saved);
        }
    }

    fn composite_filtered(&self, fb: &mut Framebuffer, filters: &[style::ColorMatrix]) {
        self.for_each_row(fb, |_, row, saved| {
            for (pixel, old) in row
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(saved.as_chunks::<4>().0)
            {
                let alpha = pixel[3];
                if alpha == 0 {
                    pixel.copy_from_slice(old);
                    continue;
                }
                if filters.is_empty() {
                    if alpha != 255 {
                        // Match the 8-bit source-over scale used for solid fills.
                        let scale = 256 - u16::from(alpha);
                        for i in 0..4 {
                            pixel[i] =
                                pixel[i].saturating_add(((u16::from(old[i]) * scale) >> 8) as u8);
                        }
                    }
                    continue;
                }
                // Unpremultiply before applying offsets and clamping each
                // operation, then composite the filtered group exactly once.
                let a = f32::from(alpha);
                let rgb = [pixel[0], pixel[1], pixel[2]].map(|c| f32::from(c) / a);
                let filtered = filter_rgb(rgb, filters);
                for i in 0..3 {
                    pixel[i] = (filtered[i] * a + f32::from(old[i]) * f32::from(255 - alpha) / 255.)
                        .round() as u8;
                }
                pixel[3] = alpha + (u16::from(old[3]) * u16::from(255 - alpha) / 255) as u8;
            }
        });
    }

    fn composite_mask(&self, fb: &mut Framebuffer, gradient: &style::Gradient, dst: Rect) {
        let sample = gradient_sampler(gradient, dst);
        let area = self.area;
        self.for_each_row(fb, |y, row, saved| {
            for (x, (pixel, old)) in row.chunks_mut(4).zip(saved.chunks(4)).enumerate() {
                let alpha = sample(area.x as f32 + x as f32 + 0.5, y as f32 + 0.5).a as u32;
                for (channel, backdrop) in pixel.iter_mut().zip(old) {
                    *channel = ((*channel as u32 * alpha + *backdrop as u32 * (255 - alpha) + 127)
                        / 255) as u8;
                }
            }
        });
    }
}

/// Intersect an optional existing clip rect with `r` (both device px) for nested overflow clipping.
pub(crate) fn intersect_clip(prev: Option<Rect>, r: Rect) -> Rect {
    match prev {
        None => r,
        Some(p) => {
            let x0 = p.x.max(r.x);
            let y0 = p.y.max(r.y);
            let x1 = (p.x + p.w).min(r.x + r.w);
            let y1 = (p.y + p.h).min(r.y + r.h);
            Rect {
                x: x0,
                y: y0,
                w: (x1 - x0).max(0),
                h: (y1 - y0).max(0),
            }
        }
    }
}

/// Fill a CSS-space rect through an affine: axis-aligned → a (rounded) device rect; otherwise a
/// transformed quad (rounding ignored). `radius` only applies in the axis-aligned case.
pub(crate) fn fill_box(
    fb: &mut Framebuffer,
    xf: &Affine,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    c: Color,
    axis: bool,
) {
    if axis {
        fb.fill_round_rect(xf_rect(xf, x, y, w, h), radius, c);
    } else {
        let p0 = xf.apply(x, y);
        let p1 = xf.apply(x + w, y);
        let p2 = xf.apply(x + w, y + h);
        let p3 = xf.apply(x, y + h);
        fill_quad(fb, [p0, p1, p2, p3], c);
    }
}

/// Stroke a rectangle outline `t` device-px thick (inside the rect's edges), source-over at `c`.
/// Used for widget borders (checkbox/swatch/bar tracks). Coordinates are device px.
pub(crate) fn stroke_rect(fb: &mut Framebuffer, r: Rect, t: i32, c: Color) {
    if r.w <= 0 || r.h <= 0 || t <= 0 {
        return;
    }
    let t = t.min(r.w).min(r.h);
    fb.fill_rect(
        Rect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: t,
        },
        c,
    ); // top
    fb.fill_rect(
        Rect {
            x: r.x,
            y: r.y + r.h - t,
            w: r.w,
            h: t,
        },
        c,
    ); // bottom
    fb.fill_rect(
        Rect {
            x: r.x,
            y: r.y,
            w: t,
            h: r.h,
        },
        c,
    ); // left
    fb.fill_rect(
        Rect {
            x: r.x + r.w - t,
            y: r.y,
            w: t,
            h: r.h,
        },
        c,
    ); // right
}

/// Fill a circle (device-space center `cx,cy`, radius `rad`) source-over at `c`, with 1px AA at the
/// rim. Used for radio dials and range thumbs.
pub(crate) fn fill_circle(fb: &mut Framebuffer, cx: f32, cy: f32, rad: f32, c: Color) {
    paint_circle(fb, cx, cy, rad, 0., c);
}

fn paint_circle(fb: &mut Framebuffer, cx: f32, cy: f32, rad: f32, inner: f32, c: Color) {
    if rad <= 0.0 {
        return;
    }
    let x0 = (cx - rad).floor() as i32;
    let x1 = (cx + rad).ceil() as i32;
    let y0 = (cy - rad).floor() as i32;
    let y1 = (cy + rad).ceil() as i32;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let d = (dx * dx + dy * dy).sqrt();
            // Full coverage inside (rad-1), linear AA over the outer 1px band.
            let hole = if inner > 0. {
                (inner - d + 0.5).clamp(0., 1.)
            } else {
                0.
            };
            let cov = (rad - d + 0.5).clamp(0.0, 1.0) - hole;
            if cov > 0.0 {
                // blend_coverage folds c.a in itself; pass coverage as 0..=255.
                fb.blend_coverage(x, y, (cov * 255.0).round() as u8, c);
            }
        }
    }
}

/// Draw a 1px-ish line between two device-space points (Bresenham, `t`-px square brush) at `c`.
/// Used for the checkbox check mark's two strokes.
pub(crate) fn draw_line(
    fb: &mut Framebuffer,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    t: i32,
    c: Color,
) {
    let t = t.max(1);
    let (mut x0, mut y0) = (x0.round() as i32, y0.round() as i32);
    let (x1, y1) = (x1.round() as i32, y1.round() as i32);
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        fb.fill_rect(
            Rect {
                x: x0 - t / 2,
                y: y0 - t / 2,
                w: t,
                h: t,
            },
            c,
        );
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
}

/// Paint a drawn form widget into its (CSS-space) content rect, mapped through the affine. Widgets
/// are primitive shapes only (no glyphs): a checkbox/radio, a range slider, a color swatch, or a
/// progress/meter bar. Sized at layout-build time; here we just rasterize.
pub(crate) fn paint_widget(
    fb: &mut Framebuffer,
    xf: &Affine,
    content: layout::Rect,
    kind: layout::WidgetKind,
    style: &layout::PaintStyle,
    opacity: f32,
) {
    let a = scale_alpha(255, opacity);
    // Device-space content rect.
    let r = xf_rect(xf, content.x, content.y, content.width, content.height);
    if r.w <= 0 || r.h <= 0 {
        return;
    }
    let border = Color {
        r: 118,
        g: 118,
        b: 118,
        a,
    }; // #767676, the UA control border
    let (inline, block) = if style.vertical_flow {
        (r.h, r.w)
    } else {
        (r.w, r.h)
    };
    let logical_rect = |i: i32, b: i32, length: i32, thickness: i32| {
        let i = if style.inline_reversed {
            inline - i - length
        } else {
            i
        };
        if style.vertical_flow {
            Rect {
                x: r.x + b,
                y: r.y + i,
                w: thickness,
                h: length,
            }
        } else {
            Rect {
                x: r.x + i,
                y: r.y + b,
                w: length,
                h: thickness,
            }
        }
    };
    match kind {
        layout::WidgetKind::Switch { checked } => {
            let diameter = block.min(inline);
            let track = if checked {
                Color {
                    r: 36,
                    g: 110,
                    b: 230,
                    a,
                }
            } else {
                border
            };
            fb.fill_round_rect(r, diameter as f32 / 2., track);
            let knob = logical_rect(
                if checked { inline - diameter } else { 0 },
                (block - diameter) / 2,
                diameter,
                diameter,
            );
            let radius = diameter as f32 / 2.;
            fill_circle(
                fb,
                knob.x as f32 + radius,
                knob.y as f32 + radius,
                (radius - 1.).max(0.),
                Color {
                    r: 255,
                    g: 255,
                    b: 255,
                    a,
                },
            );
        }
        layout::WidgetKind::Checkbox { checked } => {
            // A square box (centered in the content rect), white fill, gray border; a check mark
            // (two strokes) when checked. The font lacks ☑/☐ so we draw it.
            let s = r.w.min(r.h);
            let bx = r.x + (r.w - s) / 2;
            let by = r.y + (r.h - s) / 2;
            let sq = Rect {
                x: bx,
                y: by,
                w: s,
                h: s,
            };
            fb.fill_round_rect(
                sq,
                2.0,
                Color {
                    r: 255,
                    g: 255,
                    b: 255,
                    a,
                },
            );
            stroke_rect(fb, sq, 1, border);
            if checked {
                // A blue-ish fill behind a white check, or just a dark check on white. We draw a
                // filled accent box + white check for a clear "on" state.
                let inset = (s as f32 * 0.0).max(0.0) as i32;
                let acc = Rect {
                    x: bx + inset,
                    y: by + inset,
                    w: s - 2 * inset,
                    h: s - 2 * inset,
                };
                fb.fill_round_rect(
                    acc,
                    2.0,
                    Color {
                        r: 36,
                        g: 110,
                        b: 230,
                        a,
                    },
                ); // accent blue
                let fx = bx as f32;
                let fy = by as f32;
                let fs = s as f32;
                let check = Color {
                    r: 255,
                    g: 255,
                    b: 255,
                    a,
                };
                let t = (fs / 7.0).round().clamp(1.0, 3.0) as i32;
                // ✓ : down-stroke from (0.22,0.52) to (0.42,0.74), up-stroke to (0.78,0.28).
                draw_line(
                    fb,
                    fx + fs * 0.24,
                    fy + fs * 0.52,
                    fx + fs * 0.43,
                    fy + fs * 0.72,
                    t,
                    check,
                );
                draw_line(
                    fb,
                    fx + fs * 0.43,
                    fy + fs * 0.72,
                    fx + fs * 0.76,
                    fy + fs * 0.30,
                    t,
                    check,
                );
            }
        }
        layout::WidgetKind::Radio { checked } => {
            // A circle outline; a filled inner dot when checked.
            let s = r.w.min(r.h);
            let cx = r.x as f32 + r.w as f32 / 2.0;
            let cy = r.y as f32 + r.h as f32 / 2.0;
            let rad = s as f32 / 2.0;
            fill_circle(
                fb,
                cx,
                cy,
                rad,
                Color {
                    r: 255,
                    g: 255,
                    b: 255,
                    a,
                },
            );
            // Border ring: a slightly larger circle in border color, then the white re-fill.
            fill_circle(fb, cx, cy, rad, border);
            fill_circle(
                fb,
                cx,
                cy,
                (rad - 1.0).max(0.5),
                Color {
                    r: 255,
                    g: 255,
                    b: 255,
                    a,
                },
            );
            if checked {
                fill_circle(
                    fb,
                    cx,
                    cy,
                    (rad * 0.5).max(1.0),
                    Color {
                        r: 36,
                        g: 110,
                        b: 230,
                        a,
                    },
                );
            }
        }
        layout::WidgetKind::Range { fraction } => {
            let track_h = (block / 4).max(3);
            let ty = (block - track_h) / 2;
            let pad = block / 2;
            let length = (inline - 2 * pad).max(1);
            let track = logical_rect(pad, ty, length, track_h);
            fb.fill_round_rect(
                track,
                track_h as f32 / 2.,
                Color {
                    r: 180,
                    g: 180,
                    b: 180,
                    a,
                },
            );
            let offset = length as f32 * fraction.clamp(0., 1.);
            if offset.round() > 0. {
                fb.fill_round_rect(
                    logical_rect(pad, ty, offset.round() as i32, track_h),
                    track_h as f32 / 2.,
                    Color {
                        r: 36,
                        g: 110,
                        b: 230,
                        a,
                    },
                );
            }
            let along = if style.inline_reversed {
                inline as f32 - pad as f32 - offset
            } else {
                pad as f32 + offset
            };
            let cross = block as f32 / 2.;
            let (dx, dy) = if style.vertical_flow {
                (cross, along)
            } else {
                (along, cross)
            };
            let thumb_cx = r.x as f32 + dx;
            let thumb_cy = r.y as f32 + dy;
            let thumb_r = (cross - 1.).max(3.);
            fill_circle(
                fb,
                thumb_cx,
                thumb_cy,
                thumb_r,
                Color {
                    r: 240,
                    g: 240,
                    b: 240,
                    a,
                },
            );
            fill_circle(fb, thumb_cx, thumb_cy, thumb_r, border);
            fill_circle(
                fb,
                thumb_cx,
                thumb_cy,
                (thumb_r - 1.0).max(1.0),
                Color {
                    r: 245,
                    g: 245,
                    b: 245,
                    a,
                },
            );
        }
        layout::WidgetKind::Color { rgb } => {
            // A swatch filled with the chosen color, thin gray border (with a small inner inset so
            // the color reads clearly).
            stroke_rect(fb, r, 1, border);
            let inner = Rect {
                x: r.x + 2,
                y: r.y + 2,
                w: (r.w - 4).max(1),
                h: (r.h - 4).max(1),
            };
            fb.fill_rect(
                inner,
                Color {
                    r: rgb.0,
                    g: rgb.1,
                    b: rgb.2,
                    a,
                },
            );
        }
        layout::WidgetKind::Progress { .. } | layout::WidgetKind::Meter { .. } => {
            let (frac, color) = match kind {
                layout::WidgetKind::Progress {
                    fraction,
                    native: false,
                } => (
                    fraction.unwrap_or(1.),
                    Color {
                        r: 0,
                        g: 128,
                        b: 0,
                        a,
                    },
                ),
                layout::WidgetKind::Progress {
                    fraction,
                    native: true,
                } => (
                    fraction.unwrap_or(1.),
                    Color {
                        r: 36,
                        g: 110,
                        b: 230,
                        a,
                    },
                ),
                layout::WidgetKind::Meter { fraction } => (
                    fraction,
                    Color {
                        r: 76,
                        g: 174,
                        b: 80,
                        a,
                    },
                ),
                _ => unreachable!(),
            };
            let radius = if matches!(kind, layout::WidgetKind::Progress { native: false, .. }) {
                0.
            } else {
                (block as f32 / 2.).min(6.)
            };
            fb.fill_round_rect(
                r,
                radius,
                Color {
                    r: 225,
                    g: 225,
                    b: 225,
                    a,
                },
            );
            stroke_rect(
                fb,
                r,
                1,
                Color {
                    r: 190,
                    g: 190,
                    b: 190,
                    a,
                },
            );
            let length = (inline as f32 * frac.clamp(0., 1.)).round() as i32;
            if length > 0 {
                fb.fill_round_rect(logical_rect(0, 0, length, block), radius, color);
            }
        }
    }
}

/// Rasterize a (convex) quadrilateral given its 4 device-space corners (in order), source-over at
/// `c`. Used to paint rotated/skewed backgrounds and borders. Scanline fill over the bounding box,
/// testing each pixel center for inclusion (consistent winding). Also handles diagonal
/// joins between differently colored border sides.
pub(crate) fn fill_quad(fb: &mut Framebuffer, pts: [(f32, f32); 4], c: Color) {
    fb.finish_paint();
    let xs = [pts[0].0, pts[1].0, pts[2].0, pts[3].0];
    let ys = [pts[0].1, pts[1].1, pts[2].1, pts[3].1];
    let minx = xs.iter().cloned().fold(f32::MAX, f32::min).floor().max(0.0) as i32;
    let maxx = xs
        .iter()
        .cloned()
        .fold(f32::MIN, f32::max)
        .ceil()
        .min(fb.width as f32) as i32;
    let miny = ys.iter().cloned().fold(f32::MAX, f32::min).floor().max(0.0) as i32;
    let maxy = ys
        .iter()
        .cloned()
        .fold(f32::MIN, f32::max)
        .ceil()
        .min(fb.height as f32) as i32;
    if maxx <= minx || maxy <= miny {
        return;
    }
    // Transformed fills write pixels directly, so apply the ancestor clip here.
    let bounds = intersect_clip(
        fb.clip,
        Rect {
            x: minx,
            y: miny,
            w: maxx - minx,
            h: maxy - miny,
        },
    );
    // Sign of the cross product of each edge with the point; convex quad → all same sign inside.
    let inside = |px: f32, py: f32| -> bool {
        let mut sign = 0.0_f32;
        for i in 0..4 {
            let (ax, ay) = pts[i];
            let (bx, by) = pts[(i + 1) % 4];
            let cross = (bx - ax) * (py - ay) - (by - ay) * (px - ax);
            if cross.abs() > 1e-6 {
                if sign == 0.0 {
                    sign = cross.signum();
                } else if cross.signum() != sign {
                    return false;
                }
            }
        }
        true
    };
    for y in bounds.y..bounds.y + bounds.h {
        let py = y as f32 + 0.5;
        for x in bounds.x..bounds.x + bounds.w {
            let px = x as f32 + 0.5;
            if inside(px, py) {
                let i = (y as u32 * fb.stride) as usize + (x as usize) * 4;
                blend_pixel(&mut fb.pixels[i..i + 4], c);
            }
        }
    }
}

/// Source-over one color onto a device pixel (mirrors paint's internal blend, exposed for the
/// engine's quad/gradient/shadow rasterizers).
pub(crate) fn blend_pixel(dst: &mut [u8], src: Color) {
    if src.a == 0 {
        return;
    }
    if src.a == 255 {
        dst[0] = src.r;
        dst[1] = src.g;
        dst[2] = src.b;
        dst[3] = 255;
        return;
    }
    let sa = src.a as u32;
    let ia = 255 - sa;
    dst[0] = ((src.r as u32 * sa + dst[0] as u32 * ia) / 255) as u8;
    dst[1] = ((src.g as u32 * sa + dst[1] as u32 * ia) / 255) as u8;
    dst[2] = ((src.b as u32 * sa + dst[2] as u32 * ia) / 255) as u8;
    dst[3] = (sa + dst[3] as u32 * ia / 255).min(255) as u8;
}

// Layers may use different positioning and painting areas. Composite
// them before applying the element opacity, including at rounded edges.
fn paint_box_gradients(
    fb: &mut Framebuffer,
    xf: &Affine,
    dimensions: &layout::Dimensions,
    radius: f32,
    grad: &style::Gradient,
    boxes: &[(layout::BackgroundBox, layout::BackgroundBox)],
    opacity: f32,
) {
    let rect = |area| {
        let b = match area {
            layout::BackgroundBox::Border => dimensions.border_box(),
            layout::BackgroundBox::Padding => dimensions.padding_box(),
            layout::BackgroundBox::Content => dimensions.content,
        };
        xf_rect(xf, b.x, b.y, b.width, b.height)
    };
    let dst = rect(layout::BackgroundBox::Border);
    let visible = intersect_clip(fb.clip, dst);
    let layers = match grad {
        style::Gradient::Layers(layers) => layers.as_slice(),
        _ => std::slice::from_ref(grad),
    };
    let samples: Vec<_> = layers
        .iter()
        .zip(boxes)
        .rev()
        .map(|(layer, &(origin, clip))| {
            let area = rect(clip);
            let inset = (area.y - dst.y) as f32;
            let r = (radius - inset)
                .min(area.w.min(area.h) as f32 * 0.5)
                .max(0.);
            (single_gradient(layer, rect(origin)), area, r)
        })
        .collect();
    fb.finish_paint();
    for y in visible.y.max(0)..(visible.y + visible.h).min(fb.height as i32) {
        for x in visible.x.max(0)..(visible.x + visible.w).min(fb.width as i32) {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let mut color = style::Rgba {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            };
            for (sample, area, r) in &samples {
                if x < area.x || x >= area.x + area.w || y < area.y || y >= area.y + area.h {
                    continue;
                }
                let mut layer = sample(px, py);
                if *r > 0. {
                    let dx = (px - area.x as f32).min((area.x + area.w) as f32 - px);
                    let dy = (py - area.y as f32).min((area.y + area.h) as f32 - py);
                    if dx < *r && dy < *r {
                        let coverage = (r + 0.5 - (r - dx).hypot(r - dy)).clamp(0., 1.);
                        layer.a = scale_alpha(layer.a, coverage);
                    }
                }
                color = gradient_over(layer, color);
            }
            if color.a != 0 {
                let offset = y as usize * fb.stride as usize + x as usize * 4;
                blend_pixel(
                    &mut fb.pixels[offset..offset + 4],
                    Color {
                        r: color.r,
                        g: color.g,
                        b: color.b,
                        a: scale_alpha(color.a, opacity),
                    },
                );
            }
        }
    }
}

/// Sample in the full border box, even when only a clipped part is visible.
fn gradient_sampler(grad: &style::Gradient, dst: Rect) -> impl Fn(f32, f32) -> style::Rgba + '_ {
    let layers = match grad {
        style::Gradient::Layers(layers) => layers.as_slice(),
        _ => std::slice::from_ref(grad),
    };
    // Keep the single-gradient path allocation free.
    let (back, front) = layers.split_last().expect("nonempty gradient list");
    let base = single_gradient(back, dst);
    let overlays: Vec<_> = front
        .iter()
        .rev()
        .map(|g| single_gradient(g, dst))
        .collect();
    move |x, y| {
        overlays.iter().fold(base(x, y), |color, sample| {
            gradient_over(sample(x, y), color)
        })
    }
}

// Compose in premultiplied space before applying the element opacity.
fn gradient_over(front: style::Rgba, back: style::Rgba) -> style::Rgba {
    if front.a == 0 {
        return back;
    }
    if front.a == 255 || back.a == 0 {
        return front;
    }
    let fg = u32::from(front.a) * 255;
    let bg = u32::from(back.a) * (255 - u32::from(front.a));
    let alpha = fg + bg;
    let channel =
        |f: u8, b: u8| ((u32::from(f) * fg + u32::from(b) * bg + alpha / 2) / alpha) as u8;
    style::Rgba {
        r: channel(front.r, back.r),
        g: channel(front.g, back.g),
        b: channel(front.b, back.b),
        a: ((alpha + 127) / 255) as u8,
    }
}

fn gradient_axis(
    grad: &style::Gradient,
    dst: Rect,
) -> (&[style::GradientStop], f32, impl Fn(f32, f32) -> f32) {
    let dw = (dst.w.max(1)) as f32;
    let dh = (dst.h.max(1)) as f32;
    // Linear gradient axis direction in normalized box space (CSS angle: 0=up, 90=right).
    let (dirx, diry, half_len);
    let mut center = [0.5, 0.5];
    let mut y_scale = 1.;
    let mut conic = None;
    let (stops, radial) = match grad {
        style::Gradient::Conic { from, stops } => {
            conic = Some(*from);
            dirx = 0.;
            diry = 0.;
            half_len = 1.;
            (stops, false)
        }
        style::Gradient::LinearCorner {
            right,
            bottom,
            stops,
        } => {
            // The line between the other two corners is perpendicular to the
            // gradient axis. Both of those corners therefore sample 50%.
            let diagonal = dw.hypot(dh);
            dirx = if *right { dh } else { -dh } / diagonal;
            diry = if *bottom { dw } else { -dw } / diagonal;
            half_len = dw * dh / diagonal;
            (stops, false)
        }
        style::Gradient::Linear { angle_deg, stops } => {
            let a = angle_deg.to_radians();
            // Direction the gradient progresses (toward 100%).
            // sin(π) in f32 leaves a small horizontal drift at hard stops.
            dirx = if angle_deg % 180.0 == 0.0 {
                0.0
            } else {
                a.sin()
            };
            diry = if angle_deg.abs() % 180.0 == 90.0 {
                0.0
            } else {
                -a.cos()
            };
            // Projection length so the gradient spans corner-to-corner along the axis.
            half_len = (dw * dirx.abs() + dh * diry.abs()) * 0.5;
            (stops, false)
        }
        style::Gradient::Radial { ellipse, stops } => {
            dirx = 0.0;
            diry = 0.0;
            if let Some(([rx, ry], position)) = ellipse {
                center = *position;
                // The gradient line runs horizontally from the center.
                half_len = dw * rx;
                y_scale = half_len / (dh * ry);
            } else {
                half_len = (dw * dw + dh * dh).sqrt() * 0.5;
            }
            (stops, true)
        }
        style::Gradient::Layers(_) => unreachable!("layers are flattened by the background parser"),
    };
    let cx = dst.x as f32 + dw * center[0];
    let cy = dst.y as f32 + dh * center[1];
    let line_len = if radial { half_len } else { half_len * 2.0 };
    let position = move |px: f32, py: f32| {
        let t = if let Some(from) = conic {
            ((px - cx).atan2(cy - py) / std::f32::consts::TAU - from).rem_euclid(1.)
        } else if half_len <= 0.0 {
            if radial {
                0.0
            } else {
                0.5
            }
        } else if radial {
            ((px - cx).powi(2) + ((py - cy) * y_scale).powi(2)).sqrt() / half_len
        } else {
            let proj = (px - cx) * dirx + (py - cy) * diry;
            (proj / half_len) * 0.5 + 0.5
        };
        t.clamp(0., 1.)
    };
    (stops, line_len, position)
}

fn single_gradient(grad: &style::Gradient, dst: Rect) -> impl Fn(f32, f32) -> style::Rgba + '_ {
    let (stops, line_len, position) = gradient_axis(grad, dst);
    // Full-span gradients with constant alpha need no per-pixel stop
    // resolution, span search or premultiplication.
    let endpoints = match stops {
        [a, b]
            if a.pos == 0. && b.pos == 1. && a.px == 0. && b.px == 0. && a.color.a == b.color.a =>
        {
            Some((a.color, b.color))
        }
        _ => None,
    };
    move |px, py| {
        let t = position(px, py);
        if let Some((a, b)) = endpoints {
            style::Rgba {
                r: lerp_u8(a.r, b.r, t),
                g: lerp_u8(a.g, b.g, t),
                b: lerp_u8(a.b, b.b, t),
                a: a.a,
            }
        } else {
            sample_stops(stops, t, line_len)
        }
    }
}

// An 8 by 8 ordered dither centered on zero. Interleave the reversed
// coordinate bits to distribute adjacent quantization levels across a tile.
fn gradient_dither(x: i32, y: i32) -> f32 {
    let mut rank = 0;
    for shift in 0..3 {
        rank = rank * 4 + (((x ^ y) >> shift) & 1) * 2 + ((x >> shift) & 1);
    }
    (rank as f32 - 31.5) / 64.
}

// Preserve fractional coverage until the final blend. In particular, a
// translucent fade must not quantize its alpha before multiplying the
// destination. Dither premultiplied channels within their valid range.
fn paint_fade(
    fb: &mut Framebuffer,
    grad: &style::Gradient,
    dst: Rect,
    clip: Rect,
    radius: f32,
) -> bool {
    if matches!(grad, style::Gradient::Layers(_)) {
        return false;
    }
    let (stops, length, position) = gradient_axis(grad, dst);
    let [a, b] = stops else { return false };
    if a.color.a == b.color.a || length <= 0. {
        return false;
    }
    let first = a.pos + a.px / length;
    let last = b.pos + b.px / length;
    if last <= first {
        return false;
    }
    let premultiply = |c: style::Rgba| {
        let alpha = f32::from(c.a) / 255.;
        [
            f32::from(c.r) * alpha,
            f32::from(c.g) * alpha,
            f32::from(c.b) * alpha,
            alpha,
        ]
    };
    let start = premultiply(a.color);
    let end = premultiply(b.color);
    fb.finish_paint();
    for y in clip.y..clip.y + clip.h {
        let row = y as usize * fb.stride as usize;
        let py = y as f32 + 0.5;
        for x in clip.x..clip.x + clip.w {
            let px = x as f32 + 0.5;
            let t = ((position(px, py) - first) / (last - first)).clamp(0., 1.);
            let alpha = start[3] + (end[3] - start[3]) * t;
            if alpha <= 0. || (radius > 0. && !inside_round_rect(px, py, dst, radius)) {
                continue;
            }
            let noise = gradient_dither(x, y);
            let i = row + x as usize * 4;
            let pixel = &mut fb.pixels[i..i + 4];
            for k in 0..3 {
                let source = start[k] + (end[k] - start[k]) * t;
                pixel[k] = round_channel(
                    (source + noise).clamp(0., alpha * 255.) + f32::from(pixel[k]) * (1. - alpha),
                );
            }
            pixel[3] = round_channel(alpha * 255. + f32::from(pixel[3]) * (1. - alpha));
        }
    }
    true
}

#[test]
fn gradient_fade_keeps_fractional_alpha_and_device_phase_across_clips() {
    let stop = |pos, alpha| style::GradientStop {
        pos,
        px: 0.,
        color: style::Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: alpha,
        },
    };
    let grad = style::Gradient::Linear {
        angle_deg: 180.,
        stops: vec![stop(0., 0), stop(1., 153)],
    };
    let rect = Rect {
        x: 0,
        y: 0,
        w: 8,
        h: 256,
    };
    let mut fb = Framebuffer::solid(8, 256, Color::rgb(85, 85, 85));
    for (x, w) in [(0, 3), (3, 5)] {
        assert!(paint_fade(&mut fb, &grad, rect, Rect { x, w, ..rect }, 0.));
    }
    let row = &fb.pixels[4 * fb.stride as usize..][..32];
    let levels: Vec<_> = row.as_chunks::<4>().0.iter().map(|p| p[0]).collect();
    assert_eq!(levels, [84, 84, 84, 85, 84, 84, 84, 85]);
    assert!(fb
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| p[0] == p[1] && p[0] == p[2] && p[3] == 255));
}

/// Fill a box's border-box with a gradient. Each device pixel inside the (axis-aligned) destination
/// rect is mapped back to the box's local 0..1 space, its gradient parameter `t` computed (linear:
/// projection onto the angle vector; radial: normalized distance from center), and the surrounding
/// color stops lerped. Respects `border_radius` (corner clipping like the solid fill) and `opacity`.
/// Non-axis-aligned transforms fall back to the bounding-box rect (rotation of the gradient itself
/// is approximate).
pub(crate) fn paint_gradient_fill(
    fb: &mut Framebuffer,
    xf: &Affine,
    border: layout::Rect,
    radius: f32,
    grad: &style::Gradient,
    opacity: f32,
    _axis: bool,
) {
    // With an opaque backdrop the framebuffer can accumulate the layers
    // directly. This keeps the scanline fast path for vertical gradients.
    if let style::Gradient::Layers(layers) = grad {
        let opaque = matches!(layers.last(), Some(style::Gradient::Linear { stops, .. })
            if stops.iter().all(|stop| stop.color.a == 255));
        if opacity == 1. && opaque {
            for layer in layers.iter().rev() {
                paint_gradient_fill(fb, xf, border, radius, layer, opacity, _axis);
            }
            return;
        }
    }
    let dst = xf_rect(xf, border.x, border.y, border.width, border.height);
    let visible = intersect_clip(fb.clip, dst);
    let x0 = visible.x.max(0);
    let mut y0 = visible.y.max(0);
    let x1 = (visible.x + visible.w).min(fb.width as i32);
    let mut y1 = (visible.y + visible.h).min(fb.height as i32);
    // Outside the final transparent stop an ellipse contributes nothing.
    // Keep the original destination for sampling and rounded corners.
    if let style::Gradient::Radial {
        stops,
        ellipse: Some(([_, ry], [_, cy])),
    } = grad
    {
        if let Some(last) = stops.last().filter(|last| {
            last.color.a == 0
                && last.px == 0.
                && (0.0..=1.0).contains(&last.pos)
                && stops[0].px == 0.
                && stops[0].pos <= last.pos
        }) {
            let center = dst.y as f32 + dst.h as f32 * cy;
            let extent = dst.h as f32 * ry * last.pos;
            y0 = y0.max((center - extent).floor() as i32);
            y1 = y1.min((center + extent).ceil() as i32);
        }
    }
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let r = radius
        .min(dst.w as f32 / 2.0)
        .min(dst.h as f32 / 2.0)
        .max(0.0);
    if opacity == 1.
        && paint_fade(
            fb,
            grad,
            dst,
            Rect {
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            },
            r,
        )
    {
        return;
    }
    let sample = gradient_sampler(grad, dst);
    let vertical =
        matches!(grad, style::Gradient::Linear { angle_deg, .. } if angle_deg % 180.0 == 0.0);
    if !vertical {
        fb.finish_paint();
    }
    // Horizontal gradients have the same source colors on every scanline.
    // Blend separately because the backdrop and rounded clip can vary by row.
    if y1 - y0 > 1
        && matches!(grad, style::Gradient::Linear { angle_deg, .. } if angle_deg.abs() % 180.0 == 90.0)
    {
        let colors: Vec<_> = (x0..x1)
            .map(|x| {
                let c = sample(x as f32 + 0.5, y0 as f32 + 0.5);
                Color {
                    r: c.r,
                    g: c.g,
                    b: c.b,
                    a: scale_alpha(c.a, opacity),
                }
            })
            .collect();
        for y in y0..y1 {
            let start = y as usize * fb.stride as usize + x0 as usize * 4;
            let pixels = &mut fb.pixels[start..start + colors.len() * 4];
            for ((x, pixel), &color) in (x0..x1).zip(pixels.as_chunks_mut::<4>().0).zip(&colors) {
                if color.a != 0
                    && (r == 0.0 || inside_round_rect(x as f32 + 0.5, y as f32 + 0.5, dst, r))
                {
                    paint::blend_gradient(pixel, color);
                }
            }
        }
        return;
    }
    for y in y0..y1 {
        let py = y as f32 + 0.5;
        if vertical {
            let col = sample(x0 as f32 + 0.5, py);
            let mut left = x0;
            let mut right = x1;
            if r > 0.0 {
                while left < right && !inside_round_rect(left as f32 + 0.5, py, dst, r) {
                    left += 1;
                }
                while right > left && !inside_round_rect(right as f32 - 0.5, py, dst, r) {
                    right -= 1;
                }
            }
            fb.fill_gradient_row(
                Rect {
                    x: left,
                    y,
                    w: right - left,
                    h: 1,
                },
                Color {
                    r: col.r,
                    g: col.g,
                    b: col.b,
                    a: scale_alpha(col.a, opacity),
                },
            );
            continue;
        }
        let row = (y as u32 * fb.stride) as usize;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            // Rounded-corner clip (matches fill_round_rect).
            if r > 0.0 && !inside_round_rect(px, py, dst, r) {
                continue;
            }
            let col = sample(px, py);
            let a = scale_alpha(col.a, opacity);
            if a == 0 {
                continue;
            }
            let i = row + (x as usize) * 4;
            paint::blend_gradient(
                &mut fb.pixels[i..i + 4],
                Color {
                    r: col.r,
                    g: col.g,
                    b: col.b,
                    a,
                },
            );
        }
    }
}

/// True if a pixel center lies inside a rounded rect (used to clip the gradient/shadow corners).
pub(crate) fn inside_round_rect(px: f32, py: f32, rect: Rect, r: f32) -> bool {
    let left_cx = rect.x as f32 + r;
    let right_cx = (rect.x + rect.w) as f32 - r;
    let top_cy = rect.y as f32 + r;
    let bottom_cy = (rect.y + rect.h) as f32 - r;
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
    match (cx, cy) {
        (Some(cx), Some(cy)) => ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() <= r,
        _ => true,
    }
}

/// Linearly interpolate gradient stops at `t`, resolving absolute stop lengths against the actual
/// painted gradient line rather than a parser-time assumed box size.
pub(crate) fn sample_stops(stops: &[style::GradientStop], t: f32, line_len: f32) -> style::Rgba {
    if stops.is_empty() {
        return style::Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        };
    }
    let resolved = |s: &style::GradientStop| {
        if line_len > 0.0 {
            s.pos + s.px / line_len
        } else {
            s.pos
        }
    };
    // At coincident stops the last color owns the boundary.
    if t < resolved(&stops[0]) {
        return stops[0].color;
    }
    let last = stops.len() - 1;
    if t >= resolved(&stops[last]) {
        return stops[last].color;
    }
    for i in 0..last {
        let a = stops[i];
        let b = stops[i + 1];
        let ap = resolved(&a);
        let bp = resolved(&b).max(ap);
        if t >= ap && t < bp {
            let span = (bp - ap).max(1e-6);
            let f = (t - ap) / span;
            // Interpolate premultiplied colors so transparent stops don't
            // tint the foreground before it is composited over lower layers.
            let weight = if a.color.a == b.color.a {
                f
            } else {
                let right = f * f32::from(b.color.a);
                right / ((1. - f) * f32::from(a.color.a) + right).max(f32::MIN_POSITIVE)
            };
            return style::Rgba {
                r: lerp_u8(a.color.r, b.color.r, weight),
                g: lerp_u8(a.color.g, b.color.g, weight),
                b: lerp_u8(a.color.b, b.color.b, weight),
                a: lerp_u8(a.color.a, b.color.a, f),
            };
        }
    }
    stops[last].color
}

pub(crate) fn lerp_u8(a: u8, b: u8, f: f32) -> u8 {
    round_channel(a as f32 + (b as f32 - a as f32) * f)
}

fn round_channel(value: f32) -> u8 {
    // Widen before adding 0.5 so the f32 just below 0.5 stays below
    // one. The saturating cast also clamps the channel to 0..=255.
    (f64::from(value) + 0.5) as u8
}

#[test]
fn channel_rounding_matches_round_at_half_steps() {
    for n in 0..=255 {
        let half = n as f32 + 0.5;
        for value in [half.next_down(), half, half.next_up()] {
            assert_eq!(round_channel(value), value.round() as u8);
        }
    }
}

#[test]
fn full_span_gradient_matches_general_sampler() {
    let stops = vec![
        style::GradientStop {
            color: style::Rgba {
                r: 255,
                g: 0,
                b: 46,
                a: 127,
            },
            pos: 0.,
            px: 0.,
        },
        style::GradientStop {
            color: style::Rgba {
                r: 0,
                g: 255,
                b: 46,
                a: 127,
            },
            pos: 1.,
            px: 0.,
        },
    ];
    let gradient = style::Gradient::Linear {
        angle_deg: 90.,
        stops: stops.clone(),
    };
    let sample = single_gradient(
        &gradient,
        Rect {
            x: 0,
            y: 0,
            w: 1024,
            h: 2,
        },
    );
    for x in 0..=1024 {
        assert_eq!(
            sample(x as f32, 1.),
            sample_stops(&stops, x as f32 / 1024., 1024.)
        );
    }
}

/// Outer shadows exclude the border box. Sharp inset shadows follow the padding edge.
pub(crate) fn paint_box_shadow(
    fb: &mut Framebuffer,
    xf: &Affine,
    dimensions: &layout::Dimensions,
    radius: f32,
    sh: &style::BoxShadow,
    opacity: f32,
) {
    let base_a = scale_alpha(sh.color.a, opacity);
    if base_a == 0 {
        return;
    }
    let col = |a: u8| Color {
        r: sh.color.r,
        g: sh.color.g,
        b: sh.color.b,
        a,
    };
    let border = dimensions.border_box();
    if !sh.inset {
        // Outer: core rect = border box, offset by (dx,dy), inflated by spread.
        let bx = border.x + sh.dx - sh.spread;
        let by = border.y + sh.dy - sh.spread;
        let bw = border.width + 2.0 * sh.spread;
        let bh = border.height + 2.0 * sh.spread;
        if bw <= 0. || bh <= 0. {
            return;
        }
        let core = xf_rect(xf, bx, by, bw, bh);
        let original = xf_rect(xf, border.x, border.y, border.width, border.height);
        let core_radius = if radius > 0. {
            (radius + sh.spread).max(0.)
        } else {
            0.
        };
        fb.fill_outer_shadow(core, core_radius, original, radius, sh.blur, col(base_a));
    } else if sh.blur <= 0. {
        let padding = dimensions.padding_box();
        let clip = xf_rect(xf, padding.x, padding.y, padding.width, padding.height);
        // The painter uses a single radius, exact for uniform borders.
        let r = (radius.min(border.width.min(border.height) * 0.5) - dimensions.border.top).max(0.);
        let scale = xf.a.abs();
        if sh.dx == 0. && sh.dy == 0. {
            fb.stroke_round_rect(clip, r * scale, sh.spread * scale, col(base_a));
            return;
        }

        // Only the transparent hole moves. Subtract it from the fixed padding
        // box using the same rounded coverage difference as an outer shadow.
        let w = padding.width - 2. * sh.spread;
        let h = padding.height - 2. * sh.spread;
        if w <= 0. || h <= 0. {
            fb.fill_round_rect(clip, r * scale, col(base_a));
            return;
        }
        let hole = xf_rect(
            xf,
            padding.x + sh.dx + sh.spread,
            padding.y + sh.dy + sh.spread,
            w,
            h,
        );
        let hole_radius = if r > 0. { (r - sh.spread).max(0.) } else { 0. };
        fb.fill_outer_shadow(clip, r * scale, hole, hole_radius * scale, 0., col(base_a));
    } else {
        // Inset (best-effort): a feathered band just inside the border box, offset by (dx,dy).
        let inner = xf_rect(xf, border.x, border.y, border.width, border.height);
        let blur = sh.blur.max(1.0);
        let bands = (blur + sh.spread.abs()).ceil().max(1.0) as i32;
        for k in 0..bands {
            let frac = 1.0 - (k as f32 / (bands as f32));
            let a = (base_a as f32 * frac * 0.5).round() as u8;
            if a == 0 {
                continue;
            }
            let dxk = sh.dx.round() as i32;
            let dyk = sh.dy.round() as i32;
            // Top & left bands shift with the offset.
            fb.fill_rect(
                Rect {
                    x: inner.x + dxk,
                    y: inner.y + k + dyk,
                    w: inner.w,
                    h: 1,
                },
                col(a),
            );
            fb.fill_rect(
                Rect {
                    x: inner.x + k + dxk,
                    y: inner.y + dyk,
                    w: 1,
                    h: inner.h,
                },
                col(a),
            );
            fb.fill_rect(
                Rect {
                    x: inner.x + dxk,
                    y: inner.y + inner.h - 1 - k + dyk,
                    w: inner.w,
                    h: 1,
                },
                col(a),
            );
            fb.fill_rect(
                Rect {
                    x: inner.x + inner.w - 1 - k + dxk,
                    y: inner.y + dyk,
                    w: 1,
                    h: inner.h,
                },
                col(a),
            );
        }
    }
}

/// Stacking can put positioned descendants ahead of the document element
/// or body in paint order. Only the actual root and body can propagate.
pub(crate) fn canvas_boxes<'a>(
    root: &'a layout::LayoutBox,
    doc: &dom::Document,
) -> impl Iterator<Item = &'a layout::LayoutBox> {
    let element = |b: &layout::LayoutBox, name: &str, parent: dom::NodeId| {
        b.node.is_some_and(|id| {
            let node = doc.get(id);
            node.parent == Some(parent)
                && matches!(&node.data, dom::NodeData::Element(el) if el.tag.eq_ignore_ascii_case(name))
        })
    };
    let html = root
        .children
        .iter()
        .find(|b| element(b, "html", doc.root()));
    let body = html.and_then(|h| {
        let id = h.node?;
        h.children.iter().find(|b| element(b, "body", id))
    });
    html.into_iter().chain(body)
}

/// Return the canvas color and its originating element, if any. Once a
/// color has propagated it must not be painted over negative stack levels.
pub(crate) fn page_background(
    root: &layout::LayoutBox,
    doc: Option<&dom::Document>,
    root_scheme_dark: bool,
    transparent: bool,
) -> (Color, Option<dom::NodeId>) {
    let forced = style::forced_colors_active();
    if let Some(doc) = doc {
        for node in canvas_boxes(root, doc) {
            if let Some((r, g, b)) = node.style.background_color {
                return (Color::rgb(r, g, b), node.node);
            }
            if forced
                || node
                    .style
                    .extras
                    .as_ref()
                    .is_some_and(|e| !e.background_images.is_empty())
            {
                break;
            }
        }
    }
    if forced {
        return (Color::WHITE, None); // Canvas
    }
    if transparent {
        return (
            Color {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            },
            None,
        );
    }
    // No explicit html/body background: default canvas is white, or dark (`#1e1e1e`) when the page
    // opted into a dark `color-scheme` (resolved during the cascade and stored on the layout cache).
    let canvas = if root_scheme_dark {
        Color::rgb(0x1e, 0x1e, 0x1e)
    } else {
        Color::WHITE
    };
    (canvas, None)
}

/// Draw a proportional overlay thumb on the right or bottom viewport edge.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_scrollbar(
    fb: &mut Framebuffer,
    horizontal: bool,
    viewport: f32,
    content: f32,
    scroll: f32,
    scale: f32,
    perpendicular: bool,
    color: Color,
) {
    let thickness = (4. * scale).round().max(1.);
    let cross = if horizontal { fb.height } else { fb.width };
    let edge = (cross as f32 - thickness - 3. * scale).round() as i32;
    // Reserve the two end buttons and the corner shared by both axes.
    let start = 18. * scale;
    let track = viewport - 2. * start - if perpendicular { 14. * scale } else { 0. };
    if track <= 0. {
        return;
    }
    let length = (track * viewport / content).max(28. * scale).min(track);
    let fraction = (scroll / (content - viewport)).clamp(0., 1.);
    let pos = (start + fraction * (track - length)).floor() as i32;
    let (x, y, w, h) = if horizontal {
        (pos, edge, length, thickness)
    } else {
        (edge, pos, thickness, length)
    };
    fb.fill_round_rect(
        Rect {
            x,
            y,
            w: w.round() as i32,
            h: h.round() as i32,
        },
        thickness / 2.,
        color,
    );
}

pub(crate) fn paint_gradient(fb: &mut Framebuffer) {
    let h = fb.height.max(1);
    for y in 0..fb.height {
        let t = y as f32 / h as f32;
        let c = Color::rgb(
            (18.0 + t * 10.0) as u8,
            (20.0 + t * 14.0) as u8,
            (28.0 + t * 26.0) as u8,
        );
        fb.fill_rect(
            Rect {
                x: 0,
                y: y as i32,
                w: fb.width as i32,
                h: 1,
            },
            c,
        );
    }
}

/// Draw a left-anchored string with its baseline at `baseline_y`. Returns the final pen x.
pub(crate) fn draw_text(
    fb: &mut Framebuffer,
    font: &dyn GlyphRasterizer,
    text: &str,
    x: f32,
    baseline_y: f32,
    px: f32,
    color: Color,
) -> f32 {
    draw_run(fb, font, text, x, baseline_y, px, color, false, false, 0.0)
}

/// Collect intersections while painting the glyphs, so decorations use the
/// same hinting, fractional phase and synthetic weight as the text.
pub(crate) struct Underline {
    y: i32,
    thickness: i32,
    gaps: Vec<(i32, i32)>,
}

impl Underline {
    fn new(line: style::UnderlineStyle, baseline: f32, fs: f32, scale: f32) -> Self {
        let thickness = line
            .thickness
            .map_or_else(|| (fs / 10.).floor(), |v| (v * scale).round())
            .max(1.) as i32;
        let offset = line.offset.map_or_else(|| (fs / 20.).ceil(), |v| v * scale);
        Self {
            y: (baseline + offset).round() as i32,
            thickness,
            gaps: Vec::new(),
        }
    }
    fn intersect(&mut self, pen: f32, baseline: f32, glyph: &paint::GlyphBitmap, italic: bool) {
        let top = baseline.round() as i32 + glyph.top;
        let start = self.y.saturating_sub(top).max(0);
        let end = self
            .y
            .saturating_add(self.thickness)
            .saturating_sub(top)
            .min(glyph.height as i32);
        let (mut left, mut right) = (i32::MAX, i32::MIN);
        for row in start..end {
            let i = row as usize * glyph.width;
            let coverage = &glyph.coverage[i..i + glyph.width];
            if let Some(first) = coverage.iter().position(|&v| v >= 64) {
                let last = coverage.iter().rposition(|&v| v >= 64).unwrap_or(first);
                let shift = if italic {
                    (-(glyph.top + row) as f32 * 0.25).round() as i32
                } else {
                    0
                };
                left = left.min(first as i32 + shift);
                right = right.max(last as i32 + shift + 1);
            }
        }
        if left < right {
            let origin = pen.round() as i32 + glyph.left;
            let pad = self.thickness.min(13);
            self.gaps.push((origin + left - pad, origin + right + pad));
        }
    }
    fn paint(mut self, fb: &mut Framebuffer, start: f32, end: f32, color: Color) {
        let mut x = start.round() as i32;
        let end = end.ceil() as i32;
        self.gaps.sort_unstable();
        for (left, right) in self.gaps.into_iter().chain(std::iter::once((end, end))) {
            if x < left.min(end) {
                fb.fill_rect(
                    Rect {
                        x,
                        y: self.y,
                        w: left.min(end) - x,
                        h: self.thickness,
                    },
                    color,
                );
            }
            x = x.max(right);
            if x >= end {
                break;
            }
        }
    }
}

/// Thicken a glyph on both sides of each stem without shifting the pen.
/// A partially covered neighbour must first fill its own pixel before
/// the stroke extends into the next one. Work on coverage before blending
/// so translucent text keeps the requested opacity.
fn embolden(g: &paint::GlyphBitmap, px: f32) -> paint::GlyphBitmap {
    let width = g.width + 2;
    let height = g.height + 2;
    let mut coverage = vec![0u8; width * height];
    // Approximate a 1/28 em stroke, with a little extra weight at small
    // sizes. This filter can extend at most one device pixel per side.
    let radius = ((px / 64. + 1. / 12.).min(1.) * 255.).round() as u8;
    for (y, row) in g.coverage.chunks(g.width).enumerate() {
        for (x, &alpha) in row.iter().enumerate() {
            let i = (y + 1) * width + x + 1;
            let edge = alpha.saturating_sub(255 - radius);
            for n in [i - 1, i + 1, i - width, i + width] {
                coverage[n] = coverage[n].max(edge);
            }
        }
    }
    for (y, row) in g.coverage.chunks(g.width).enumerate() {
        for (x, &alpha) in row.iter().enumerate() {
            let i = (y + 1) * width + x + 1;
            coverage[i] = coverage[i].saturating_add(alpha);
        }
    }
    paint::GlyphBitmap {
        width,
        height,
        left: g.left - 1,
        top: g.top - 1,
        advance: g.advance,
        coverage,
    }
}

#[test]
fn synthetic_weight_expands_coverage_symmetrically_without_changing_advance() {
    let glyph = paint::GlyphBitmap {
        width: 1,
        height: 1,
        left: 0,
        top: -1,
        advance: 2.5,
        coverage: vec![255],
    };
    let bold = embolden(&glyph, 20.);
    assert_eq!(
        (bold.left, bold.top, bold.width, bold.height),
        (-1, -2, 3, 3)
    );
    assert_eq!(bold.advance, glyph.advance);
    let edge = bold.coverage[1];
    assert!(edge > 0 && edge < 255);
    assert_eq!(bold.coverage, [0, edge, 0, edge, 255, edge, 0, edge, 0]);
}

/// Correct antialiased edges for the contrast of the foreground against
/// an assumed complementary background. Only the coverage changes, so
/// metrics, solid interiors, and the alpha of translucent text are stable.
fn glyph_contrast(color: Color) -> &'static [u8; 256] {
    static TABLES: std::sync::LazyLock<[[u8; 256]; 8]> = std::sync::LazyLock::new(|| {
        const GAMMA: f32 = 1.2;
        const CONTRAST: f32 = 0.2;
        std::array::from_fn(|i| {
            let fg = i as f32 / 7.;
            let bg = 1. - fg;
            let light = fg.powf(GAMMA);
            let backdrop = bg.powf(GAMMA);
            std::array::from_fn(|j| {
                let a = j as f32 / 255.;
                let weight = a + CONTRAST * bg * a * (1. - a);
                let value = (light * weight + backdrop * (1. - weight)).powf(1. / GAMMA);
                ((value - bg) / (fg - bg) * 255.).round() as u8
            })
        })
    });
    let luma = 54 * color.r as usize + 183 * color.g as usize + 19 * color.b as usize;
    &TABLES[luma >> 13]
}

#[test]
fn glyph_contrast_keeps_solid_interiors_and_adjusts_light_edges() {
    for shade in (0..=255).step_by(32) {
        let curve = glyph_contrast(Color::rgb(shade, shade, shade));
        assert_eq!((curve[0], curve[255]), (0, 255));
        assert!(curve.windows(2).all(|w| w[0] <= w[1]));
    }
    assert!(glyph_contrast(Color::WHITE)[128] > 128);
    assert!(glyph_contrast(Color::BLACK)[128] < 128);
}

/// Like [`draw_text`] but adds `letter_spacing` px to the pen after each character. Returns the
/// final pen x (after the last glyph's advance + spacing), used to size text-decoration lines.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_text_spaced(
    fb: &mut Framebuffer,
    font: &dyn GlyphRasterizer,
    text: &str,
    x: f32,
    baseline_y: f32,
    px: f32,
    color: Color,
    bold: bool,
    italic: bool,
    letter_spacing: f32,
    fill: Option<&dyn Fn(i32, i32) -> Color>,
    mut underline: Option<&mut Underline>,
    mask: bool,
    rotation: layout::GlyphRotation,
) -> f32 {
    let curve = (fill.is_none() && !mask).then(|| glyph_contrast(color));
    let mut draw = |pen: f32, baseline_y: f32, mut glyph: paint::GlyphBitmap, thicken: bool| {
        if thicken && glyph.width > 0 && glyph.height > 0 {
            glyph = embolden(&glyph, px);
        }
        if let Some(table) = curve {
            for coverage in &mut glyph.coverage {
                *coverage = table[*coverage as usize];
            }
        }
        let g = &glyph;
        if let Some(line) = underline.as_deref_mut() {
            line.intersect(pen, baseline_y, g, italic);
        }
        if !italic && fill.is_none() && rotation == layout::GlyphRotation::None {
            fb.draw_glyph(pen.round() as i32, baseline_y.round() as i32, g, color);
            return;
        }
        for row in 0..g.height {
            // Synthesize a 14-degree slant about the baseline. Interpolate
            // coverage across columns so the shear preserves thin strokes
            // without changing advances, kerning or selection geometry.
            let y = g.top + row as i32;
            let quarter_pixels = if italic { -y } else { 0 };
            let start = pen.round() as i32 + g.left + quarter_pixels.div_euclid(4);
            let fraction = quarter_pixels.rem_euclid(4) as u16;
            let pixels = &g.coverage[row * g.width..(row + 1) * g.width];
            let mut blend = |col: usize, cov: u8| {
                if cov != 0 {
                    let (x, y) = (start + col as i32, baseline_y.round() as i32 + y);
                    // Transform pixel cells, whose far edge is one pixel beyond their origin.
                    let (x, y) = match rotation {
                        layout::GlyphRotation::None => (x, y),
                        layout::GlyphRotation::Clockwise => (!y, x),
                        layout::GlyphRotation::HalfTurn => (!x, !y),
                        layout::GlyphRotation::Counterclockwise => (y, !x),
                    };
                    if let Some(sample) = fill {
                        fb.blend_coverage(x, y, cov, sample(x, y));
                    }
                    if color.a > 0 {
                        fb.blend_coverage(x, y, cov, color);
                    }
                }
            };
            if fraction == 0 {
                for (col, &cov) in pixels.iter().enumerate() {
                    blend(col, cov);
                }
            } else {
                let mut prev = 0;
                for (col, cov) in pixels.iter().copied().chain(std::iter::once(0)).enumerate() {
                    let coverage = u16::from(cov);
                    blend(
                        col,
                        ((coverage * (4 - fraction) + prev * fraction + 2) / 4) as u8,
                    );
                    prev = coverage;
                }
            }
        }
    };
    if let Some(width) = font.shape_run(
        text,
        px,
        400.,
        letter_spacing,
        Some(&mut |dx, dy, g| draw(x + dx, baseline_y + dy, g, bold)),
    ) {
        return x + width;
    }
    let mut pen = x;
    let mut prev = None;
    for ch in text.chars() {
        if let Some(left) = prev {
            pen += font.kerning(left, ch, px);
        }
        prev = Some(ch);
        // Select one of four horizontal phases without rounding the advance.
        let dx = (pen * 4.).round() * 0.25 - pen.round();
        if let Some(g) = bold
            .then(|| font.rasterize_bold_offset(ch, px, dx))
            .flatten()
        {
            let advance = g.advance;
            draw(pen, baseline_y, g, false);
            pen += advance;
        } else if let Some(g) = font.rasterize_offset(ch, px, dx) {
            let advance = g.advance;
            draw(pen, baseline_y, g, bold);
            pen += advance;
        } else {
            pen += font.advance(ch, px);
        }
        pen += letter_spacing;
    }
    pen
}

impl font::RunFont<'_> {
    /// Layout and painting use the same baseline in CSS pixels. A normal
    /// line uses its measured face extents or the fallback em strut.
    pub(crate) fn line_baseline(&self, text: &str, size: f32, height: Option<f32>) -> f32 {
        match height {
            None => self
                .normal_extents(text, size)
                .map_or(size * 0.8, |(above, _)| above),
            Some(h) => match self.web_font() {
                Some(face) => face.em_baseline(size) + (h - size) * 0.5,
                None => text_baseline(self, size, Some(h)),
            },
        }
    }
}

/// Center the pixel-aligned font metrics inside the line box. Odd leading
/// puts the extra pixel below the baseline, including for tight lines.
fn text_baseline(font: &dyn GlyphRasterizer, size: f32, line_height: Option<f32>) -> f32 {
    if let Some((ascent, descent)) = font.line_extents(size) {
        let ascent = ascent.round();
        let leading = line_height.map_or(0., |height| height - ascent - descent.round());
        ascent + (leading * 0.5).floor()
    } else {
        size * 0.8 + (line_height.unwrap_or(size) - size) * 0.5
    }
}

#[test]
fn baseline_splits_leading_around_rounded_font_metrics() {
    struct Font;
    impl GlyphRasterizer for Font {
        fn line_extents(&self, _: f32) -> Option<(f32, f32)> {
            Some((14.6, 3.1))
        }
        fn rasterize(&self, _: char, _: f32) -> Option<paint::GlyphBitmap> {
            None
        }
        fn advance(&self, _: char, _: f32) -> f32 {
            0.
        }
    }
    assert_eq!(text_baseline(&Font, 16., None), 15.);
    assert_eq!(text_baseline(&Font, 16., Some(23.)), 17.);
    assert_eq!(text_baseline(&Font, 16., Some(15.)), 13.);
}

#[test]
fn fractional_grid_rectangles_share_device_pixel_edges() {
    let transform = Affine::translate(8., 0.);
    let third = 100. / 3.;
    let mut edge = 8;
    for i in 0..3 {
        let rect = xf_rect(&transform, i as f32 * third, 0., third, 100.);
        assert_eq!(rect.x, edge);
        edge += rect.w;
    }
    assert_eq!(edge, 108);
}
