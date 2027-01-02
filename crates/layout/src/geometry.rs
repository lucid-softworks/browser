use crate::svg::geometry::Affine;
use crate::{LayoutBox, Rect};
use std::collections::HashMap;

/// Gather used margins and measured grid tracks for CSSOM in one traversal.
pub fn collect_used_geometry(
    b: &LayoutBox,
    out: &mut HashMap<usize, [f32; 4]>,
    tracks: &mut HashMap<usize, [crate::UsedGridAxis; 2]>,
    paddings: &mut HashMap<usize, [f32; 4]>,
    inv: f32,
) {
    if let (Some(node), Some(grid)) = (b.node, &b.grid_geometry) {
        tracks.insert(
            node.0,
            std::array::from_fn(|i| crate::UsedGridAxis {
                scroll_extent: {
                    let pad = b.dimensions.padding;
                    let horizontal =
                        (i == 0) == (grid.writing_mode == style::WritingMode::HorizontalTb);
                    let padding = if horizontal {
                        pad.left + pad.right
                    } else {
                        pad.top + pad.bottom
                    };
                    (grid.track_end[i] + padding) * inv
                },
                sizes: grid.tracks[i].iter().map(|size| size * inv).collect(),
                subgrid: grid.subgrid[i],
                implicit_before: grid.implicit_before[i],
                repetitions: grid.repetitions[i],
            }),
        );
    }
    if let Some(node) = b.node {
        let p = b.dimensions.padding;
        if p.top != 0. || p.right != 0. || p.bottom != 0. || p.left != 0. {
            paddings.entry(node.0).or_insert([
                p.top * inv,
                p.right * inv,
                p.bottom * inv,
                p.left * inv,
            ]);
        }
    }
    if let (Some(node), Some(margins)) = (b.node, b.used_margins) {
        out.entry(node.0).or_insert(margins);
    }
    for c in &b.children {
        collect_used_geometry(c, out, tracks, paddings, inv);
    }
}

/// Move only the caret, leaving the original text runs intact for shaping and hit testing.
/// Layout emits the focused control's caret after its value, which is also the fallback
/// when no selection is available or the offset is past the last rendered character.
pub fn position_control_caret(
    root: &mut LayoutBox,
    doc: &dom::Document,
    id: dom::NodeId,
    mut offset: usize,
    measurer: &dyn crate::TextMeasurer,
) {
    use crate::BoxContent;
    // Password text has one bullet per Unicode scalar, even for surrogate pairs.
    let dom::NodeData::Element(el) = &doc.get(id).data else {
        return;
    };
    if let Some(value) = el.current_value() {
        let prefix = char_prefix(value, offset);
        if prefix.len() == value.len() {
            return;
        }
        if el
            .attrs
            .get("type")
            .is_some_and(|ty| ty.eq_ignore_ascii_case("password"))
        {
            offset = prefix.chars().count();
        }
    }
    let mut pending = vec![root];
    let mut position = None;
    while let Some(b) = pending.pop() {
        if b.node == Some(id) {
            match &b.content {
                BoxContent::Text(text) if position.is_none() => {
                    let prefix = char_prefix(text, offset);
                    if prefix.len() < text.len() {
                        let style = &b.style;
                        let advance = crate::run_width(measurer, prefix, style);
                        position = Some((b.dimensions.content.x + advance, b.dimensions.content.y));
                    } else {
                        offset -= text.encode_utf16().count();
                    }
                }
                BoxContent::Caret => {
                    if let Some((x, y)) = position {
                        b.dimensions.content.x = x;
                        b.dimensions.content.y = y + b.dimensions.margin.top;
                    }
                    return;
                }
                _ => {}
            }
        }
        pending.extend(b.children.iter_mut().rev());
    }
}

fn char_prefix(text: &str, mut units: usize) -> &str {
    for (i, ch) in text.char_indices() {
        if units < ch.len_utf16() {
            return &text[..i];
        }
        units -= ch.len_utf16();
    }
    text
}

#[derive(Clone, Copy, Default)]
struct OverflowClips {
    sticky: bool,
    absolute: bool,
}

/// Positioned overlays can participate in the paint order of their nearest
/// stacking context. Coordinates are absolute after layout. Move the whole
/// subtree so hit testing and painting use the same order.
pub(crate) fn order_for_paint(
    root: &mut LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    doc: &dom::Document,
) {
    // Modal dialogs and showing popovers form independent stacking contexts above all author
    // z-indices. Extract them before sorting so ancestor clips and transforms
    // do not apply, then append in opening order for both paint and input.
    let mut layer = Vec::new();
    if !doc.open_popovers.is_empty()
        || !doc.modal_dialogs.is_empty()
        || doc.fullscreen_element.is_some()
    {
        collect_top_layer(root, doc, &mut layer);
        layer.sort_by_key(|(index, _)| *index);
    }
    order_context(root, styles);
    for (_, mut panel) in layer {
        order_context(&mut panel, styles);
        // Absolute backdrops follow the initial containing block, which
        // excludes root gutters. Fixed backdrops cover the whole viewport.
        if crate::style_of(&panel, styles).is_some_and(|s| s.absolute_backdrop) {
            if let Some(color) = panel
                .style
                .extras
                .as_deref_mut()
                .and_then(|e| e.modal_backdrop.take())
            {
                let mut rect = root.dimensions.content;
                let (_, height, _) = style::viewport_metrics();
                rect.height = height;
                let mut backdrop =
                    LayoutBox::new(crate::BoxContent::Block, crate::PaintStyle::default(), None);
                backdrop.dimensions.content = rect;
                backdrop.style.background_color = Some((color.r, color.g, color.b));
                backdrop.style.background_alpha = color.a;
                root.children.push(backdrop);
            }
        }
        root.children.push(panel);
    }
}

