//! Embedded color fallback shared by text measurement and painting.
use icu_properties::{
    props::{Emoji, EmojiPresentation},
    CodePointSetData,
};
use paint::{Color, Framebuffer};
use std::{cell::RefCell, sync::OnceLock};
use swash::{
    scale::{ScaleContext, StrikeWith},
    shape::ShapeContext,
    FontRef,
};
use unicode_segmentation::UnicodeSegmentation;

fn face() -> FontRef<'static> {
    static FONT: OnceLock<FontRef<'static>> = OnceLock::new();
    *FONT.get_or_init(|| {
        FontRef::from_index(
            include_bytes!("../../assets/noto-emoji/NotoColorEmoji.ttf"),
            0,
        )
        .expect("bundled Noto Color Emoji")
    })
}

fn glyph(cluster: &str) -> Option<u16> {
    let first = cluster.chars().next()?;
    if cluster.contains('\u{fe0e}') || !CodePointSetData::new::<Emoji>().contains(first) {
        return None;
    }
    // Preserve ordinary digits, punctuation and text symbols unless the
    // sequence explicitly requests emoji presentation.
    if !CodePointSetData::new::<EmojiPresentation>().contains(first)
        && first <= '\u{ffff}'
        && !cluster.contains(['\u{fe0f}', '\u{20e3}', '\u{200d}'])
    {
        return None;
    }
    thread_local! { static SHAPER: RefCell<ShapeContext> = RefCell::new(ShapeContext::new()); }
    SHAPER.with_borrow_mut(|ctx| {
        let mut shaper = ctx.builder(face()).build();
        // Noto's keycap ligatures are keyed by the base and enclosing
        // mark. The optional presentation selector has already done its job.
        if first.is_ascii() && cluster.ends_with('\u{20e3}') {
            shaper.add_str(&cluster.replace('\u{fe0f}', ""));
        } else {
            shaper.add_str(cluster);
        }
        let mut id = None;
        let mut count = 0;
        shaper.shape_with(|c| {
            for g in c.glyphs {
                id = Some(g.id);
                count += 1;
            }
        });
        id.filter(|&g| count == 1 && g != 0)
    })
}

/// Keep normal text together for kerning and shaping. Only split at
/// supported grapheme boundaries, so a flag or ZWJ sequence occupies one em.
pub(crate) fn runs(text: &str, mut visit: impl FnMut(&str, Option<u16>)) {
    if text.is_ascii() {
        visit(text, None);
        return;
    }
    let mut start = 0;
    for (i, cluster) in text.grapheme_indices(true) {
        if let Some(id) = glyph(cluster) {
            if i > start {
                visit(&text[start..i], None);
            }
            visit(cluster, Some(id));
            start = i + cluster.len();
        }
    }
    if start < text.len() {
        visit(&text[start..], None);
    }
}

pub(crate) fn draw(fb: &mut Framebuffer, id: u16, x: f32, baseline: f32, px: f32, alpha: u8) {
    if alpha == 0 || px <= 0. || !px.is_finite() {
        return;
    }
    thread_local! { static SCALE: RefCell<ScaleContext> = RefCell::new(ScaleContext::new()); }
    // Bound scratch allocations even when CSS requests an enormous size.
    let size = px.clamp(1., 128.);
    SCALE.with_borrow_mut(|ctx| {
        let mut scaler = ctx.builder(face()).size(size).build();
        let Some(image) = scaler.scale_color_bitmap(id, StrikeWith::BestFit) else {
            return;
        };
        let p = image.placement;
        let scale = px / size;
        let w = (p.width as f32 * scale).round() as i32;
        let h = (p.height as f32 * scale).round() as i32;
        let left = (x + (px - w as f32) * 0.5).round() as i32;
        let top = (baseline - px * 0.3 - h as f32 * 0.5).round() as i32;
        for y in top.max(0)..top.saturating_add(h).min(fb.height as i32) {
            for x in left.max(0)..left.saturating_add(w).min(fb.width as i32) {
                let row = (y - top) as usize * p.height as usize / h as usize;
                let col = (x - left) as usize * p.width as usize / w as usize;
                let i = (row * p.width as usize + col) * 4;
                let rgba = &image.data[i..i + 4];
                fb.blend_coverage(
                    x,
                    y,
                    rgba[3],
                    Color {
                        r: rgba[0],
                        g: rgba[1],
                        b: rgba[2],
                        a: alpha,
                    },
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_color_sequences() {
        for cluster in ["🌈", "🛠", "⭐", "👤", "🐷", "🏳️‍🌈", "👩🏽‍💻", "🇬🇧", "❤️", "1️⃣"]
        {
            let mut fb = Framebuffer::new(32, 32);
            draw(
                &mut fb,
                glyph(cluster).unwrap_or_else(|| panic!("{cluster}")),
                0.,
                26.,
                32.,
                255,
            );
            let (pixels, _) = fb.pixels.as_chunks::<4>();
            assert!(
                pixels.iter().any(|[r, g, b, _]| r != g || g != b),
                "{cluster}"
            );
        }
        let mut parts = vec![];
        runs("AV1#©❤︎🙂ok", |s, id| {
            parts.push((s.to_owned(), id.is_some()))
        });
        assert_eq!(
            parts,
            [
                ("AV1#©❤︎".into(), false),
                ("🙂".into(), true),
                ("ok".into(), false)
            ]
        );
    }
}
