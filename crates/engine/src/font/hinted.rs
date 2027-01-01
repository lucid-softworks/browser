//! Light hinting aligns horizontal stems to the pixel grid without changing
//! the fractional advances used by line layout.
use paint::GlyphBitmap;
use skrifa::{
    outline::{
        DrawSettings, Engine, GlyphStyles, HintingInstance, HintingOptions, OutlinePen, SmoothMode,
        Target,
    },
    prelude::*,
};
use swash::{
    zeno::{Command, Mask, Origin, Point},
    CacheKey,
};

#[derive(Default)]
struct Pen(Vec<Command>);
impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.push(Command::MoveTo(Point::new(x, y)))
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.push(Command::LineTo(Point::new(x, y)))
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.0
            .push(Command::QuadTo(Point::new(a, b), Point::new(x, y)))
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.0.push(Command::CurveTo(
            Point::new(a, b),
            Point::new(c, d),
            Point::new(x, y),
        ))
    }
    fn close(&mut self) {
        self.0.push(Command::Close)
    }
}

struct CachedFace {
    key: CacheKey,
    styles: GlyphStyles,
    sizes: Vec<HintingInstance>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct MaskKey {
    face: CacheKey,
    id: u16,
    size: u32,
    phase: u32,
    bold: bool,
}

pub(super) fn rasterize(
    source: &super::OutlineFont,
    id: u16,
    px: f32,
    advance: f32,
    dx: f32,
    bold: bool,
) -> Option<GlyphBitmap> {
    // Keep frequently repainted text masks on the paint thread. Cache only
    // small glyphs and bound their total coverage storage to 2 MiB.
    thread_local! {
        static MASKS: std::cell::RefCell<std::collections::HashMap<MaskKey, GlyphBitmap>> =
            std::cell::RefCell::default();
    }
    let key = MaskKey {
        face: source.font_ref().key,
        id,
        size: px.to_bits(),
        phase: dx.to_bits(),
        bold,
    };
    if let Some(mut hit) = MASKS.with_borrow(|m| m.get(&key).cloned()) {
        hit.advance = advance;
        return Some(hit);
    }
    let bitmap = render_mask(source, id, px, advance, dx, bold)?;
    if bitmap.coverage.capacity() <= 1024 {
        MASKS.with_borrow_mut(|m| {
            if m.len() >= 2048 {
                m.clear();
            }
            m.insert(key, bitmap.clone());
        });
    }
    Some(bitmap)
}

fn render_mask(
    source: &super::OutlineFont,
    id: u16,
    px: f32,
    advance: f32,
    dx: f32,
    bold: bool,
) -> Option<GlyphBitmap> {
    let data = source.font_ref();
    let font = FontRef::from_index(data.data, 0).ok()?;
    let outlines = font.outline_glyphs();
    let glyph = outlines.get(GlyphId::new(id.into()))?;
    if bold && glyph.format() != skrifa::outline::OutlineGlyphFormat::Glyf {
        return None;
    }
    let mut path = Pen::default();
    // Keep the per-face style map and a bounded set of scaled hints across
    // adjacent runs. CacheKey distinguishes even faces with identical names.
    thread_local! { static CACHE: std::cell::RefCell<Option<CachedFace>>=const{std::cell::RefCell::new(None)}; }
    CACHE.with_borrow_mut(|slot| {
        if slot.as_ref().is_none_or(|f| f.key != data.key) {
            *slot = Some(CachedFace {
                key: data.key,
                styles: GlyphStyles::new(&outlines),
                sizes: Vec::new(),
            });
        }
        let face = slot.as_mut()?;
        let size = Size::new(px);
        let instance = if let Some(hit) = face.sizes.iter().find(|s| s.size() == size) {
            hit
        } else {
            let options = HintingOptions {
                engine: Engine::Auto(Some(face.styles.clone())),
                target: Target::Smooth {
                    mode: SmoothMode::Light,
                    symmetric_rendering: true,
                    preserve_linear_metrics: true,
                },
            };
            let new =
                HintingInstance::new(&outlines, size, LocationRef::default(), options).ok()?;
            if face.sizes.len() >= 16 {
                face.sizes.remove(0);
            }
            face.sizes.push(new);
            face.sizes.last()?
        };
        glyph
            .draw(DrawSettings::hinted(instance, false), &mut path)
            .ok()
    })?;
    if bold {
        // Taper the stroke from 1/24 em for small print to 1/32 em for display sizes.
        let t = ((px - 9.) / 27.).clamp(0., 1.);
        expand_contours(&mut path.0, px * ((1. - t) / 48. + t / 64.));
    }
    let mut mask = Mask::new(&path.0[..]);
    let mut len = 0;
    mask.origin(Origin::BottomLeft)
        .offset((dx, 0.))
        .render_offset((dx, 0.))
        .inspect(|_, w, h| len = w.saturating_mul(h));
    if len == 0 || len > 16 * 1024 * 1024 {
        return None;
    }
    let (coverage, p) = mask.render();
    Some(GlyphBitmap {
        coverage,
        width: p.width as usize,
        height: p.height as usize,
        left: p.left,
        top: -p.top,
        advance,
    })
}

/// TrueType contours keep ink on the right, including the reversed loops
/// around counters. Shift each vertex along the bisector of its two outward
/// normals so straight stems gain the same thickness at any angle.
fn expand_contours(path: &mut [Command], radius: f32) {
    let mut points = Vec::new();
    for cmd in path {
        match cmd {
            Command::MoveTo(a) | Command::LineTo(a) => points.push(a),
            Command::QuadTo(a, b) => points.extend([a, b]),
            Command::CurveTo(a, b, c) => points.extend([a, b, c]),
            Command::Close => {
                expand_loop(&mut points, radius);
                points.clear();
            }
        }
    }
}

fn expand_loop(points: &mut [&mut Point], radius: f32) {
    fn normal(a: Point, b: Point) -> Point {
        let d = b - a;
        Point::new(-d.y, d.x) * (1. / d.x.hypot(d.y).max(f32::EPSILON))
    }
    if points.len() < 3 {
        return;
    }
    let first = *points[0];
    // Some outlines explicitly repeat their starting point before Close.
    let n = points.len() - usize::from(*points[points.len() - 1] == first);
    let mut prev = normal(*points[n - 1], first);
    for i in 0..n {
        let p = *points[i];
        let q = if i + 1 < n { *points[i + 1] } else { first };
        let next = normal(p, q);
        // Limit the join to avoid spikes at acute corners.
        let scale = radius / (1. + prev.x * next.x + prev.y * next.y).max(0.5);
        *points[i] = p + (prev + next) * scale;
        prev = next;
    }
    if n < points.len() {
        *points[n] = *points[0];
    }
}

#[test]
fn synthetic_stroke_expands_outer_loop_and_contracts_counter() {
    let p = Point::new;
    for (mut vertices, expected) in [
        (
            [p(0., 0.), p(0., 4.), p(4., 4.), p(4., 0.), p(0., 0.)],
            p(-0.5, -0.5),
        ),
        (
            [p(0., 0.), p(4., 0.), p(4., 4.), p(0., 4.), p(0., 0.)],
            p(0.5, 0.5),
        ),
    ] {
        expand_loop(&mut vertices.each_mut(), 0.5);
        assert_eq!(vertices[0], expected);
        assert_eq!(vertices[4], expected);
    }
}

#[test]
fn light_hinting_keeps_layout_advances_and_rescales_stems() {
    use super::SystemFont;
    use paint::GlyphRasterizer;

    let font = SystemFont::from_bytes(
        include_bytes!("../../assets/noto-scripts/NotoSansThai-Regular.ttf").to_vec(),
    )
    .unwrap();
    for (px, height) in [(16., 9), (24., 14), (16., 9)] {
        let glyph = font.rasterize('ก', px).unwrap();
        assert_eq!(glyph.advance, font.advance('ก', px));
        assert_eq!((glyph.top, glyph.height), (-height, height as usize));
        assert_eq!(glyph.coverage.len(), glyph.width * glyph.height);
        assert!(glyph.coverage.contains(&255));
        let shifted = font.rasterize_offset('ก', px, 0.25).unwrap();
        assert_eq!(shifted.advance, glyph.advance);
        assert_ne!(shifted.coverage, glyph.coverage);
        let bold = font.rasterize_bold_offset('ก', px, 0.).unwrap();
        assert_ne!(bold.coverage, glyph.coverage);
        let again = font.rasterize('ก', px).unwrap();
        assert_eq!(again.coverage, glyph.coverage);
        assert_eq!(again.advance, glyph.advance);
    }
}