fn collect_top_layer(
    parent: &mut LayoutBox,
    doc: &dom::Document,
    layer: &mut Vec<(usize, LayoutBox)>,
) {
    for i in (0..parent.children.len()).rev() {
        let child = &mut parent.children[i];
        collect_top_layer(child, doc, layer);
        if let Some(index) = child.node.and_then(|id| {
            if doc.fullscreen_element == Some(id) {
                return Some(usize::MAX);
            }
            doc.open_popovers.get_index_of(&id).or_else(|| {
                doc.modal_dialogs
                    .get_index_of(&id)
                    .map(|i| i + doc.open_popovers.len())
            })
        }) {
            layer.push((index, parent.children.remove(i)));
        }
    }
}

/// Effects establish an atomic stacking context even when their visual
/// result is identity (for example, a zero-radius blur).
pub(crate) fn effect_context(s: &style::ComputedStyle) -> bool {
    let props = &s.extra_properties;
    s.opacity < 1.
        || s.transform.is_some()
        || s.translate.is_some()
        || s.mask_image.is_some()
        || [
            "filter",
            "backdrop-filter",
            "clip-path",
            "perspective",
            "rotate",
            "scale",
        ]
        .iter()
        .any(|key| props.get(*key).is_some_and(|v| v != "none"))
        || props.get("isolation").is_some_and(|v| v == "isolate")
        || props.get("mix-blend-mode").is_some_and(|v| v != "normal")
        || props.get("contain").is_some_and(|v| {
            v.split_whitespace()
                .any(|t| matches!(t, "layout" | "paint" | "content" | "strict"))
        })
        || props.get("will-change").is_some_and(|v| {
            v.split(',').any(|t| {
                matches!(
                    t.trim(),
                    "opacity"
                        | "transform"
                        | "filter"
                        | "backdrop-filter"
                        | "clip-path"
                        | "perspective"
                        | "rotate"
                        | "scale"
                        | "translate"
                        | "mask"
                        | "mix-blend-mode"
                        | "isolation"
                )
            })
        })
}

fn order_context(root: &mut LayoutBox, styles: &HashMap<dom::NodeId, style::ComputedStyle>) {
    order_subtree(
        root,
        styles,
        true,
        OverflowClips::default(),
        (&mut Vec::new(), &mut Vec::new()),
        None,
        (0., 0., None),
    );
}

