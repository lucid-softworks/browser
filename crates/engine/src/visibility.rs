//! Remember the last rendered size of auto content as it scrolls above the page.
use crate::*;

#[derive(Clone, Copy)]
pub(super) struct AutoBox {
    id: dom::NodeId,
    bottom: f32,
    clip_bottom: Option<f32>,
    size: (f32, f32),
}

impl AutoBox {
    fn outside(&self, top: f32, height: f32) -> bool {
        // A scroller clips the expanded root intersection at its own edge.
        self.clip_bottom.is_some_and(|edge| edge <= top) || self.bottom + height * 1.5 <= top
    }
}

pub(super) fn collect(
    root: &layout::LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    scale: f32,
) -> Vec<AutoBox> {
    fn visit(
        b: &layout::LayoutBox,
        styles: &HashMap<dom::NodeId, style::ComputedStyle>,
        scale: f32,
        clip_bottom: Option<f32>,
        out: &mut Vec<AutoBox>,
    ) {
        if let Some(layout::BoxOrigin::Element(id)) = b.origin() {
            if let Some(cs) = styles.get(&id) {
                if matches!(
                    cs.position,
                    style::Position::Fixed | style::Position::Sticky
                ) {
                    return;
                }
                if cs
                    .extra_properties
                    .get("content-visibility")
                    .is_some_and(|v| v == "auto")
                    && matches!(b.content, layout::BoxContent::Block)
                {
                    let r = b.dimensions.border_box();
                    let c = b.dimensions.content;
                    out.push(AutoBox {
                        id,
                        bottom: r.y + r.height,
                        clip_bottom,
                        size: (c.width / scale, c.height / scale),
                    });
                }
            }
        }
        let clip_bottom = if b.style.overflow_clip_axes()[1] {
            let clip = b.dimensions.padding_box();
            let edge = clip.y + clip.height;
            Some(clip_bottom.map_or(edge, |outer| edge.min(outer)))
        } else {
            clip_bottom
        };
        for child in &b.children {
            visit(child, styles, scale, clip_bottom, out);
        }
    }
    let mut out = vec![];
    visit(root, styles, scale, None, &mut out);
    out
}

// Choose an in-flow box intersecting the viewport. Prefer a descendant
// over a container whose top may be hundreds of lines above the viewport.
fn anchor(
    b: &layout::LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    top: f32,
    bottom: f32,
) -> Option<(dom::NodeId, f32)> {
    let r = b.dimensions.border_box();
    let mut candidate = None;
    if let Some(layout::BoxOrigin::Element(id)) = b.origin() {
        if let Some(cs) = styles.get(&id) {
            if matches!(
                cs.position,
                style::Position::Fixed | style::Position::Sticky | style::Position::Absolute
            ) || cs
                .extra_properties
                .get("overflow-anchor")
                .is_some_and(|v| v == "none")
            {
                return None;
            }
            if r.y < bottom && r.y + r.height > top && r.width > 0. && r.height > 0. {
                candidate = Some((id, r.y));
            }
        }
    }
    b.children
        .iter()
        .find_map(|c| anchor(c, styles, top, bottom))
        .or(candidate)
}

fn find_top(b: &layout::LayoutBox, id: dom::NodeId) -> Option<f32> {
    if b.origin() == Some(layout::BoxOrigin::Element(id)) {
        return Some(b.dimensions.border_box().y);
    }
    b.children.iter().find_map(|c| find_top(c, id))
}

fn contains_focus(doc: &dom::Document, id: dom::NodeId, mut focus: Option<dom::NodeId>) -> bool {
    while let Some(node) = focus.filter(|n| n.0 < doc.len()) {
        if node == id {
            return true;
        }
        focus = doc.get(node).parent;
    }
    false
}

pub(super) fn apply_skipped(
    styles: &mut HashMap<dom::NodeId, style::ComputedStyle>,
    skipped: &mut HashMap<dom::NodeId, (f32, f32)>,
    doc: &dom::Document,
    focus: Option<dom::NodeId>,
) -> Vec<(dom::NodeId, style::ComputedStyle)> {
    let mut saved = Vec::with_capacity(skipped.len());
    skipped.retain(|&id, size| {
        let Some(cs) = styles.get_mut(&id) else {
            return false;
        };
        if cs.display_none
            || !cs
                .extra_properties
                .get("content-visibility")
                .is_some_and(|v| v == "auto")
            || contains_focus(doc, id, focus)
        {
            return false;
        }
        saved.push((id, cs.clone()));
        cs.extra_properties
            .insert("content-visibility".into(), "hidden".into());
        cs.contain_width = true;
        cs.contain_height = true;
        cs.contain_intrinsic_width = Some(size.0);
        cs.contain_intrinsic_height = Some(size.1);
        true
    });
    saved
}

impl Engine {
    pub(super) fn update_auto_visibility(&mut self, dw: u32, dh: u32, header: f32) -> bool {
        let Some(cache) = &mut self.layout_cache else {
            return false;
        };
        let top = cache.clamp_scroll_y(self.scroll_y);
        let height = dh as f32 - header;
        let LoadState::Loaded { doc: Some(doc), .. } = &self.state else {
            return false;
        };
        let mut changed = false;
        for b in &cache.auto_boxes {
            if b.outside(top, height) && !contains_focus(doc, b.id, self.focused_node) {
                self.skipped_content.entry(b.id).or_insert_with(|| {
                    changed = true;
                    b.size
                });
            } else {
                changed |= self.skipped_content.remove(&b.id).is_some();
            }
        }
        if !changed {
            return false;
        }
        let reference = anchor(&cache.root, &cache.styles, top, top + height);
        let styles = std::mem::take(&mut cache.styles);
        let dark = cache.root_scheme_dark;
        self.rebuild_boxes(dw, dh, header, Some((styles, dark)));
        if let Some(cache) = &self.layout_cache {
            if let Some((id, old)) = reference {
                if let Some(new) = find_top(&cache.root, id) {
                    self.scroll_y = cache.clamp_scroll_y((top + new.round() - old.round()).max(0.));
                }
            }
        }
        true
    }
}
