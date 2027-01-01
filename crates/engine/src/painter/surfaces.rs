//! Split the existing painter stream at independent stacking contexts. The base
//! stays opaque. Subsequent runs start on transparent black, so paint's source-over
//! operations leave premultiplied sRGB in them.
use super::*;

#[derive(Default)]
pub struct PageLayers {
    pub scroll: [i32; 2],
    pub overlays: Vec<PageSurface>,
}

pub struct PageSurface {
    /// Stable DOM identity for matching textures across stacking-order changes.
    /// Anonymous paint runs carry no identity. Always validate their pixels.
    pub node: Option<usize>,
    pub bitmap: Framebuffer,
    /// Local pixels to viewport pixels, in CSS matrix order.
    pub matrix: [f32; 6],
    pub opacity: f32,
    /// Ancestor clip in viewport pixels, exclusive right and bottom.
    pub clip: [i32; 4],
}

pub(crate) struct Collector<'a> {
    pub styles: &'a HashMap<dom::NodeId, style::ComputedStyle>,
    pub page: &'a mut PageLayers,
    pub base: Option<Framebuffer>,
    pub budget: usize,
}

pub(super) fn viewport(fb: &Framebuffer) -> Rect {
    Rect {
        x: 0,
        y: 0,
        w: fb.width as i32,
        h: fb.height as i32,
    }
}

pub(crate) fn reads_backdrop(b: &layout::LayoutBox) -> bool {
    b.style
        .extras
        .as_deref()
        .is_some_and(|e| e.backdrop_blur > 0. || e.modal_backdrop.is_some())
        || b.children.iter().any(reads_backdrop)
}

impl Collector<'_> {
    // Keep a bounded amount of scratch and retained memory even for a page
    // with thousands of transformed nodes. Remaining boxes paint inline.
    pub(super) fn candidate(&self, b: &layout::LayoutBox) -> bool {
        self.budget > 0
            && self.page.overlays.len() < 32
            && (b.style.opacity < 1.
                || Affine::for_box(b).is_some()
                || b.node
                    .and_then(|id| self.styles.get(&id))
                    .is_some_and(|s| s.position == style::Position::Fixed))
    }

    pub(super) fn push(
        &mut self,
        mut bitmap: Framebuffer,
        xf: Affine,
        opacity: f32,
        clip: Rect,
        node: Option<usize>,
    ) {
        // Trim transparent margins. A translated box then has the same texels
        // and dimensions even when its position within the viewport changes.
        let stride = bitmap.stride as usize;
        let (mut left, mut top, mut right, mut bottom) = (stride, bitmap.height as usize, 0, 0);
        let empty = vec![0; stride];
        for (y, row) in bitmap.pixels.chunks_exact(stride).enumerate() {
            if row == empty {
                continue;
            }
            let mut pixels = row.as_chunks::<4>().0.iter();
            if let Some(x) = pixels.clone().position(|p| p[3] != 0) {
                left = left.min(x);
                right = right.max(pixels.rposition(|p| p[3] != 0).unwrap() + 1);
                top = top.min(y);
                bottom = y + 1;
            }
        }
        if bottom == 0 {
            return;
        }
        let width = (right - left) * 4;
        for y in top..bottom {
            let start = y * stride + left * 4;
            bitmap
                .pixels
                .copy_within(start..start + width, (y - top) * width);
        }
        bitmap.pixels.truncate(width * (bottom - top));
        bitmap.pixels.shrink_to_fit();
        bitmap.width = (right - left) as u32;
        bitmap.height = (bottom - top) as u32;
        bitmap.stride = width as u32;
        bitmap.clip = None;
        let (x, y) = xf.apply(left as f32, top as f32);
        self.page.overlays.push(PageSurface {
            node,
            bitmap,
            matrix: [xf.a, xf.b, xf.c, xf.d, x, y],
            opacity,
            clip: [clip.x, clip.y, clip.x + clip.w, clip.y + clip.h],
        });
    }

    // Preserve arbitrary intervening paint (siblings, ancestor decorations,
    // scrollbars and inspector highlights) at its exact position in the stream.
    pub(super) fn split(&mut self, fb: &mut Framebuffer) {
        // Consecutive promoted siblings need no intermediate texture.
        if self.base.is_some() {
            const ZERO: [u8; 4096] = [0; 4096];
            if fb
                .pixels
                .chunks(ZERO.len())
                .all(|chunk| chunk == &ZERO[..chunk.len()])
            {
                return;
            }
        }
        let mut next = Framebuffer::solid(
            fb.width,
            fb.height,
            Color {
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            },
        );
        next.clip = fb.clip;
        std::mem::swap(fb, &mut next);
        if self.base.is_none() {
            self.base = Some(next)
        } else {
            self.push(next, Affine::translate(0., 0.), 1., viewport(fb), None)
        }
        self.budget = self.budget.saturating_sub(fb.pixels.len());
    }
    pub(crate) fn finish(mut self, fb: &mut Framebuffer) {
        if let Some(base) = self.base.take() {
            let last = std::mem::replace(fb, base);
            self.push(last, Affine::translate(0., 0.), 1., viewport(fb), None);
            fb.clip = None;
        }
    }
}

// Inverse-map the viewport to a finite local raster. For a plain leaf the
// border box suffices, including the parts currently outside an ancestor clip.
pub(super) fn local_bounds(b: &layout::LayoutBox, xf: Affine, fb: &Framebuffer) -> Option<Rect> {
    let mut lo = [f32::INFINITY; 2];
    let mut hi = [f32::NEG_INFINITY; 2];
    for x in [0., fb.width as f32] {
        for y in [0., fb.height as f32] {
            let (u, v) = xf.unmap(x, y)?;
            for (i, p) in [u, v].into_iter().enumerate() {
                lo[i] = lo[i].min(p.floor());
                hi[i] = hi[i].max(p.ceil());
            }
        }
    }
    let (w, h) = (hi[0] - lo[0], hi[1] - lo[1]);
    if !(1.0..=8192.).contains(&w)
        || !(1.0..=8192.).contains(&h)
        || lo.into_iter().any(|v| v.abs() > 1e8)
    {
        return None;
    }
    let mut r = Rect {
        x: lo[0] as i32,
        y: lo[1] as i32,
        w: w as i32,
        h: h as i32,
    };
    if b.children.is_empty()
        && matches!(b.content, layout::BoxContent::Block)
        && b.style
            .extras
            .as_deref()
            .is_none_or(|e| e.box_shadows.is_empty() && e.group_filters.is_none())
    {
        let d = b.dimensions.border_box();
        let leaf = xf_rect(&Affine::translate(0., 0.), d.x, d.y, d.width, d.height);
        // Retain the whole leaf while its edge crosses the viewport.
        if leaf.x >= r.x + r.w
            || leaf.y >= r.y + r.h
            || leaf.x.saturating_add(leaf.w) <= r.x
            || leaf.y.saturating_add(leaf.h) <= r.y
        {
            return None;
        }
        if leaf.w.max(leaf.h) <= 8192 {
            r = leaf;
        }
    }
    (r.w > 0 && r.h > 0).then_some(r)
}