fn order_subtree(
    boxx: &mut LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    is_context: bool,
    clips: OverflowClips,
    (overlays, clipped): (&mut Vec<LayoutBox>, &mut Vec<LayoutBox>),
    mut escape: Option<&mut Vec<LayoutBox>>,
    (mut dx, mut dy, inline_bottom): (f32, f32, Option<f32>),
) {
    use style::{Display, Position};
    // Resolve translations once, after normal flow has determined the border box.
    // Shifting the entire subtree, including its transform origins, keeps painting,
    // CSSOM geometry and pointer targeting in the same coordinate space.
    if let Some(extras) = boxx.style.extras.as_deref_mut() {
        if let Some(matrix) = extras.transform.as_mut() {
            let border = boxx.dimensions.border_box();
            let [xx, yx, xy, yy] = extras.transform_percent;
            dx += matrix[4] + xx * border.width + xy * border.height;
            dy += matrix[5] + yx * border.width + yy * border.height;
            matrix[4] = 0.;
            matrix[5] = 0.;
        }
    }
    if dx != 0. || dy != 0. {
        translate_box(boxx, dx, dy);
    }
    let item_parent = boxx.node.and_then(|id| styles.get(&id)).is_some_and(|s| {
        matches!(
            s.display,
            Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid
        )
    });
    // An anonymous wrapper groups inline runs between block siblings,
    // but the enclosing block still limits a sticky inline's movement.
    let bottom =
        inline_bottom.unwrap_or(boxx.dimensions.content.y + boxx.dimensions.content.height);
    let positioned_parent = crate::position_of(boxx, styles) != Position::Static;
    // A positioned clip contains absolute descendants. Collect overlays here
    // so they can stack across siblings without escaping the padding box.
    // Static clips may sit between an absolute box and its containing block.
    let collect_here = is_context || (positioned_parent && boxx.style.has_overflow_clip());
    let sticky = clips.sticky || boxx.style.has_overflow_clip();
    let clips = OverflowClips {
        sticky,
        absolute: clips.absolute || (sticky && positioned_parent),
    };
    // A new collection point already preserves the outer clips.
    let descendant_clips = if collect_here {
        OverflowClips::default()
    } else {
        clips
    };
    // Absolute descendants of static wrappers participate in the positioned
    // paint order of their containing block. Otherwise sorting a static
    // wrapper before a fixed backdrop hides even its later positioned content.
    let mut index = 0;
    while index < boxx.children.len() {
        let child = &mut boxx.children[index];
        let style = crate::style_of(child, styles);
        child.stacked_item = item_parent
            && style.is_some_and(|s| {
                matches!(s.position, Position::Static | Position::Relative) && s.z_index.is_some()
            });
        // The document element owns the root stacking context. Its
        // descendants cannot paint behind its background or borders.
        let boundary =
            (is_context && boxx.node.is_none() && matches!(boxx.content, crate::BoxContent::Block))
                || style.is_some_and(|s| {
                    matches!(s.position, Position::Fixed | Position::Sticky)
                        || ((s.position != Position::Static || item_parent) && s.z_index.is_some())
                        || effect_context(s)
                });
        // A static scrollport between an absolute box and its containing
        // block must not clip it. Collect such boxes just outside the first
        // intervening clip, preserving any clip on the containing block.
        let position = crate::position_of(child, styles);
        let mut escaped = Vec::new();
        let child_escape = if boundary || position != Position::Static {
            None
        } else if escape.is_some() {
            escape.as_deref_mut()
        } else if child.style.has_overflow_clip() || positioned_parent {
            Some(&mut escaped)
        } else {
            None
        };
        let mut lifted = Vec::new();
        // Keep a separate destination at the innermost overflow clip.
        // An absolute overlay whose containing block is inside the clip
        // can stack above later sections, but must stay under that clip.
        let mut local = Vec::new();
        let line_wrapper = !item_parent && matches!(child.content, crate::BoxContent::Anonymous);
        order_subtree(
            child,
            styles,
            boundary,
            descendant_clips,
            (
                if collect_here { &mut lifted } else { overlays },
                if boxx.style.has_overflow_clip() || is_context {
                    &mut local
                } else {
                    clipped
                },
            ),
            child_escape,
            (dx, dy, line_wrapper.then_some(bottom)),
        );
        // A positive z-index can lift a sticky box out of its containing
        // block. Record its limit before the paint tree loses that ancestry.
        if position == Position::Sticky {
            let mb = child.dimensions.margin_box();
            child.sticky_travel = (bottom - mb.y - mb.height).max(0.);
        }
        // Overflow alone does not trap viewport-fixed overlays. Forward them
        // to the stacking context even when other overlays stay in this clip.
        if collect_here && !is_context {
            for overlay in lifted.drain(..) {
                if crate::position_of(&overlay, styles) == Position::Fixed {
                    overlays.push(overlay);
                } else {
                    escaped.push(overlay);
                }
            }
        }
        lifted.append(&mut local);
        if !collect_here
            && position == Position::Absolute
            && clips.absolute
            && style.is_some_and(|s| s.z_index.unwrap_or(0) > 0)
        {
            clipped.push(boxx.children.remove(index));
            continue;
        }
        // Nonzero stack levels participate in the nearest stacking context.
        // A positioned ancestor with z-index:auto does not trap a negative
        // descendant above its own background.
        if !is_context
            && style.is_some_and(|s| {
                (s.position == Position::Fixed
                    || (s.position == Position::Absolute && !clips.absolute)
                    || ((matches!(s.position, Position::Sticky | Position::Relative)
                        || child.stacked_item)
                        && !clips.sticky))
                    // Intervening blocks of a split inline stay with
                    // their originating link's in-flow hit region.
                    && (s.z_index.unwrap_or(0) > 0
                        || (s.z_index.unwrap_or(0) < 0 && child.split_inline_parent.is_none()))
            })
        {
            overlays.push(boxx.children.remove(index));
            continue;
        }
        // Fixed boxes at stack level zero paint above ordinary flow, even
        // through floats and static wrappers. Keep their tree order alongside
        // other positioned children of a positioned ancestor. Overflow alone
        // cannot clip a viewport-fixed box.
        if !is_context
            && position == Position::Fixed
            && style.is_some_and(|s| s.z_index.unwrap_or(0) == 0)
        {
            if clips.sticky || (!positioned_parent && escape.is_none()) {
                overlays.push(boxx.children.remove(index));
                continue;
            }
            if let Some(target) = escape.as_deref_mut() {
                target.push(boxx.children.remove(index));
                continue;
            }
        }
        if position == Position::Absolute {
            if let Some(target) = escape.as_deref_mut() {
                target.push(boxx.children.remove(index));
                continue;
            }
            // With only static wrappers up to the initial containing block,
            // collect level-zero absolute boxes alongside fixed backdrops.
            // Without a previously lifted fixed sibling, keep the box
            // beside its positioned siblings and any descendants escaping
            // intervening overflow clips, preserving tree order at level zero.
            if !is_context
                && !positioned_parent
                && !clips.absolute
                && style.is_some_and(|s| s.z_index.unwrap_or(0) == 0)
                && overlays.iter().any(|overlay| {
                    crate::position_of(overlay, styles) == Position::Fixed
                        && crate::style_of(overlay, styles)
                            .is_some_and(|s| s.z_index.unwrap_or(0) == 0)
                })
            {
                overlays.push(boxx.children.remove(index));
                continue;
            }
        }
        // Insert after the originating branch so the stable sort retains
        // tree order for overlays at equal stack levels.
        index += 1;
        let count = lifted.len() + escaped.len();
        if count != 0 {
            boxx.children
                .splice(index..index, lifted.into_iter().chain(escaped));
            index += count;
        }
    }
    // Measure before scrolling translates the descendants. A nested clip
    // owns its own overflow, just as it does for document scroll width.
    if boxx.style.clips_overflow
        && matches!(boxx.content, crate::BoxContent::Block)
        && crate::style_of(boxx, styles).is_some_and(|cs| {
            matches!(cs.get_property("overflow-x").as_str(), "auto" | "scroll")
                && !cs
                    .extra_properties
                    .get("scrollbar-width")
                    .is_some_and(|v| v == "none")
        })
    {
        let port = boxx.dimensions.padding_box();
        let cs = crate::style_of(boxx, styles).unwrap();
        let gutter = cs.scrollbar_gutters(false, boxx.style.auto_scrollbar);
        let reversed = if cs.writing_mode == style::WritingMode::HorizontalTb {
            cs.used_direction() == style::Direction::Rtl
        } else {
            cs.writing_mode.block_reversed()
        };
        // A reverse scrollport starts at its right client edge and
        // exposes overflow to its left, including positioned children.
        let edge = port.x + port.width - gutter.right;
        let client = (port.width - gutter.left - gutter.right).max(0.);
        let basis = if reversed { client } else { edge };
        // Include unoccupied grid tracks and end padding in the
        // scroll range, even if the last item ends before the track.
        let track_overflow = boxx.grid_geometry.as_ref().map_or(0., |grid| {
            grid.physical_track_end()[0] - boxx.dimensions.content.width
                + gutter.left
                + gutter.right
        });
        let range = (overflow_right(boxx, styles, basis, reversed.then_some(edge)) - basis)
            .max(track_overflow);
        if let Some(extras) = boxx.style.extras.as_deref_mut() {
            extras.horizontal_scroll =
                (range > 1.).then_some((range, if reversed { range } else { 0. }));
        }
    }
    let phases =
        !item_parent && boxx.children.len() > 1 && separate_overlapping_foregrounds(boxx, styles);
    // Record this after lifting overlays so it reflects the final paint tree.
    let border = boxx.dimensions.border_box();
    boxx.may_overflow_vertically = boxx.children.iter().any(|child| {
        let rect = child.dimensions.border_box();
        child.may_overflow_vertically
            || rect.y < border.y
            || rect.y + rect.height > border.y + border.height
            || crate::is_out_of_flow(child, styles)
    });
    // A zero-height text wrapper only needs to move above an actual
    // float. Otherwise consecutive overflowing lines retain tree order,
    // even when one is nested inside another transparent block.
    let float_layer = |child: &LayoutBox, cs: &style::ComputedStyle| {
        cs.float != style::Float::None
            || (cs.display == Display::Block
                && child.dimensions.border_box().height == 0.
                && !child.style.clips_overflow
                && child
                    .children
                    .iter()
                    .any(|descendant| crate::float_of(descendant, styles) != style::Float::None))
    };
    let has_float = !item_parent
        && boxx.children.len() > 1
        && boxx
            .children
            .iter()
            .any(|b| crate::style_of(b, styles).is_some_and(|cs| float_layer(b, cs)));
    boxx.children.sort_by_key(|child| {
        // Generated text keeps its originating element's ID for hit
        // testing. It paints with the other inline foregrounds even if
        // that element establishes a block formatting context.
        if phases
            && matches!(
                child.content,
                crate::BoxContent::Text(_) | crate::BoxContent::Marker(_)
            )
        {
            return (1, 2);
        }
        let Some(cs) = crate::style_of(child, styles) else {
            return if phases && inline_paint(child) {
                (1, 2)
            } else {
                (1, 0)
            };
        };
        // An explicit stack level applies to flex and grid items even
        // when they are statically positioned.
        if cs.position == Position::Static && !child.stacked_item {
            // A transformed or filtered element paints at stack level zero,
            // above ordinary flow. Static non-items still ignore z-index.
            if effect_context(cs) {
                (2, 0)
            } else if has_float && float_layer(child, cs) {
                // A float can protrude from an otherwise empty wrapper.
                // Keep it above following block backgrounds for hit testing.
                (1, 1)
            } else if phases
                && child.children.is_empty()
                && child.style.background_color.is_none()
                && child
                    .style
                    .extras
                    .as_ref()
                    .is_some_and(|e| e.outline.is_some())
            {
                // Outlines may be drawn after inline foregrounds (§E.2).
                (1, 3)
            } else if (phases
                && matches!(
                    cs.display,
                    Display::Inline
                        | Display::InlineBlock
                        | Display::InlineFlex
                        | Display::InlineGrid
                ))
                || (has_float
                    && child.dimensions.border_box().height == 0.
                    && !child.style.clips_overflow
                    && child.children.iter().any(|b| {
                        matches!(
                            b.content,
                            crate::BoxContent::Image(_) | crate::BoxContent::Text(_)
                        )
                    }))
            {
                // Inline content paints above the float phase.
                (1, 2)
            } else {
                (1, 0)
            }
        } else {
            let z = cs.z_index.unwrap_or(0);
            (if z < 0 { 0 } else { 2 }, z)
        }
    });
}

