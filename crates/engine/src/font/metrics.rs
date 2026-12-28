//! Measure positioned outlines without rounding them to a pixel grid.
use super::SystemFont;
use layout::{Rect, TextMetrics};
use swash::{
    shape::ShapeContext,
    text::{Codepoint, Script},
    zeno::{Bounds, Point},
};

impl SystemFont {
    pub(crate) fn text_metrics(&self, text: &str, px: f32, weight: f32) -> Option<TextMetrics> {
        let mut metrics = TextMetrics::default();
        if let Some(line) = self.font.base.horizontal_line_metrics(px) {
            metrics.ascent = line.ascent;
            metrics.descent = -line.descent;
        }
        let mut ink: Option<Bounds> = None;
        let mut ctx = ShapeContext::new();
        let mut rest = text;
        while let Some(first) = rest.chars().next() {
            let face = self.font_for(first);
            let end = rest
                .char_indices()
                .skip(1)
                .find(|(_, ch)| !std::ptr::eq(face, self.font_for(*ch)))
                .map_or(rest.len(), |(i, _)| i);
            let (run, next) = rest.split_at(end);
            rest = next;
            let font = face.outline.as_ref()?.font_ref();
            let script = run
                .chars()
                .map(|ch| ch.script())
                .find(|s| !matches!(s, Script::Common | Script::Inherited))
                .unwrap_or(Script::Latin);
            let mut shaper = ctx
                .builder(font)
                .script(script)
                .size(px)
                .variations([("wght", weight)])
                .build();
            shaper.add_str(run);
            shaper.shape_with(|cluster| {
                let whitespace = run[cluster.source.to_range()]
                    .chars()
                    .all(char::is_whitespace);
                for glyph in cluster.glyphs {
                    if glyph.id >= face.base.glyph_count() {
                        continue;
                    }
                    let b = face.base.metrics_indexed(glyph.id, px).bounds;
                    if !whitespace && b.width > 0. && b.height > 0. {
                        let min = Point::new(metrics.width + glyph.x + b.xmin, glyph.y + b.ymin);
                        let max = Point::new(min.x + b.width, min.y + b.height);
                        ink = Some(match ink {
                            None => Bounds::new(min, max),
                            Some(old) => Bounds::from_points([old.min, old.max, min, max]),
                        });
                    }
                    metrics.width += glyph.advance;
                }
            });
        }
        metrics.ink = ink.map(|b| Rect {
            x: b.min.x,
            y: -b.max.y,
            width: b.max.x - b.min.x,
            height: b.max.y - b.min.y,
        });
        Some(metrics)
    }
}
