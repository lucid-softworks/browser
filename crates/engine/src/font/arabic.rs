//! Shape a single Arabic text run after line breaking, keeping DOM text logical.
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
    mut paint: Option<&mut dyn FnMut(f32, f32, GlyphBitmap)>,
) -> Option<f32> {
    if text.is_ascii() {
        return None;
    }
    let first = text.chars().find(|ch| ch.script() == Script::Arabic)?;
    let face = family.font_for(first);
    let source = face.outline.as_ref()?;
    // Leave mixed-direction and multi-face runs to the ordinary path.
    if !text.chars().all(|ch| {
        matches!(
            ch.script(),
            Script::Arabic | Script::Inherited | Script::Common
        ) && !ch.is_numeric()
            && face.base.has_glyph(ch)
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
            .script(Script::Arabic)
            .direction(Direction::RightToLeft)
            .size(px)
            .variations([("wght", weight)])
            .build();
        shaper.add_str(text);
        shaper.shape_with(|cluster| {
            let gap = spacing * text[cluster.source.to_range()].chars().count() as f32;
            width += cluster.advance() + gap;
            if paint.is_some() {
                // Swash emits logical clusters. Place each from the right edge,
                // retaining the internal order of base glyphs and their marks.
                let mut x = -width;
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
                draw(width + x, y, bitmap);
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
        if !font.font_for('ب').base.has_glyph('ا') || font.font_for('ب').outline.is_none() {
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
    fn mixed_direction_text_does_not_reverse_latin_or_digits() {
        let Some(font) = SystemFont::load() else {
            return;
        };
        for text in ["abc", "س 123", "abc س", "س١"] {
            assert!(font.shape_run(text, 16., 400., 0., None).is_none());
        }
    }
}
