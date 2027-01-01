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

pub(super) fn rasterize(
    source: &super::OutlineFont,
    id: u16,
    px: f32,
    advance: f32,
    dx: f32,
) -> Option<GlyphBitmap> {
    let data = source.font_ref();
    let font = FontRef::from_index(data.data, 0).ok()?;
    let outlines = font.outline_glyphs();
    let glyph = outlines.get(GlyphId::new(id.into()))?;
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
    }
}
