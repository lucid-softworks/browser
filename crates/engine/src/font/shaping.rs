//! Shape single-script text runs after line breaking, keeping DOM text logical.
use super::{GlyphBitmap, SystemFont};
use std::cell::RefCell;
use swash::{
    shape::{Direction, ShapeContext},
    text::{Codepoint, Script},
};

pub(super) fn shape(
    family: &SystemFont,
    text: &str,
    px: f32,
    weight: f32,
    spacing: f32,
    feature: Option<&str>,
    mut paint: Option<&mut dyn FnMut(f32, f32, GlyphBitmap)>,
) -> Option<f32> {
    if feature.is_none() && text.is_ascii() {
        return None;
    }
    let first = text.chars().find(|ch| {
        feature.is_some()
            || matches!(
                ch.script(),
                Script::Arabic
                    | Script::Myanmar
                    | Script::Bengali
                    | Script::Devanagari
                    | Script::Gujarati
                    | Script::Gurmukhi
                    | Script::Kannada
                    | Script::Khmer
                    | Script::Lao
                    | Script::Malayalam
                    | Script::Oriya
                    | Script::Sinhala
                    | Script::Tamil
                    | Script::Telugu
                    | Script::Thai
                    | Script::Tibetan
                    | Script::Syriac
                    | Script::Thaana
                    | Script::Nko
                    | Script::MeeteiMayek
                    | Script::SylotiNagri
            )
    })?;
    let script = if feature.is_some() {
        Script::Latin
    } else {
        first.script()
    };
    let rtl = matches!(
        script,
        Script::Arabic | Script::Syriac | Script::Thaana | Script::Nko
    );
    let face = family.font_for(first);
    let source = face.outline.as_ref()?;
    // Leave mixed-direction and multi-face runs to the ordinary path.
    if !text.chars().all(|ch| {
        (ch.script() == script || matches!(ch.script(), Script::Inherited | Script::Common))
            && !(rtl && ch.is_numeric())
            && face.lookup_glyph_index(ch) != 0
    }) {
        return None;
    }
    thread_local! {
        static CONTEXT: RefCell<ShapeContext> = RefCell::new(ShapeContext::new());
    }
    let font = source.font_ref();
    let mut glyphs = Vec::new();
    let mut width = 0.;
    CONTEXT.with_borrow_mut(|ctx| {
        let mut shaper = ctx
            .builder(font)
            .script(script)
            .direction(if rtl {
                Direction::RightToLeft
            } else {
                Direction::LeftToRight
            })
            .size(px)
            .features(feature.map(|tag| (tag, 1u16)))
            .variations([("wght", weight)])
            .build();
        shaper.add_str(text);
        shaper.shape_with(|cluster| {
            let gap = spacing * text[cluster.source.to_range()].chars().count() as f32;
            let start = width;
            width += cluster.advance() + gap;
            if paint.is_some() {
                // Swash emits logical clusters. Only RTL runs advance from the right,
                // retaining the internal order of base glyphs and their marks.
                let mut x = if rtl { -width } else { start };
                for glyph in cluster.glyphs {
                    glyphs.push((glyph.id, x + glyph.x, -glyph.y));
                    x += glyph.advance;
                }
            }
        });
    });
    if let Some(draw) = paint.as_mut() {
        let coords = Default::default();
        for (id, x, y) in glyphs {
            if let Some(bitmap) = source.rasterize(id, px, weight, &coords) {
                draw(if rtl { width + x } else { x }, y, bitmap);
            }
        }
    }
    Some(width)
}

#[cfg(test)]
mod tests {
    use super::*;
    use paint::GlyphRasterizer;

    #[test]
    fn joining_and_mark_positioning_share_painted_advances() {
        let Some(font) = SystemFont::load() else {
            return;
        };
        if font.font_for('ب').lookup_glyph_index('ا') == 0 || font.font_for('ب').outline.is_none()
        {
            return;
        }
        let mut positions = Vec::new();
        let mut ink = Vec::new();
        let text = "بَب";
        let painted = font
            .shape_run(
                text,
                24.,
                400.,
                0.,
                Some(&mut |x, y, g| {
                    assert!(g.coverage.iter().any(|a| *a != 0));
                    positions.push((x, y));
                    ink.push(g.coverage);
                }),
            )
            .unwrap();
        assert_eq!(font.shape_run(text, 24., 400., 0., None), Some(painted));
        assert_eq!(positions.len(), 3);
        assert!(positions[0].0 > positions[2].0, "{positions:?}");
        // Initial and final beh have different outlines even when a monospace
        // font gives both the same advance as the isolated letter.
        assert!(ink[0] != ink[2], "expected distinct contextual forms");
        let spaced = font.shape_run(text, 24., 400., 1., None).unwrap();
        assert!((spaced - painted - 3.).abs() < 0.01);
    }

    #[test]
    fn bundled_shan_label_shapes_left_to_right_with_matching_advances() {
        let label = "ၽႃႇသႃႇတႆး";
        let face = super::super::bundled::lookup('ၽ').unwrap();
        assert!("ၽႃႇသႃႇတႆးၼႃႈလိၵ်ႈ"
            .chars()
            .all(|ch| face.lookup_glyph_index(ch) != 0));
        let font = SystemFont::from_bytes(
            include_bytes!("../../../desktop/assets/Inter-Regular.ttf").to_vec(),
        )
        .unwrap();
        let mut pos = Vec::new();
        let width = font
            .shape_run(
                label,
                24.,
                400.,
                0.,
                Some(&mut |x, _, glyph| {
                    assert!(glyph.coverage.iter().any(|v| *v > 0));
                    pos.push(x);
                }),
            )
            .unwrap();
        assert!(width > 0. && pos.len() > 2 && pos.first() < pos.last());
        assert_eq!(font.shape_run(label, 24., 400., 0., None), Some(width));
    }

    #[test]
    fn indic_labels_measure_and_paint_with_the_same_advances() {
        for (label, bytes) in [
            (
                "हिन्दी",
                include_bytes!("../../assets/noto-scripts/NotoSansDevanagari-Regular.ttf")
                    .as_slice(),
            ),
            (
                "বাংলা",
                include_bytes!("../../assets/noto-scripts/NotoSansBengali-Regular.ttf").as_slice(),
            ),
        ] {
            let font = SystemFont::from_bytes(bytes.to_vec()).unwrap();
            let mut ink = false;
            let width = font
                .shape_run(
                    label,
                    24.,
                    400.,
                    0.,
                    Some(&mut |_, _, glyph| {
                        ink |= glyph.coverage.iter().any(|v| *v > 0);
                    }),
                )
                .unwrap();
            assert!(ink && width > 0.);
            assert_eq!(font.shape_run(label, 24., 400., 0., None), Some(width));
        }
    }

    #[test]
    fn mixed_direction_text_does_not_reverse_latin_or_digits() {
        let Some(font) = SystemFont::load() else {
            return;
        };
        for text in ["abc", "س 123", "abc س", "س١"] {
            assert!(font.shape_run(text, 16., 400., 0., None).is_none());
        }
    }
}
