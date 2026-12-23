//! Variable web fonts keep their decoded SFNT so the same weight coordinates
//! can be used for both HVAR advances and outline interpolation.
use paint::GlyphBitmap;
use swash::{
    scale::{Render, ScaleContext, Source},
    CacheKey, FontRef,
};

pub(super) struct VariableFont {
    bytes: Vec<u8>,
    key: CacheKey,
    offset: u32,
}

/// Cache only the last face in this run. A different Unicode subset can
/// have a different axis order or normalization for the same CSS weight.
#[derive(Default)]
pub(super) struct Coordinates {
    key: std::cell::Cell<Option<CacheKey>>,
    values: std::cell::RefCell<Vec<i16>>,
}

impl VariableFont {
    pub(super) fn new(bytes: Vec<u8>) -> Option<Self> {
        let font = FontRef::from_index(&bytes, 0)?;
        if !font
            .variations()
            .any(|axis| axis.tag() == swash::tag_from_bytes(b"wght"))
        {
            return None;
        }
        Some(Self {
            key: font.key,
            offset: font.offset,
            bytes,
        })
    }

    fn instance<'a>(
        &'a self,
        weight: f32,
        cache: &'a Coordinates,
    ) -> (FontRef<'a>, std::cell::Ref<'a, Vec<i16>>) {
        let font = FontRef {
            data: &self.bytes,
            key: self.key,
            offset: self.offset,
        };
        if cache.key.get() != Some(self.key) {
            let mut coords = cache.values.borrow_mut();
            coords.clear();
            coords.extend(font.variations().normalized_coords([("wght", weight)]));
            cache.key.set(Some(self.key));
        }
        (font, cache.values.borrow())
    }

    pub(super) fn advance(&self, id: u16, px: f32, weight: f32, cache: &Coordinates) -> f32 {
        let (font, coords) = self.instance(weight, cache);
        font.glyph_metrics(&coords).scale(px).advance_width(id)
    }

    pub(super) fn rasterize(
        &self,
        id: u16,
        px: f32,
        weight: f32,
        cache: &Coordinates,
    ) -> Option<GlyphBitmap> {
        thread_local! {
            static CONTEXT: std::cell::RefCell<ScaleContext> =
                std::cell::RefCell::new(ScaleContext::new());
        }
        let (font, coords) = self.instance(weight, cache);
        let image = CONTEXT.with_borrow_mut(|ctx| {
            let mut scaler = ctx
                .builder(font)
                .size(px)
                .normalized_coords(coords.iter())
                .build();
            Render::new(&[Source::Outline]).render(&mut scaler, id)
        })?;
        let p = image.placement;
        if p.width == 0 || p.height == 0 {
            return None;
        }
        Some(GlyphBitmap {
            width: p.width as usize,
            height: p.height as usize,
            left: p.left,
            top: -p.top,
            advance: font.glyph_metrics(&coords).scale(px).advance_width(id),
            coverage: image.data,
        })
    }
}

#[test]
fn variable_weight_changes_ink_and_advance() {
    use super::*;
    let Ok(bytes) = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../wpt/css/css-fonts/variations/resources/Inter.var.subset.ttf"
    )) else {
        return;
    };
    let face = SystemFont::from_bytes(bytes).unwrap();
    let faces = std::collections::HashMap::from([("inter".to_string(), face.clone())]);
    let fonts = Fonts {
        system: &face,
        faces: &faces,
    };
    let sample = |weight| {
        let font = fonts.pick(Some("Inter"), weight);
        assert!(!font.synthetic_bold());
        let glyph = font.rasterize('a', 32.).unwrap();
        assert_eq!(font.advance('a', 32.), glyph.advance);
        (
            glyph.advance,
            glyph.coverage.iter().map(|&n| n as u32).sum::<u32>(),
        )
    };
    let (light, thin) = sample(100.);
    let (heavy, thick) = sample(900.);
    assert!(heavy * 28. >= light * 30., "{light} {heavy}");
    assert!(thin < sample(540.).1 && sample(540.).1 < sample(670.).1 && sample(670.).1 < thick);
    assert_eq!(sample(100.), (light, thin));
}