fn inline_paint(b: &LayoutBox) -> bool {
    matches!(
        b.content,
        crate::BoxContent::Text(_) | crate::BoxContent::Marker(_)
    ) || b.style.is_iframe
        || (matches!(b.content, crate::BoxContent::Anonymous) && !b.anonymous_table)
}

/// In-flow descendants with negative margins can project above a
/// transparent wrapper, including a wrapper with zero used height.
fn flow_paint_bounds(
    child: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> (f32, f32, bool) {
    let rect = child.dimensions.border_box();
    let mut top = rect.y;
    let mut bottom = rect.y + rect.height;
    let mut paints = crate::style_of(child, styles).is_some_and(|s| {
        s.float != style::Float::None
            || (s.display == style::Display::Block
                && (child.style.background_color.is_some()
                    || child.dimensions.border != crate::Edges::default()))
    });
    if child.may_overflow_vertically && !child.style.clips_overflow {
        for nested in &child.children {
            if crate::position_of(nested, styles) == style::Position::Static {
                let (y, end, ink) = flow_paint_bounds(nested, styles);
                top = top.min(y);
                bottom = bottom.max(end);
                paints |= ink;
            }
        }
    }
    (top, bottom, paints)
}

/// CSS 2 Appendix E paints in-flow block backgrounds, then floats, then
/// inline foregrounds. Preserve the ordinary tree when those phases cannot
/// overlap. Positions are already absolute at this point.
fn separate_overlapping_foregrounds(
    parent: &mut LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> bool {
    let mut bottom = f32::NEG_INFINITY;
    let mut paint_bottom = f32::NEG_INFINITY;
    let overlaps = parent.children.iter().any(|child| {
        if child.stacked_item || crate::position_of(child, styles) != style::Position::Static {
            return false;
        }
        let (top, end, paints) = flow_paint_bounds(child, styles);
        let overlaps = top < paint_bottom || (paints && top < bottom);
        bottom = bottom.max(end);
        if paints {
            paint_bottom = paint_bottom.max(end);
        }
        overlaps
    });
    if !overlaps {
        return false;
    }
    // Insert lifted foregrounds immediately after their original branch.
    // The stable phase sort then preserves source order at each stack level.
    let mut ordered = Vec::with_capacity(parent.children.len());
    for mut child in parent.children.drain(..) {
        let mut foreground = Vec::new();
        collect_foregrounds(&mut child, styles, &mut foreground);
        ordered.push(child);
        ordered.append(&mut foreground);
    }
    parent.children = ordered;
    true
}

fn collect_foregrounds(
    block: &mut LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    foreground: &mut Vec<LayoutBox>,
) {
    use style::{Display, Float, Position};
    let Some(cs) = crate::style_of(block, styles) else {
        return;
    };
    // Static grid and flex items with a stack level paint atomically.
    // Their text must remain above their own background after lifting.
    if block.stacked_item
        || cs.display != Display::Block
        || cs.position != Position::Static
        || effect_context(cs)
    {
        return;
    }
    // A block iframe's background and border belong to the block phase.
    // Its embedded document is foreground ink, restricted to the viewport.
    if block.style.is_iframe && cs.float == Float::None {
        if let crate::BoxContent::Image(id) = block.content {
            let mut viewport = LayoutBox::new(
                crate::BoxContent::Image(id),
                crate::PaintStyle {
                    is_iframe: true,
                    visible: block.style.visible,
                    ..Default::default()
                },
                None,
            );
            viewport.dimensions.content = block.dimensions.content;
            if block.style.accepts_pointer_events() {
                viewport.split_inline_parent = Some(id);
            }
            block.content = crate::BoxContent::Block;
            foreground.push(viewport);
        }
    }
    if block.children.is_empty() || (block.style.clips_overflow && cs.float != Float::None) {
        return;
    }
    let first = foreground.len();
    // A float keeps its ordinary contents together. Positioned descendants
    // still participate in the surrounding stacking context.
    let floating = cs.float != Float::None;
    let mut retained = Vec::with_capacity(block.children.len());
    for mut child in block.children.drain(..) {
        let style = crate::style_of(&child, styles);
        let positioned = style.is_some_and(|s| s.position != Position::Static);
        if positioned
            || !floating
                && (inline_paint(&child)
                    || style.is_some_and(|s| {
                        s.float != Float::None
                            || matches!(
                                s.display,
                                Display::Inline
                                    | Display::InlineBlock
                                    | Display::InlineFlex
                                    | Display::InlineGrid
                            )
                    }))
        {
            foreground.push(child);
        } else {
            if !floating {
                collect_foregrounds(&mut child, styles, foreground);
            }
            retained.push(child);
        }
    }
    // Reapply the scrollport clip around this phase's descendants. The
    // anonymous fragment has no DOM box of its own and scrolls with its owner.
    if block.style.has_overflow_clip() && foreground.len() > first {
        let mut extras = crate::PaintExtras {
            scroll_owner: block.node,
            ..Default::default()
        };
        if let Some(source) = block.style.extras.as_ref() {
            extras.overflow_clip_margin = source.overflow_clip_margin;
            extras.border_radius = source.border_radius;
            extras.border_radius_pct = source.border_radius_pct;
            extras.corner_radii.clone_from(&source.corner_radii);
        }
        let mut clip = LayoutBox::new(
            crate::BoxContent::Anonymous,
            crate::PaintStyle {
                clips_overflow: block.style.clips_overflow,
                clip_axes: block.style.clip_axes,
                auto_scrollbar: block.style.auto_scrollbar,
                scroll_tracks: block.style.scroll_tracks,
                // Preserve the border geometry for clipping without repainting it.
                border_colors: Some(
                    [style::Rgba {
                        r: 0,
                        g: 0,
                        b: 0,
                        a: 0,
                    }; 4],
                ),
                extras: Some(Box::new(extras)),
                ..Default::default()
            },
            None,
        );
        // Keep the full box model so visual-box offsets and corner insets
        // on the foreground fragment match the original clip.
        clip.dimensions = block.dimensions;
        clip.dimensions.margin = crate::Edges::default();
        clip.children = foreground.split_off(first);
        foreground.push(clip);
    }
    block.children = retained;
}

/// The viewport can reach visible horizontal overflow, including out-of-flow
/// boxes. Nested scrollports and fixed subtrees own their own overflow.
pub fn document_scroll_width(
    root: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> f32 {
    let reversed = root.viewport_reversed_x;
    let width = root.dimensions.margin_box().width;
    overflow_right(root, styles, width, reversed.then_some(width))
}

fn overflow_right(
    root: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    mut right: f32,
    reversed_origin: Option<f32>,
) -> f32 {
    let mut pending: Vec<_> = root.children.iter().collect();
    while let Some(b) = pending.pop() {
        let style = crate::style_of(b, styles);
        if style.is_some_and(|s| s.position == style::Position::Fixed) {
            continue;
        }
        // A fully clipped positioned label has geometry for DOM queries,
        // but neither it nor its descendants extend the document scroll area.
        if b.clip_rect()
            .is_some_and(|clip| clip.width == 0. || clip.height == 0.)
        {
            continue;
        }
        // A block synthesized to hold an inline's positioned children,
        // and its anonymous line containers, fill the available width.
        // That width isn't the inline's painted extent. In particular a
        // negative end margin can make it wider than the containing block.
        // Its actual text and positioned descendants still contribute.
        let synthetic_inline = match b.content {
            crate::BoxContent::Block => style,
            crate::BoxContent::Anonymous => b.line_style_parent.and_then(|id| styles.get(&id)),
            _ => None,
        }
        .is_some_and(|s| s.display == style::Display::Inline && !s.display_block);
        if !synthetic_inline {
            let rect = b.dimensions.border_box();
            right = right.max(if let Some(origin) = reversed_origin {
                origin - rect.x
            } else {
                rect.x + rect.width
            });
        }
        if !b.style.clips_overflow
            && !style.is_some_and(|s| {
                s.extra_properties
                    .get("overflow-x")
                    .is_some_and(|v| v == "clip")
            })
        {
            pending.extend(&b.children);
        }
    }
    right
}

/// A definite root height can be shorter than its in-flow content. Include
/// visible descendant overflow as well as positioned boxes, stopping at
/// fixed overlays and nested scrollports.
pub fn document_scroll_height(
    root: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> f32 {
    let mut bottom = root.dimensions.margin_box().height;
    if !root.may_overflow_vertically {
        return bottom;
    }
    // The root's overflow applies to the viewport itself.
    let mut pending: Vec<_> = root.children.iter().collect();
    while let Some(b) = pending.pop() {
        let style = crate::style_of(b, styles);
        if style.is_some_and(|s| s.position == style::Position::Fixed) {
            continue;
        }
        // A fully clipped positioned label has geometry for DOM queries,
        // but neither it nor its descendants extend the document scroll area.
        if b.clip_rect()
            .is_some_and(|clip| clip.width == 0. || clip.height == 0.)
        {
            continue;
        }
        let rect = b.dimensions.border_box();
        bottom = bottom.max(rect.y + rect.height);
        if b.may_overflow_vertically
            && !b.style.clips_overflow
            && !style.is_some_and(|s| {
                s.extra_properties
                    .get("overflow-y")
                    .is_some_and(|v| v == "clip")
            })
        {
            pending.extend(&b.children);
        }
    }
    bottom
}

/// Bounding border rectangles for DOM nodes, including flattened inline ancestors.
/// Layout emits one text box per fragment, so inline elements need the union of their
/// descendants' fragments even though they no longer have a box in the paint tree.
pub fn node_rects(
    root: &LayoutBox,
    doc: &dom::Document,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> HashMap<usize, Rect> {
    collect_rects(root, doc, styles, None, false)
}

/// Document-space bounds and separate line boxes for wrapped inline elements.
#[derive(Clone, Default)]
pub struct ClientRects {
    pub bounds: HashMap<usize, Rect>,
    pub fragments: HashMap<usize, Vec<Rect>>,
    /// In-flow end edges relative to the scrollport, including anonymous
    /// lines and generated content that have no DOM client rectangle.
    pub flow_ends: HashMap<usize, (f32, f32, [bool; 2])>,
}

/// Stationary rectangles for one layout tree and scale. Discard on any
/// movement other than translation of the outermost fixed subtrees.
#[derive(Default)]
pub struct FixedScrollGeometry {
    stationary: Option<ClientRects>,
    shared_nodes: bool,
}

impl FixedScrollGeometry {
    pub fn snapshot(
        &mut self,
        root: &LayoutBox,
        doc: &dom::Document,
        styles: &HashMap<dom::NodeId, style::ComputedStyle>,
        paths: &[Vec<usize>],
        to_css: f32,
    ) -> ClientRects {
        if paths.is_empty() || self.shared_nodes {
            return client_rects(root, doc, styles, to_css);
        }
        let mut result = self
            .stationary
            .get_or_insert_with(|| scaled_rects(root, doc, styles, to_css, true))
            .clone();
        for path in paths {
            let mut node = root;
            for &i in path {
                node = &node.children[i];
            }
            let moving = client_rects(node, doc, styles, to_css);
            // Generated boxes and split inline fragments may contribute to
            // the same node across trees. Preserve full traversal order then.
            if moving
                .bounds
                .keys()
                .any(|id| result.bounds.contains_key(id))
            {
                self.stationary = None;
                self.shared_nodes = true;
                return client_rects(root, doc, styles, to_css);
            }
            result.bounds.extend(moving.bounds);
            result.fragments.extend(moving.fragments);
            result.flow_ends.extend(moving.flow_ends);
        }
        result
    }
}

pub fn client_rects(
    root: &LayoutBox,
    doc: &dom::Document,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    to_css: f32,
) -> ClientRects {
    scaled_rects(root, doc, styles, to_css, false)
}

fn scaled_rects(
    root: &LayoutBox,
    doc: &dom::Document,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    to_css: f32,
    skip_fixed: bool,
) -> ClientRects {
    let mut fragments = HashMap::new();
    let mut bounds = collect_rects(root, doc, styles, Some(&mut fragments), skip_fixed);
    if to_css != 1.0 {
        for r in bounds.values_mut().chain(fragments.values_mut().flatten()) {
            r.x *= to_css;
            r.y *= to_css;
            r.width *= to_css;
            r.height *= to_css;
        }
    }
    let mut flow_ends = HashMap::new();
    let mut pending = vec![root];
    while let Some(b) = pending.pop() {
        pending.extend(b.children.iter());
        if !b.style.clips_overflow || (b.children.is_empty() && b.grid_geometry.is_none()) {
            continue;
        }
        let Some(owner) = b.node.or_else(|| b.style.extras.as_deref()?.scroll_owner) else {
            continue;
        };
        let Some(cs) = styles.get(&owner) else {
            continue;
        };
        if !cs.overflow_scrollport && b.textarea_grid.is_none() {
            continue;
        }
        let port = b.dimensions.padding_box();
        let gutter = cs.scrollbar_gutters(false, b.style.auto_scrollbar);
        let end = flow_ends.entry(owner.0).or_insert((0f32, 0f32, [false; 2]));
        for (flag, measured) in end.2.iter_mut().zip(b.style.auto_scrollbar) {
            *flag |= measured;
        }
        if let Some((count, step)) = b.column_geometry {
            end.0 = end.0.max((count as f32 * step - cs.column_gap) * to_css);
            end.1 = end.1.max(port.height * to_css);
            continue;
        }
        for child in &b.children {
            if crate::is_out_of_flow(child, styles) {
                continue;
            }
            let rect = child.dimensions.margin_box();
            let mut x = rect.x + rect.width;
            let mut y = rect.y + rect.height;
            // Alignment bounds use the in-flow position. Positioned ink is
            // separately included by the CSSOM overflow walk.
            if let Some(child_cs) =
                crate::style_of(child, styles).filter(|c| c.position == style::Position::Relative)
            {
                x -= child_cs
                    .left
                    .or_else(|| child_cs.right.map(|v| -v))
                    .unwrap_or(0.);
                y -= child_cs
                    .top
                    .or_else(|| child_cs.bottom.map(|v| -v))
                    .unwrap_or(0.);
            }
            end.0 = end
                .0
                .max((x - port.x - gutter.left + b.dimensions.padding.right) * to_css);
            end.1 = end
                .1
                .max((y - port.y - gutter.top + b.dimensions.padding.bottom) * to_css);
        }
    }
    ClientRects {
        bounds,
        fragments,
        flow_ends,
    }
}

/// Layout already applied translations to boxes and their descendants.
/// Compose the remaining linear map around each shifted border-box origin.
fn client_transform(b: &LayoutBox, parent: Option<Affine>) -> Option<Affine> {
    let Some(extras) = b.style.extras.as_deref() else {
        return parent;
    };
    let Some([a, bx, c, d, e, f]) = extras.transform else {
        return parent;
    };
    let border = b.dimensions.border_box();
    let x = border.x
        + extras.transform_origin.fraction.0 * border.width
        + extras.transform_origin.offset.0;
    let y = border.y
        + extras.transform_origin.fraction.1 * border.height
        + extras.transform_origin.offset.1;
    let local = Affine {
        a,
        b: bx,
        c,
        d,
        e: e + x - a * x - c * y,
        f: f + y - bx * x - d * y,
    };
    Some(parent.map_or(local, |outer| outer.then(local)))
}

fn projected_bounds(rect: Rect, matrix: Option<Affine>) -> Rect {
    let Some(m) = matrix else { return rect };
    let (x, y) = m.apply(rect.x, rect.y);
    let (u, v) = (m.a * rect.width, m.c * rect.height);
    let (s, t) = (m.b * rect.width, m.d * rect.height);
    Rect {
        x: x + u.min(0.) + v.min(0.),
        y: y + s.min(0.) + t.min(0.),
        width: u.abs() + v.abs(),
        height: s.abs() + t.abs(),
    }
}

fn collect_rects(
    root: &LayoutBox,
    doc: &dom::Document,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    mut fragments: Option<&mut HashMap<usize, Vec<Rect>>>,
    skip_fixed: bool,
) -> HashMap<usize, Rect> {
    fn extend(old: &mut Rect, rect: Rect) {
        let right = (old.x + old.width).max(rect.x + rect.width);
        let bottom = (old.y + old.height).max(rect.y + rect.height);
        old.x = old.x.min(rect.x);
        old.y = old.y.min(rect.y);
        old.width = right - old.x;
        old.height = bottom - old.y;
    }

    fn add(
        out: &mut HashMap<usize, Rect>,
        fragments: &mut Option<&mut HashMap<usize, Vec<Rect>>>,
        node: dom::NodeId,
        rect: Rect,
    ) {
        out.entry(node.0)
            .and_modify(|old| {
                if rect.width <= 0.0 || rect.height <= 0.0 {
                    return;
                }
                if old.width <= 0.0 || old.height <= 0.0 {
                    *old = rect;
                    return;
                }
                // Text runs on one line share a client rect. Until the second
                // line, the accumulated bounds already represent the first line.
                if let Some(lines) = fragments {
                    // Consecutive lines of equal-size text may overlap if
                    // line-height is smaller than the font's own bounds.
                    let same_line = |r: &Rect| {
                        if rect.height == r.height {
                            rect.y == r.y
                        } else {
                            rect.y < r.y + r.height && r.y < rect.y + rect.height
                        }
                    };
                    if let Some(parts) = lines.get_mut(&node.0) {
                        if let Some(last) = parts.last_mut().filter(|r| same_line(r)) {
                            extend(last, rect);
                        } else {
                            parts.push(rect);
                        }
                    } else if !same_line(old) {
                        lines.insert(node.0, vec![*old, rect]);
                    }
                }
                extend(old, rect);
            })
            .or_insert(rect);
    }

    fn walk(
        boxx: &LayoutBox,
        doc: &dom::Document,
        styles: &HashMap<dom::NodeId, style::ComputedStyle>,
        out: &mut HashMap<usize, Rect>,
        fragments: &mut Option<&mut HashMap<usize, Vec<Rect>>>,
        skip_fixed: bool,
        parent: Option<Affine>,
    ) {
        if skip_fixed && crate::position_of(boxx, styles) == style::Position::Fixed {
            return;
        }
        // Outside markers share their list item's node for hit testing, but
        // their ink is not a fragment of the item's CSS border box.
        if matches!(boxx.content, crate::BoxContent::Marker(_)) {
            return;
        }
        // Generated text uses the originating node for hit testing. An
        // absolutely positioned tooltip and its descendants do not contribute
        // fragments to that node's client rects.
        if boxx.generated_pseudo.is_some() && crate::is_out_of_flow(boxx, styles) {
            return;
        }
        let matrix = client_transform(boxx, parent);
        let rect = projected_bounds(boxx.dimensions.border_box(), matrix);
        // A generated block splits its inline origin into continuations.
        // Include the intervening in-flow fragment even when visibility:hidden
        // suppresses its ink (e.g. a spacer above a named fragment target).
        if let Some(id) = boxx.split_inline_parent {
            if boxx.generated_pseudo.is_some()
                && crate::float_of(boxx, styles) == style::Float::None
            {
                add(out, fragments, id, rect);
            }
        }
        if let Some(node) = boxx.node {
            let out_of_flow = |id| {
                styles.get(&id).is_some_and(|cs| {
                    matches!(
                        cs.position,
                        style::Position::Absolute | style::Position::Fixed
                    ) || cs.float != style::Float::None
                })
            };
            // Block-in-inline wrappers may span the containing block; the inline element's
            // bounds still come from its in-flow fragments, not this implementation wrapper.
            let inline_wrapper = !out_of_flow(node)
                && styles
                    .get(&node)
                    .is_some_and(|cs| cs.display == style::Display::Inline && !cs.display_block)
                && matches!(
                    boxx.content,
                    crate::BoxContent::Block | crate::BoxContent::Anonymous
                );
            if !inline_wrapper {
                if matches!(boxx.content, crate::BoxContent::Block) {
                    if let (Some(previous), Some(parts)) = (out.get(&node.0), fragments.as_mut()) {
                        parts
                            .entry(node.0)
                            .or_insert_with(|| vec![*previous])
                            .push(rect);
                    }
                }
                add(out, &mut None, node, rect);
            }
            // Text retains its full line advance for layout and painting.
            // Only the inline element's fragments exclude half-leading.
            let rect = match boxx.inline_font_box {
                Some((offset, height)) => Rect {
                    y: rect.y + offset,
                    height,
                    ..rect
                },
                None => rect,
            };
            // Positioned descendants have their own boxes, not fragments of an inline ancestor.
            let mut parent = if out_of_flow(node) {
                None
            } else {
                doc.get(node).parent
            };
            while let Some(id) = parent {
                if doc.get(id).is_shadow_root {
                    parent = doc.get(id).parent;
                    continue;
                }
                if out_of_flow(id)
                    || !styles
                        .get(&id)
                        .is_some_and(|cs| cs.display == style::Display::Inline && !cs.display_block)
                {
                    break;
                }
                if !inline_wrapper {
                    add(out, fragments, id, rect);
                }
                parent = doc.get(id).parent;
            }
        }
        // Editor text and caret share the input's node for hit testing.
        // Scrolled text cannot enlarge the control's border box.
        if boxx.style.is_single_line_input || boxx.textarea_grid.is_some() {
            return;
        }
        for child in &boxx.children {
            walk(child, doc, styles, out, fragments, skip_fixed, matrix);
        }
    }

    let mut out = HashMap::new();
    walk(
        root,
        doc,
        styles,
        &mut out,
        &mut fragments,
        skip_fixed,
        None,
    );
    out
}

mod hits;
pub use hits::HitRegions;

/// Move a laid-out subtree, keeping its grid line coordinates in sync.
pub fn translate_layout_subtree(b: &mut LayoutBox, dx: f32, dy: f32) {
    translate_box(b, dx, dy);
    for child in &mut b.children {
        translate_layout_subtree(child, dx, dy);
    }
}

fn translate_box(b: &mut LayoutBox, dx: f32, dy: f32) {
    b.dimensions.content.x += dx;
    b.dimensions.content.y += dy;
    if let Some(grid) = &mut b.grid_geometry {
        for x in &mut grid.column_lines {
            *x += dx;
        }
        for y in &mut grid.row_lines {
            *y += dy;
        }
    }
}

/// Cache child indices once per layout. Scrolling only changes coordinates, so
/// the paths stay valid until the entire tree is replaced.
pub fn viewport_fixed_paths(
    root: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Vec<Vec<usize>> {
    fn visit(
        b: &LayoutBox,
        styles: &HashMap<dom::NodeId, style::ComputedStyle>,
        path: &mut Vec<usize>,
        out: &mut Vec<Vec<usize>>,
    ) {
        if crate::position_of(b, styles) == style::Position::Fixed {
            out.push(path.clone());
            return;
        }
        if crate::style_of(b, styles).is_some_and(crate::sizing::captures_fixed) {
            return;
        }
        for (i, child) in b.children.iter().enumerate() {
            path.push(i);
            visit(child, styles, path, out);
            path.pop();
        }
    }
    let mut paths = Vec::new();
    if styles.values().any(|s| {
        s.position == style::Position::Fixed
            || s.before
                .as_ref()
                .is_some_and(|p| p.position == style::Position::Fixed)
            || s.after
                .as_ref()
                .is_some_and(|p| p.position == style::Position::Fixed)
    }) {
        visit(root, styles, &mut Vec::new(), &mut paths);
    }
    paths
}

/// Adjust outermost fixed boxes for a change in viewport offset. Paths must come
/// from the same layout tree, before any structural changes.
pub fn offset_fixed_boxes(root: &mut LayoutBox, paths: &[Vec<usize>], dx: f32, dy: f32) {
    for path in paths {
        let mut node = &mut *root;
        for &index in path {
            node = &mut node.children[index];
        }
        translate_layout_subtree(node, dx, dy);
    }
}

/// A viewport-relative sticky box. Its natural position and available travel
/// are measured after auto-height ancestors have their final dimensions.
pub struct StickyPath {
    path: Vec<usize>,
    top: f32,
    travel: f32,
    applied: f32,
}

pub fn viewport_sticky_paths(
    root: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    viewport_height: f32,
    scale: f32,
) -> Vec<StickyPath> {
    fn visit(
        parent: &LayoutBox,
        styles: &HashMap<dom::NodeId, style::ComputedStyle>,
        height: f32,
        scale: f32,
        path: &mut Vec<usize>,
        out: &mut Vec<StickyPath>,
    ) {
        if crate::style_of(parent, styles)
            .is_some_and(|s| s.overflow_scrollport || s.position == style::Position::Fixed)
        {
            return;
        }
        for (i, child) in parent.children.iter().enumerate() {
            path.push(i);
            if let Some(top) = crate::style_of(child, styles)
                .filter(|s| s.position == style::Position::Sticky)
                .and_then(|s| s.top_spec.resolve_px(height).or(s.top))
            {
                out.push(StickyPath {
                    path: path.clone(),
                    top: top * scale,
                    travel: child.sticky_travel * scale,
                    applied: 0.,
                });
            }
            visit(child, styles, height, scale, path, out);
            path.pop();
        }
    }
    let mut paths = Vec::new();
    if styles
        .values()
        .any(|s| s.position == style::Position::Sticky)
    {
        visit(
            root,
            styles,
            viewport_height,
            scale,
            &mut Vec::new(),
            &mut paths,
        );
    }
    paths
}

/// Shift only the cached subtrees, leaving layout and the document scroll
/// extent unchanged. Fixed descendants already receive their own correction.
pub fn offset_sticky_boxes(
    root: &mut LayoutBox,
    paths: &mut [StickyPath],
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    scroll: f32,
) -> bool {
    fn shift(b: &mut LayoutBox, dy: f32, styles: &HashMap<dom::NodeId, style::ComputedStyle>) {
        translate_box(b, 0., dy);
        for child in &mut b.children {
            if crate::position_of(child, styles) != style::Position::Fixed {
                shift(child, dy, styles);
            }
        }
    }
    let mut changed = false;
    for entry in paths {
        let mut node = &mut *root;
        for &i in &entry.path {
            node = &mut node.children[i];
        }
        // A sticky ancestor may already have moved this box during this pass.
        let natural = node.dimensions.margin_box().y - entry.applied;
        let offset = (scroll + entry.top - natural).clamp(0., entry.travel);
        if offset != entry.applied {
            shift(node, offset - entry.applied, styles);
            entry.applied = offset;
            changed = true;
        }
    }
    changed
}
