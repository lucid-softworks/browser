//! Retain decoded SFNT data for shaping and variable outline interpolation.
use paint::GlyphBitmap;
use swash::{
    scale::{Render, ScaleContext, Source},
    CacheKey, Charmap, FontRef,
};

pub(super) struct OutlineFont {
    bytes: std::borrow::Cow<'static, [u8]>,
    key: CacheKey,
    offset: u32,
    charmap: swash::proxy::CharmapProxy,
    has_kern_table: bool,
    has_gpos: bool,
    units_per_em: f32,
    pairs: std::sync::Mutex<PairKerning>,
}

#[derive(Default)]
struct PairKerning {
    /// Font units by weight and character pair.
    units: std::collections::HashMap<(u16, char, char), f32>,
    /// Keeps the lookups it prepares for the font between pairs.
    shaper: swash::shape::ShapeContext,
}

/// Cache only the last face in this run. A different Unicode subset can
/// have a different axis order or normalization for the same CSS weight.
#[derive(Default)]
pub(super) struct Coordinates {
    key: std::cell::Cell<Option<CacheKey>>,
    values: std::cell::RefCell<Vec<i16>>,
}

impl OutlineFont {
    pub(super) fn new(bytes: Vec<u8>) -> Option<Self> {
        Self::from_data(bytes.into())
    }

    fn from_data(bytes: std::borrow::Cow<'static, [u8]>) -> Option<Self> {
        let font = FontRef::from_index(&bytes, 0)?;
        let tables = skrifa::FontRef::from_index(&bytes, 0).ok();
        let has = |tag: &[u8; 4]| {
            let tag = skrifa::Tag::new(tag);
            tables
                .as_ref()
                .is_some_and(|font| font.table_data(tag).is_some())
        };
        Some(Self {
            has_kern_table: has(b"kern"),
            has_gpos: has(b"GPOS"),
            units_per_em: font.metrics(&[]).units_per_em.max(1).into(),
            pairs: Default::default(),
            key: font.key,
            offset: font.offset,
            charmap: Charmap::from_font(&font).proxy(),
            bytes,
        })
    }

    /// Borrow the bundled data directly and decode only requested outlines.
    pub(super) fn cjk(ch: char) -> Option<(&'static Self, u16)> {
        if !matches!(ch as u32, 0x1100..=0x11ff | 0x2e80..=0x9fff | 0xa960..=0xa97f |
            0xac00..=0xd7ff | 0xf900..=0xfaff | 0xfe10..=0xfe1f | 0xfe30..=0xfe4f |
            0xff00..=0xffef | 0x1b000..=0x1b16f | 0x20000..=0x323af)
        {
            return None;
        }
        static FONT: std::sync::OnceLock<OutlineFont> = std::sync::OnceLock::new();
        let font = FONT.get_or_init(|| {
            Self::from_data(std::borrow::Cow::Borrowed(include_bytes!(
                "../../assets/noto-cjk/NotoSansCJKjp-Regular.otf"
            )))
            .expect("bundled Noto Sans CJK")
        });
        let id = font.glyph_index(ch);
        (id != 0).then_some((font, id))
    }

    pub(super) fn font_ref(&self) -> FontRef<'_> {
        FontRef {
            data: &self.bytes,
            key: self.key,
            offset: self.offset,
        }
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(super) fn glyph_index(&self, ch: char) -> u16 {
        let id = self.charmap.materialize(&self.font_ref()).map(ch);
        if id != 0 || u32::from(ch) > 0xff {
            return id;
        }
        self.legacy_glyph_index(ch).unwrap_or(0)
    }

    /// Control characters can be mapped only by an old byte-encoded table, which fontdue merges
    /// with the Unicode one.
    fn legacy_glyph_index(&self, ch: char) -> Option<u16> {
        use skrifa::raw::{tables::cmap::CmapSubtable, TableProvider};
        let font = skrifa::FontRef::from_index(&self.bytes, 0).ok()?;
        let cmap = font.cmap().ok()?;
        cmap.encoding_records()
            .iter()
            .filter_map(|record| record.subtable(cmap.offset_data()).ok())
            .find_map(|table| match table {
                CmapSubtable::Format0(table) => {
                    let id = *table.glyph_id_array().get(ch as usize)?;
                    (id != 0).then_some(id.into())
                }
                _ => None,
            })
    }

    /// The GPOS adjustment between two characters. Pairs repeat constantly in text, so shape each
    /// one once.
    pub(super) fn pair_kerning(&self, left: char, right: char, px: f32, weight: f32) -> f32 {
        if !self.has_gpos && !self.has_kern_table {
            return 0.;
        }
        let scale = px / self.units_per_em;
        let key = (weight as u16, left, right);
        let mut pairs = self.pairs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(units) = pairs.units.get(&key) {
            return units * scale;
        }
        // Bound pages that mix many scripts or interpolate weights.
        if pairs.units.len() >= 16 * 1024 {
            pairs.units.clear();
        }
        let units = self.shape_pair(&mut pairs.shaper, left, right, weight);
        pairs.units.insert(key, units);
        units * scale
    }

    fn shape_pair(
        &self,
        context: &mut swash::shape::ShapeContext,
        left: char,
        right: char,
        weight: f32,
    ) -> f32 {
        use swash::text::{Codepoint, Script};
        let script = [left, right]
            .map(|ch| ch.script())
            .into_iter()
            .find(|s| !matches!(s, Script::Common | Script::Inherited))
            .unwrap_or(Script::Latin);
        // Without a size the shaper reports font units. Ligatures would hide the pair.
        let mut shaper = context
            .builder(self.font_ref())
            .script(script)
            .variations([("wght", weight)])
            .features([("kern", 1), ("liga", 0), ("clig", 0), ("calt", 0)])
            .build();
        let mut text = [0; 8];
        let split = left.encode_utf8(&mut text).len();
        let end = split + right.encode_utf8(&mut text[split..]).len();
        shaper.add_str(std::str::from_utf8(&text[..end]).unwrap_or_default());
        let coords: Vec<i16> = shaper.normalized_coords().to_vec();
        let metrics = self.font_ref().glyph_metrics(&coords);
        let (mut kerning, mut glyphs) = (0., 0);
        shaper.shape_with(|cluster| {
            for glyph in cluster.glyphs {
                kerning += glyph.advance - metrics.advance_width(glyph.id);
                glyphs += 1;
            }
        });
        if glyphs == 2 {
            kerning
        } else {
            0.
        }
    }

    pub(super) fn glyph_bounds(&self, id: u16, px: f32) -> Option<fontdue::OutlineBounds> {
        use skrifa::MetadataProvider;
        let font = skrifa::FontRef::from_index(&self.bytes, 0).ok()?;
        let size = skrifa::instance::Size::new(px);
        let metrics = font.glyph_metrics(size, skrifa::instance::LocationRef::default());
        metrics.advance_width(id.into())?;
        // Spaces have an advance and no outline.
        let b = metrics.bounds(id.into()).unwrap_or_default();
        Some(fontdue::OutlineBounds {
            xmin: b.x_min,
            ymin: b.y_min,
            width: b.x_max - b.x_min,
            height: b.y_max - b.y_min,
        })
    }

    pub(super) fn has_weight_axis(&self) -> bool {
        self.font_ref()
            .variations()
            .any(|axis| axis.tag() == swash::tag_from_bytes(b"wght"))
    }

    fn instance<'a>(
        &'a self,
        weight: f32,
        cache: &'a Coordinates,
    ) -> (FontRef<'a>, std::cell::Ref<'a, Vec<i16>>) {
        let font = self.font_ref();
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
