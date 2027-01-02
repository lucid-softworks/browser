use crate::*;
use std::collections::HashMap;

// ---------------------------------------------------------------------------------------------
// Grid layout (explicit tracks and auto-placement)
// ---------------------------------------------------------------------------------------------

// Ancestor grids can measure the same item repeatedly. Only share the
// natural height, never the flattened fragments or final coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
struct GridConstraints {
    dimensions: Dimensions,
    cell_width: f32,
    lane_width: Option<f32>,
    positioned: Rect,
    query_height: f32,
    quirks_table_basis: Option<f32>,
    scrollport: Option<Rect>,
    measuring_flex: bool,
    defer_stretch: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct GridProbe {
    constraints: GridConstraints,
    height: f32,
}

/// Physical-axis alignment still uses the container's logical properties.
/// Only self-start and self-end use the item's writing mode for direction.
fn item_alignment<'a>(
    item: &'a style::ComputedStyle,
    parent: &'a style::ComputedStyle,
    horizontal: bool,
) -> &'a str {
    if horizontal == (parent.writing_mode == style::WritingMode::HorizontalTb) {
        if item.justify_self == "auto" {
            &parent.justify_items
        } else {
            &item.justify_self
        }
    } else if item.align_self_css == "auto" {
        &parent.align_items_css
    } else {
        &item.align_self_css
    }
}

fn reversed_axis(style: &style::ComputedStyle, horizontal: bool) -> bool {
    if horizontal == (style.writing_mode == style::WritingMode::HorizontalTb) {
        style.writing_mode.inline_reversed(style.used_direction())
    } else {
        style.writing_mode.block_reversed()
    }
}

fn lane_alignment_offset(
    parent: &style::ComputedStyle,
    horizontal: bool,
    free: f32,
    alignment: &str,
) -> f32 {
    let direction = parent
        .extra_properties
        .get("grid-lanes-direction")
        .map_or("normal", String::as_str);
    let columns = if direction == "normal" {
        !parent.grid_template_columns.is_empty() || parent.grid_template_rows.is_empty()
    } else {
        direction.starts_with("column")
    };
    let track_axis =
        columns == (horizontal == (parent.writing_mode == style::WritingMode::HorizontalTb));
    let reverse = direction.contains(if track_axis {
        "track-reverse"
    } else {
        "fill-reverse"
    });
    if reversed_axis(parent, horizontal) ^ reverse ^ (alignment == "flow-end") {
        free
    } else {
        0.
    }
}

/// The static position of an out-of-flow lane item starts at the
/// packing origin. Reversing either axis changes that origin without
/// changing the grid lines used to resolve explicit insets.
pub(crate) fn static_alignment_offset(
    item: &style::ComputedStyle,
    parent: &style::ComputedStyle,
    horizontal: bool,
    free: f32,
    containing_edges: Option<(f32, f32)>,
) -> f32 {
    let alignment = item_alignment(item, parent, horizontal);
    if parent.grid_lanes
        && matches!(
            alignment,
            "normal" | "auto" | "legacy" | "flow-start" | "flow-end"
        )
    {
        return lane_alignment_offset(parent, horizontal, free, alignment);
    }
    // An absolutely positioned item may overflow its static-position
    // rectangle while still fitting inside the positioning ancestor.
    if let Some((start, end)) = containing_edges {
        if alignment.starts_with("safe ") && free < 0. {
            let desired = position_offset(item, parent, horizontal, free, false);
            if start <= end {
                return desired.clamp(start, end);
            }
            return if reversed_axis(parent, horizontal) {
                end
            } else {
                start
            };
        }
    }
    alignment_offset(item, parent, horizontal, free)
}

pub(crate) fn alignment_offset(
    item: &style::ComputedStyle,
    parent: &style::ComputedStyle,
    horizontal: bool,
    free: f32,
) -> f32 {
    position_offset(item, parent, horizontal, free, true)
}

fn position_offset(
    item: &style::ComputedStyle,
    parent: &style::ComputedStyle,
    horizontal: bool,
    free: f32,
    enforce_safe: bool,
) -> f32 {
    let alignment = item_alignment(item, parent, horizontal);
    let position = alignment
        .split_ascii_whitespace()
        .next_back()
        .unwrap_or("normal");
    let reversed = reversed_axis(parent, horizontal);
    let end = if enforce_safe && free < 0. && alignment.starts_with("safe ") {
        reversed
    } else {
        match position {
            "center" => return free * 0.5,
            // Physical alignment is independent of the inline direction.
            // Sideways-lr rotates the line's left edge to the bottom.
            "left" | "right" => {
                (position == "right")
                    ^ (!horizontal && parent.writing_mode == style::WritingMode::SidewaysLr)
            }
            "baseline" if alignment.starts_with("last ") => !reversed,
            "self-start" => reversed_axis(item, horizontal),
            "self-end" => !reversed_axis(item, horizontal),
            "flow-start" | "flow-end" if parent.grid_lanes => {
                return lane_alignment_offset(parent, horizontal, free, alignment);
            }
            "end" | "flex-end" | "flow-end" => !reversed,
            _ => reversed,
        }
    };
    if end {
        free
    } else {
        0.
    }
}

// An independent formatting context cannot share tracks. Size or style
// containment alone does not establish one, but size query containers do.
fn shares_grid_axis(s: &style::ComputedStyle, columns: bool) -> bool {
    let props = &s.extra_properties;
    let template = if columns {
        "grid-template-columns"
    } else {
        "grid-template-rows"
    };
    props
        .get(template)
        .is_some_and(|v| v.split_whitespace().next() == Some("subgrid"))
        && !props.get("contain").is_some_and(|v| {
            v.split_whitespace()
                .any(|t| matches!(t, "layout" | "paint" | "strict" | "content"))
        })
        && !props
            .get("container-type")
            .is_some_and(|v| matches!(v.as_str(), "size" | "inline-size"))
        && !props
            .get("content-visibility")
            .is_some_and(|v| matches!(v.as_str(), "auto" | "hidden"))
}

// A single row with a definite available height can wrap an
// orthogonal item even before intrinsic columns have been measured.
fn text_wrap_limit(track: style::TrackSize, count: usize, available: Option<f32>) -> Option<f32> {
    use style::TrackSize::*;
    if let FitContent(cap) = track {
        return Some(available.filter(|_| count == 1).map_or(cap, |h| h.min(cap)));
    }
    if count != 1 {
        return None;
    }
    let h = available?;
    match track {
        Auto => Some(h),
        AutoCapped(max) => Some(h.min(max)),
        FixedRange(min, max) => Some(h.min(max).max(min)),
        MinAuto(min) => Some(h.max(min)),
        MinFr(min, f) if f > 0. => Some((h * f.min(1.)).max(min)),
        Fr(f) if f > 0. => Some(h * f.min(1.)),
        _ => None,
    }
}

// Definite atomic inlines can be measured in the same wrapping pass
// as text without depending on the grid column under construction.
fn measurable_inline(
    item: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> bool {
    matches!(item.content, BoxContent::Text(_))
        || (crate::block::child_is_inline_level(item, styles)
            && explicit_height(item, styles).is_some()
            && explicit_width(item, styles).is_some())
}

// The longest unbreakable run sets the automatic minimum of an
// orthogonal text item. Use the same cap for wrapping and row sizing.
pub(crate) fn fit_vertical_text(
    child: &LayoutBox,
    limit: f32,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> Option<f32> {
    let s = style_of(child, styles)?;
    if s.writing_mode == style::WritingMode::HorizontalTb
        || s.height.is_some()
        || s.height_pct.is_some()
        || child.children.is_empty()
        || !child.children.iter().all(|c| measurable_inline(c, styles))
    {
        return None;
    }
    let d = child.dimensions;
    let edges = d.margin.top
        + d.margin.bottom
        + d.padding.top
        + d.padding.bottom
        + d.border.top
        + d.border.bottom;
    let min = if s.min_height.is_some() || scrollable_axis(s, "overflow-y") {
        0.
    } else {
        let text = crate::table::cell_min_content_width(child, styles, measurer);
        child
            .children
            .iter()
            .filter_map(|c| {
                let h = explicit_height(c, styles)?;
                let d = c.dimensions;
                let edges = d.border.top + d.border.bottom + d.padding.top + d.padding.bottom;
                let outer = if box_sizing_of(c, styles) == style::BoxSizing::BorderBox {
                    h.max(edges)
                } else {
                    h + edges
                };
                Some(outer + d.margin.top + d.margin.bottom)
            })
            .fold(text, f32::max)
    };
    Some(clamp_height(child, (limit - edges).max(min), 0., styles))
}

/// A definite row in a single-cell grid fixes the wrapping extent of
/// orthogonal content before the parent allocates its inline size.
pub(crate) fn orthogonal_grid_minimum(
    grid: &LayoutBox,
    s: &style::ComputedStyle,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> Option<f32> {
    let [item] = grid.children.as_slice() else {
        return None;
    };
    if s.grid_lanes
        || s.contain_width
        || s.writing_mode != style::WritingMode::HorizontalTb
        || s.width.is_some()
        || s.width_pct.is_some()
        || is_out_of_flow(item, styles)
        || !s.grid_template_columns.is_empty()
        || s.grid_auto_columns
            .iter()
            .any(|t| *t != style::TrackSize::Auto)
    {
        return None;
    }
    let height = match s.grid_template_rows.as_slice() {
        [style::TrackSize::Px(h)] => *h,
        [] | [style::TrackSize::Auto] => s.height?,
        _ => return None,
    };
    let d = item.dimensions;
    let edges = d.margin_box().height - d.content.height;
    let width =
        orthogonal_contribution(item, Some((height - edges).max(0.)), ctx, styles, measurer)?;
    Some(width + d.margin.left + d.margin.right)
}

/// A subgrid's orthogonal text can wrap against a definite row even
/// while the parent column is under an intrinsic sizing constraint.
fn orthogonal_contribution(
    child: &LayoutBox,
    inherited_height: Option<f32>,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> Option<f32> {
    let s = style_of(child, styles)?;
    if s.writing_mode != style::WritingMode::HorizontalTb {
        // A percentage block size is cyclic while sizing its track.
        // Let the intrinsic pass measure the child with that size auto.
        if s.width_pct.is_some() {
            return None;
        }
        if child.children.is_empty() || explicit_width(child, styles).is_some() {
            return None;
        }
        let height = explicit_height(child, styles).or(inherited_height)?;
        if !child.children.iter().all(|c| measurable_inline(c, styles)) {
            return None;
        }
        let mut probe = child.clone();
        probe.dimensions.content.height = height;
        crate::flex::layout_item_contents_with_height(
            &mut probe,
            ctx,
            styles,
            measurer,
            Some(height),
        );
        return Some(probe.dimensions.border_box().width);
    }
    if !shares_grid_axis(s, true) {
        return None;
    }
    // Resolve the standalone row *area* before measuring descendants.
    // In particular, a definite subgrid height is shared by flexible
    // rows and is not the wrapping extent of every item.
    use style::TrackSize::*;
    let tracks = &s.grid_template_rows;
    let basis = s.height.or(inherited_height);
    let heights = if shares_grid_axis(s, false) || tracks.is_empty() {
        vec![basis?]
    } else if tracks
        .iter()
        .all(|t| matches!(t, Px(_) | Pct(_) | Fr(_) | MinFr(..)))
    {
        let available = if tracks.iter().all(|t| matches!(t, Px(_))) {
            0.
        } else {
            basis?
        };
        resolve_tracks(tracks, available, s.row_gap, &vec![0.; tracks.len()])
    } else {
        return None;
    };
    child
        .children
        .iter()
        .filter(|c| !is_out_of_flow(c, styles))
        .filter_map(|c| {
            let (row, span) =
                placement_to_cell(style_of(c, styles).and_then(|s| s.grid_row), heights.len());
            let row = row.unwrap_or_default();
            let h =
                heights.get(row..row + span)?.iter().sum::<f32>() + s.row_gap * (span - 1) as f32;
            orthogonal_contribution(c, Some(h), ctx, styles, measurer)
        })
        .reduce(f32::max)
}

/// Resolve a specified width or a non-stretching fit-content width into a content
/// width. Use the same conversion for row measurement and final placement.
fn transferred_image_width(
    child: &LayoutBox,
    ccs: &style::ComputedStyle,
    cs: &style::ComputedStyle,
    w: f32,
    h: f32,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Option<f32> {
    // Explicit stretch on one axis of a replaced item transfers its
    // definite size through the natural ratio to an automatic other axis.
    if matches!(child.content, BoxContent::Image(_))
        && (!child.style.independent_image_axes || child.style.auto_image_ratio.is_some())
        && ccs.width.is_none()
        && ccs.width_pct.is_none()
        // Automatic margins absorb free space before self alignment,
        // so a stretched opposite axis still transfers its ratio.
        && (item_alignment(ccs, cs, true) != "stretch"
            || ccs.margin_auto[1] || ccs.margin_auto[3])
        && child.dimensions.content.height > 0.
    {
        let d = &child.dimensions;
        let edges_v = d.margin.top
            + d.margin.bottom
            + d.border.top
            + d.border.bottom
            + d.padding.top
            + d.padding.bottom;
        let ratio = child
            .style
            .auto_image_ratio
            .unwrap_or(child.dimensions.content.width / child.dimensions.content.height);
        let height = ccs
            .height_pct
            .map(|pct| pct * h + ccs.height_pct_offset)
            .or_else(|| {
                (ccs.height.is_none()
                    && item_alignment(ccs, cs, false) == "stretch"
                    && !ccs.margin_auto[0]
                    && !ccs.margin_auto[2])
                    .then_some(h - edges_v)
            })
            .or_else(|| {
                // A block-axis constraint can also change the natural
                // width of an auto-sized replaced element.
                let natural = child.dimensions.content.height;
                let clamped = clamp_height(child, natural, h, styles);
                (clamped != natural).then_some(clamped)
            });
        let height = clamp_height(child, height?.max(0.), h, styles);
        Some(clamp_width(child, height * ratio, w, styles))
    } else {
        None
    }
}

fn grid_item_width(
    child: &mut LayoutBox,
    cs: &style::ComputedStyle,
    w: f32,
    parent: &style::ComputedStyle,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> Option<f32> {
    let auto_margin = cs.margin_auto[1] || cs.margin_auto[3];
    let d = &child.dimensions;
    let edges = d.padding.left + d.padding.right + d.border.left + d.border.right;
    let width = if let Some(width) = resolved_width(child, styles, w) {
        if cs.box_sizing == style::BoxSizing::BorderBox {
            width - edges
        } else {
            width
        }
    } else if matches!(child.content, BoxContent::Image(_))
        && item_alignment(cs, parent, true) != "stretch"
    {
        child.dimensions.content.width
    } else if cs.width_max_content {
        intrinsic_width(child, styles, measurer) - edges
    } else if cs.width_min_content {
        // The contents of a fixed grid track can overflow without
        // increasing the grid item's intrinsic minimum.
        if matches!(
            cs.display,
            style::Display::Grid | style::Display::InlineGrid
        ) {
            intrinsic_width_for(child, styles, measurer, true) - edges
        } else {
            crate::table::cell_min_content_width(child, styles, measurer) - edges
        }
    } else if cs.width_fit_content
        || auto_margin
        || !matches!(
            item_alignment(cs, parent, true),
            "stretch" | "normal" | "legacy"
        )
    {
        let left = if cs.margin_auto[3] { 0. } else { d.margin.left };
        let right = if cs.margin_auto[1] {
            0.
        } else {
            d.margin.right
        };
        let min = crate::table::cell_min_content_width(child, styles, measurer);
        intrinsic_width(child, styles, measurer).min((w - left - right).max(min)) - edges
    } else {
        return None;
    };
    let cw = clamp_width(child, width.max(0.), w, styles);
    if auto_margin {
        resolve_block_margins(child, styles, w, cw, true);
    }
    Some(cw)
}

/// A single in-flow child can supply a block's row contribution without
/// knowing its column width. An inline replaced child uses its natural
/// height until the row makes its percentage definite.
fn sole_block_child<'a>(
    item: &'a LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Option<&'a LayoutBox> {
    let style = style_of(item, styles)?;
    if style.display != style::Display::Block || style.contain_height {
        return None;
    }
    let mut children = item.children.iter().filter(|c| !is_out_of_flow(c, styles));
    let first = children.next()?;
    children.next().is_none().then_some(first)
}

fn nested_image_width(
    child: &LayoutBox,
    item: &style::ComputedStyle,
    grid: &style::ComputedStyle,
    width: f32,
    row_height: f32,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Option<f32> {
    let image = sole_block_child(child, styles)?;
    let image_style = style_of(image, styles)?;
    if !matches!(image.content, BoxContent::Image(_))
        || image_style.height_pct.is_none()
        || item.width.is_some()
        || item.width_pct.is_some()
        || item.contain_width
    {
        return None;
    }
    let d = &child.dimensions;
    let vertical = d.padding.top + d.padding.bottom + d.border.top + d.border.bottom;
    let height = if let Some(pct) = item.height_pct {
        row_height * pct + item.height_pct_offset
            - if item.box_sizing == style::BoxSizing::BorderBox {
                vertical
            } else {
                0.
            }
    } else if item.height.is_none()
        && matches!(item_alignment(item, grid, false), "normal" | "stretch")
        && !item.margin_auto[0]
        && !item.margin_auto[2]
    {
        row_height - vertical - d.margin.top - d.margin.bottom
    } else {
        return None;
    };
    let height = clamp_height(child, height.max(0.), row_height, styles);
    let transferred = transferred_image_width(image, image_style, item, width, height, styles)?;
    let inner = &image.dimensions;
    Some(
        transferred
            + inner.padding.left
            + inner.padding.right
            + inner.border.left
            + inner.border.right
            + inner.margin.left
            + inner.margin.right
            + d.padding.left
            + d.padding.right
            + d.border.left
            + d.border.right,
    )
}

/// Preferred border width transferred from a definite grid area.
fn transferred_ratio_width(
    child: &LayoutBox,
    item: &style::ComputedStyle,
    s: &style::ComputedStyle,
    h: f32,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Option<f32> {
    let ratio = item.aspect_ratio?;
    let margin = child.dimensions.margin;
    if item.width.is_some() || item.width_pct.is_some() {
        return None;
    }
    let d = &child.dimensions;
    let v = d.border.top + d.border.bottom + d.padding.top + d.padding.bottom;
    let x = d.border.left + d.border.right + d.padding.left + d.padding.right;
    let border_box = item.box_sizing == style::BoxSizing::BorderBox;
    let height = if let Some(height) = explicit_height(child, styles) {
        height - if border_box { v } else { 0. }
    } else if let Some(pct) = item.height_pct {
        h * pct + item.height_pct_offset - if border_box { v } else { 0. }
    } else if (item_alignment(item, s, false) == "stretch"
        || (item_alignment(item, s, false) == "normal" && s.width_max_content))
        && !item.margin_auto[0]
        && !item.margin_auto[2]
    {
        h - margin.top - margin.bottom - v
    } else {
        return None;
    };
    let height = clamp_height(child, height.max(0.), h, styles);
    Some(if border_box && !item.aspect_ratio_auto {
        ((height + v) * ratio).max(x)
    } else {
        height * ratio + x
    })
}

fn column_baseline(
    child: &LayoutBox,
    s: &style::ComputedStyle,
    cs: &style::ComputedStyle,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> Option<(bool, f32)> {
    let vertical = cs.writing_mode != style::WritingMode::HorizontalTb;
    let rtl = reversed_axis(cs, true);
    let last = match item_alignment(s, cs, true) {
        "baseline" | "first baseline" => false,
        "last baseline" => true,
        _ => return None,
    };
    if s.margin_auto[1] || s.margin_auto[3] {
        return None;
    }
    let parallel = s.writing_mode != style::WritingMode::HorizontalTb;
    let from_right = (if parallel {
        s.writing_mode.block_reversed()
    } else {
        rtl
    }) ^ last;
    let align_right = from_right;
    let d = &child.dimensions;
    let margin = if align_right {
        d.margin.right
    } else {
        d.margin.left
    };
    let border = if align_right {
        d.border.right
    } else {
        d.border.left
    };
    let padding = if align_right {
        d.padding.right
    } else {
        d.padding.left
    };
    let sideways = s.text_orientation == style::TextOrientation::Sideways;
    let offset = if parallel && vertical && child.children.is_empty() && !sideways {
        margin + intrinsic_width(child, styles, measurer) * 0.5
    } else if parallel && !child.children.is_empty() {
        let line = s
            .line_height
            .unwrap_or_else(|| measurer.line_height(s.font_size, s.font_family.as_deref()));
        let distance = if let Some((extent, first, end)) =
            crate::intrinsic::vertical_atomic_metrics(child, styles, measurer)
        {
            // The last line is measured from the end of the
            // line stack. Account for unused space between that
            // stack and the content edge of a definite block.
            let end = if last && !child.style.clips_overflow {
                let decorated = d.border.left + d.border.right + d.padding.left + d.padding.right;
                explicit_width(child, styles).map_or(end, |width| {
                    let content = if s.box_sizing == style::BoxSizing::BorderBox {
                        (width - decorated).max(0.)
                    } else {
                        width
                    };
                    end + content - extent
                })
            } else {
                end
            };
            if let [atomic] = child.children.as_slice() {
                // Top/bottom aligned inlines do not contribute
                // to the line's baseline strut. In vertical-lr
                // the physical top edge is the block end.
                let strut = line.min(first * 2.);
                match atomic.style.vertical_align {
                    style::VerticalAlign::Top if align_right => strut * 0.5,
                    style::VerticalAlign::Bottom if !align_right => strut * 0.5,
                    style::VerticalAlign::Top | style::VerticalAlign::Bottom => {
                        first * 2. - strut * 0.5
                    }
                    _ if last => end,
                    _ => first,
                }
            } else if last {
                end
            } else {
                first
            }
        } else if sideways {
            let ascent =
                crate::intrinsic::sideways_ascent(s.font_size, s.font_family.as_deref(), measurer);
            (line - s.font_size) * 0.5
                + if align_right {
                    ascent
                } else {
                    s.font_size - ascent
                }
        } else {
            line * 0.5
        };
        margin + border + padding + distance
    } else if !align_right && (!vertical || sideways) {
        // Sideways text in vertical-lr uses the alphabetic
        // baseline at the orthogonal box's left border edge.
        margin
    } else if vertical && !parallel && s.width.is_none() && s.width_pct.is_none() {
        // An orthogonal item's synthesized baseline depends on the
        // track being sized. Start at its minimum border box and
        // update the baseline after the definite width is available.
        crate::table::cell_min_content_width(child, styles, measurer) + margin
    } else {
        intrinsic_width(child, styles, measurer) + margin
    };
    Some((from_right, offset))
}

#[derive(Default)]
struct SharedRows<'a> {
    wrap: Option<(Ctx<'a>, f32)>,
    count: usize,
    height: Option<f32>,
    // Distances from the parent column edges in local track order.
    baselines: Vec<[f32; 2]>,
}

/// Minimum inline extent of a single implicit column in an orthogonal
/// subgrid. The standalone column must fit the longest unbreakable run
/// and any item with a definite inline size before measuring block sizes.
fn standalone_inline_minimum(
    sub: &LayoutBox,
    s: &style::ComputedStyle,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> Option<f32> {
    if s.writing_mode == style::WritingMode::HorizontalTb
        || !shares_grid_axis(s, false)
        || s.grid_lanes
        || !s.grid_template_columns.is_empty()
        || s.height.is_some()
        || s.height_pct.is_some()
    {
        return None;
    }
    let mut text = false;
    let mut extent = 0f32;
    for item in sub
        .children
        .iter()
        .filter(|item| !is_out_of_flow(item, styles))
    {
        if style_of(item, styles).is_some_and(|c| {
            c.grid_column.is_some() || c.writing_mode == style::WritingMode::HorizontalTb
        }) {
            return None;
        }
        let h = if let Some(h) = explicit_height(item, styles) {
            h
        } else if !item.children.is_empty()
            && item
                .children
                .iter()
                .all(|c| matches!(c.content, BoxContent::Text(_)))
        {
            text = true;
            let min = crate::table::cell_min_content_width(item, styles, measurer);
            if matches!(item.content, BoxContent::Anonymous) {
                min.max(intrinsic_cross_height(item, styles, measurer))
            } else {
                min
            }
        } else {
            return None;
        };
        let d = item.dimensions;
        extent = extent.max(
            h + d.margin.top
                + d.margin.bottom
                + d.border.top
                + d.border.bottom
                + d.padding.top
                + d.padding.bottom,
        );
    }
    (text && extent > 0.).then_some(extent)
}

/// Return each shared column's minimum and maximum outer contributions.
/// Subgrids pass their children's sizes through nested shared axes, adding
/// only their own extra margins at each level.
fn subgrid_column_sizes(
    sub: &LayoutBox,
    s: &style::ComputedStyle,
    mut names: Vec<Vec<String>>,
    inherited_rows: SharedRows<'_>,
    parent_gap: f32,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> Vec<(f32, f32)> {
    let count = names.len() - 1;
    let horizontal = s.writing_mode == style::WritingMode::HorizontalTb;
    add_local_names(&mut names, s, horizontal);
    // Local template areas also define lines, clipped to the shared extent.
    if let Some(areas) = s.grid_areas.as_deref() {
        names = inherited_names(&names, Some(areas), horizontal, 0, 0..count, false);
    }
    let rows = if shares_grid_axis(s, !horizontal) {
        inherited_rows.count
    } else if horizontal {
        s.grid_template_rows.len()
    } else {
        s.grid_template_columns.len()
    }
    .max(1);
    let column_flow = !s.grid_lanes
        && (s
            .extra_properties
            .get("grid-auto-flow")
            .is_some_and(|v| v.starts_with("column"))
            ^ !horizontal);
    let row_height = if shares_grid_axis(s, !horizontal) {
        let d = &sub.dimensions;
        inherited_rows.height.map(|h| {
            (h - d.margin.top
                - d.margin.bottom
                - d.padding.top
                - d.padding.bottom
                - d.border.top
                - d.border.bottom)
                .max(0.)
        })
    } else if let [style::TrackSize::Px(h)] = (if horizontal {
        &s.grid_template_rows
    } else {
        &s.grid_template_columns
    })
    .as_slice()
    {
        Some(*h)
    } else {
        None
    };
    let d = &sub.dimensions;
    let gap = if !horizontal {
        if s.gap_fractions[0].is_some() {
            s.row_gap
        } else {
            parent_gap
        }
    } else if s.column_gap_normal {
        parent_gap
    } else {
        s.column_gap
    };
    let half = (gap - parent_gap) * 0.5;
    // Track indices are local to this subgrid. Map them to physical
    // edges before adding decoration and passing contributions upward.
    let reversed = reversed_axis(s, true);
    let offsets = |col: usize| {
        let col = if reversed { count - col - 1 } else { col };
        let left = if col == 0 {
            d.padding.left + d.margin.left + d.border.left
        } else {
            half
        };
        let right = if col + 1 == count {
            d.padding.right + d.margin.right + d.border.right
        } else {
            half
        };
        [left, right]
    };
    let extra = |col| offsets(col).iter().sum::<f32>();
    // Baseline alignment can increase a descendant's contribution
    // when a sibling outside the subgrid sets the shared baseline.
    let mut groups = inherited_rows.baselines;
    for (col, group) in groups.iter_mut().enumerate() {
        let [left, right] = offsets(col);
        group[0] -= left;
        group[1] -= right;
    }
    let mut sizes: Vec<_> = (0..count)
        .map(|i| {
            // Empty tracks still carry the subgrid's outside decoration.
            // Gutter differences are contributed by items at internal edges.
            let [left, right] = offsets(i);
            let physical = if reversed { count - i - 1 } else { i };
            let decorated = (physical == 0 && left != 0.) || (physical + 1 == count && right != 0.);
            let edge = if decorated { left + right } else { 0. };
            (edge.max(0.), edge.max(0.))
        })
        .collect();
    let largest = (0..count).map(extra).fold(f32::NEG_INFINITY, f32::max);
    let mut cursor = 0;
    let mut flow = GridFlow {
        minor_count: rows,
        ..Default::default()
    };
    if column_flow {
        // Reserve fully placed cells before auto-placement so they
        // influence sizing even when they occur later in tree order.
        for item in sub.children.iter().filter(|c| !is_out_of_flow(c, styles)) {
            let Some(c) = style_of(item, styles) else {
                continue;
            };
            let (x, w) = placement_to_cell(
                constrain_subgrid(
                    named_placement(c, horizontal, &names, count + 1),
                    Some(count),
                ),
                count,
            );
            let (y, h) = placement_to_cell(
                if horizontal {
                    c.grid_row
                } else {
                    c.grid_column
                },
                rows,
            );
            if x.is_some() && y.is_some() {
                flow.place(x, y, w.min(count), h.min(rows), false);
            }
        }
    }
    let mut auto = (0f32, 0f32);
    let mut spans = Vec::new();
    for child in sub.children.iter().filter(|c| !is_out_of_flow(c, styles)) {
        let style = style_of(child, styles);
        let (start, span) = placement_to_cell(
            constrain_subgrid(
                style.and_then(|c| named_placement(c, horizontal, &names, count + 1)),
                Some(count),
            ),
            count,
        );
        let span = span.min(count);
        let y = style.and_then(|c| {
            if horizontal {
                c.grid_row
            } else {
                c.grid_column
            }
        });
        let (row, row_span) = placement_to_cell(y, rows);
        let row_span = row_span.min(rows);
        let local = if column_flow {
            let dense = s
                .extra_properties
                .get("grid-auto-flow")
                .is_some_and(|v| v.contains("dense"));
            let col = match (start, row) {
                (Some(col), Some(_)) => col,
                _ => flow.place(start, row, span, row_span, dense).0,
            };
            col.min(count - span)
        } else {
            let local = start
                .unwrap_or_else(|| if cursor + span > count { 0 } else { cursor })
                .min(count - span);
            if start.is_none() {
                cursor = local + span;
            }
            local
        };
        let any_lane = start.is_none() && s.grid_lanes;
        if let Some(nested) = style
            .filter(|c| shares_grid_axis(c, c.writing_mode == style::WritingMode::HorizontalTb))
        {
            // The nested subgrid itself contributes an empty item at
            // every candidate lane before placement. Its descendants
            // still contribute at their own positions within the span.
            if any_lane {
                auto.0 = auto.0.max(largest);
                auto.1 = auto.1.max(largest);
            }
            let reverse = reversed_axis(nested, true) != reversed_axis(s, true);
            let mut inherited = inherited_names(
                &names,
                s.grid_areas.as_deref(),
                horizontal,
                0,
                local..local + span,
                any_lane,
            );
            if reverse {
                inherited.reverse();
            }
            let mut contributions = subgrid_column_sizes(
                child,
                nested,
                inherited,
                SharedRows {
                    wrap: None,
                    count: row_span,
                    height: row_height,
                    baselines: {
                        let mut local_groups =
                            groups.get(local..local + span).unwrap_or_default().to_vec();
                        if reverse {
                            local_groups.reverse();
                        }
                        local_groups
                    },
                },
                gap,
                styles,
                measurer,
            );
            if reverse {
                contributions.reverse();
            }
            for (offset, (min, max)) in contributions.into_iter().enumerate() {
                // An auto-placed nested subgrid can occupy any lane.
                // Include the outer edge adjustment at each possible start.
                let starts = if any_lane {
                    0..=count - span
                } else {
                    local..=local
                };
                for start in starts {
                    let i = start + offset;
                    // A nested subgrid can pass both outside decorations
                    // down to one track. A gutter still counts only at
                    // positions where it actually borders that track.
                    let edge = if any_lane && span == 1 {
                        largest.max(
                            offsets(if reversed { count - 1 } else { 0 })[0]
                                + offsets(if reversed { 0 } else { count - 1 })[1],
                        )
                    } else {
                        extra(i)
                    };
                    sizes[i].0 = sizes[i].0.max(min + edge);
                    sizes[i].1 = sizes[i].1.max(max + edge);
                }
            }
            continue;
        }
        let margin = child.dimensions.margin;
        let edges = margin.left + margin.right;
        // A definite shared row can supply the opposite dimension
        // for a preferred ratio before the parent's columns are sized.
        let transfer =
            row_height.and_then(|h| transferred_ratio_width(child, style?, s, h, styles));
        let transfer = transfer.or_else(|| {
            let (ctx, height) = inherited_rows.wrap?;
            if explicit_height(child, styles).is_some() || explicit_width(child, styles).is_some() {
                return None;
            }
            let mut probe = child.clone();
            let d = child.dimensions;
            let h = (height
                - d.margin.top
                - d.margin.bottom
                - d.border.top
                - d.border.bottom
                - d.padding.top
                - d.padding.bottom)
                .max(0.);
            probe.dimensions.content.height = h;
            crate::flex::layout_item_contents_with_height(
                &mut probe,
                Ctx {
                    parent_flow: (s.writing_mode, s.used_direction()),
                    ..ctx
                },
                styles,
                measurer,
                Some(h),
            );
            Some(probe.dimensions.border_box().width)
        });
        let max = transfer.unwrap_or_else(|| intrinsic_width(child, styles, measurer));
        let min = if transfer.is_some() || explicit_width(child, styles).is_some() {
            max
        } else if matches!(child.content, BoxContent::Block | BoxContent::Anonymous)
            && style.is_none_or(|s| s.writing_mode == style::WritingMode::HorizontalTb)
        {
            crate::table::cell_min_content_width(child, styles, measurer)
        } else {
            intrinsic_width_for(child, styles, measurer, true)
        };
        let minimum = crate::intrinsic::definite_min_border_width(child, styles);
        let min = min.max(minimum);
        let max = max.max(minimum);
        if span > 1 {
            let starts = if any_lane {
                0..=count - span
            } else {
                local..=local
            };
            for start in starts {
                let end = start + span - 1;
                let outer =
                    edges + extra(start) + extra(end) - 2. * half - parent_gap * (span - 1) as f32;
                spans.push((span, start, min + outer, max + outer));
            }
            continue;
        }
        let shim = groups
            .get(local)
            .and_then(|group| {
                let (right, offset) = column_baseline(child, style?, s, styles, measurer)?;
                Some((group[usize::from(right)] - offset).max(0.))
            })
            .unwrap_or_default();
        let outer = edges + shim + if any_lane { largest } else { extra(local) };
        let target = if any_lane {
            &mut auto
        } else {
            &mut sizes[local]
        };
        target.0 = target.0.max(min + outer);
        target.1 = target.1.max(max + outer);
    }
    for pair in &mut sizes {
        pair.0 = pair.0.max(auto.0);
        pair.1 = pair.1.max(auto.1);
    }
    // Resolve shorter spans first. Overlapping equal spans plan
    // increases from the same initial contribution on each column.
    spans.sort_by_key(|s| s.0);
    for group in spans.chunk_by(|a, b| a.0 == b.0) {
        let initial = sizes.clone();
        for &(span, start, min, max) in group {
            let range = start..start + span;
            let (lo, hi) = initial[range.clone()]
                .iter()
                .fold((min, max), |(lo, hi), &(a, b)| (lo - a, hi - b));
            for i in range {
                sizes[i].0 = sizes[i].0.max(initial[i].0 + lo / span as f32);
                sizes[i].1 = sizes[i].1.max(initial[i].1 + hi / span as f32);
            }
        }
    }
    sizes
}

/// Track the largest extra margin along each path through nested row
/// subgrids. Internal edges contribute half the difference in gutters,
/// whereas outside edges accumulate padding, borders and margins.
fn subgrid_row_edges(
    sub: &LayoutBox,
    s: &style::ComputedStyle,
    count: usize,
    parent_gap: f32,
    nested_grid: bool,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Vec<f32> {
    let d = &sub.dimensions;
    let gap = if s.row_gap_normal {
        parent_gap
    } else {
        s.row_gap
    };
    let half = (gap - parent_gap) * 0.5;
    let extra = |i: usize| {
        let above = if i == 0 {
            d.padding.top + d.border.top + d.margin.top
        } else {
            half
        };
        let below = if i + 1 == count {
            d.padding.bottom + d.border.bottom + d.margin.bottom
        } else {
            half
        };
        above + below
    };
    // Gutter differences apply to items. Empty rows receive only the
    // outside decorations, even when the subgrid has a larger gap.
    let mut sizes = vec![0f32; count];
    // A single row carries both outer edges. Nested placeholders also
    // propagate the difference in gutters through each shared boundary.
    if count == 1 || nested_grid {
        sizes[0] = extra(0);
        sizes[count - 1] = extra(count - 1);
    }
    // A smaller gutter can reduce a descendant's contribution, but
    // the subgrid still contributes its own outside decorations.
    sizes[0] = sizes[0].max(d.padding.top + d.border.top + d.margin.top);
    sizes[count - 1] = sizes[count - 1].max(d.padding.bottom + d.border.bottom + d.margin.bottom);
    let columns = s.grid_template_columns.len().max(1);
    let mut cursor = 0;
    for child in sub.children.iter().filter(|c| !is_out_of_flow(c, styles)) {
        let Some(item) = style_of(child, styles) else {
            continue;
        };
        let (start, span) = placement_to_cell(item.grid_row, count);
        let span = span.min(count);
        let row = start
            .unwrap_or_else(|| (cursor / columns) % count)
            .min(count - span);
        if start.is_none() {
            cursor += 1;
        }
        if !shares_grid_axis(item, false) {
            // Direct items are measured in the parent's placement pass.
            // Below that level, forward a definite single-track contribution
            // with the intervening subgrids' edge and gutter adjustments.
            if nested_grid && span == 1 {
                if let Some(height) = explicit_height(child, styles) {
                    let d = &child.dimensions;
                    let outer = clamp_height(child, height, 0., styles)
                        + d.padding.top
                        + d.padding.bottom
                        + d.border.top
                        + d.border.bottom
                        + d.margin.top
                        + d.margin.bottom;
                    sizes[row] = sizes[row].max(extra(row) + outer);
                }
            }
            continue;
        }
        if s.grid_lanes && start.is_none() {
            let largest = (0..count).map(extra).fold(0f32, f32::max);
            for size in &mut sizes {
                *size = size.max(largest);
            }
        }
        let mut nested = subgrid_row_edges(child, item, span, gap, true, styles);
        if reversed_axis(item, false) != reversed_axis(s, false) {
            nested.reverse();
        }
        for (offset, edge) in nested.into_iter().enumerate() {
            let i = row + offset;
            sizes[i] = sizes[i].max(extra(i) + edge);
        }
    }
    sizes
}

fn consume_subgrid_edges(tracks: &mut [f32], reversed: bool, start: f32, end: f32) {
    let (first, last) = if reversed { (end, start) } else { (start, end) };
    if let Some(size) = tracks.first_mut() {
        *size -= first;
    }
    if let Some(size) = tracks.last_mut() {
        *size -= last;
    }
}

// A subgrid shares line centers with the parent. Different gutter widths
// change the usable size on each side of each internal line.
fn subgrid_gap(tracks: &mut [f32], parent: f32, own: &mut f32, specified: bool) -> Vec<f32> {
    if !specified {
        *own = parent;
    }
    let half = (parent - *own) / 2.;
    let count = tracks.len();
    let mut corrections = Vec::new();
    for (i, size) in tracks.iter_mut().enumerate() {
        if i > 0 {
            *size += half;
        }
        if i + 1 < count {
            *size += half;
        }
        // Padding or an oversized gutter can consume a whole track. Its usable
        // breadth is zero, but the following grid lines stay anchored
        // to the parent. Keep the signed remainder for line placement.
        if *size < 0. {
            if corrections.is_empty() {
                corrections.resize(count, 0.);
            }
            corrections[i] = *size;
            *size = 0.;
        }
    }
    corrections
}

// Oversized subgrid gutters can leave a negative remainder in
// individual tracks. Clamp only after measuring the entire grid area.
fn area_extent(sizes: &[f32], corrections: &[f32], range: std::ops::Range<usize>, gap: f32) -> f32 {
    let mut extent = 0.;
    for i in range.clone() {
        extent += sizes[i] + corrections.get(i).copied().unwrap_or_default();
        if i + 1 < range.end {
            extent += gap;
        }
    }
    extent.max(0.)
}

fn adjust_subgrid_lines(lines: &mut [f32], corrections: &[f32]) {
    let mut offset = 0.;
    for (line, delta) in lines.iter_mut().skip(1).zip(corrections) {
        offset += delta;
        *line += offset;
    }
}

/// The first eligible span in cyclic flow order wins. Compare with the
/// global minimum, since pairwise comparisons with tolerance are not transitive.
fn select_lane(
    tracks: &[style::TrackSize],
    ends: &[f32],
    span: usize,
    cursor: usize,
    fixed: Option<usize>,
    tolerance: f32,
    reverse: bool,
) -> (usize, f32) {
    let offset = |start: usize| {
        ends[start..start + span]
            .iter()
            .copied()
            .fold(0f32, f32::max)
    };
    let last = ends.len() - span;
    if let Some(start) = fixed {
        let start = start.min(last);
        return (start, offset(start));
    }
    // Collapsed auto-fit tracks are not lanes, even when fit-tolerance
    // is infinite. Do not let a spanning item cross a collapsed track.
    let eligible = |start: usize| {
        !tracks
            .get(start..start + span)
            .is_some_and(|span| span.contains(&style::TrackSize::Collapsed))
    };
    let shortest = (0..=last)
        .filter(|&i| eligible(i))
        .map(offset)
        .fold(f32::INFINITY, f32::min);
    let start = (cursor..=last)
        .chain(0..cursor.min(last + 1))
        .map(|i| if reverse { last - i } else { i })
        .find(|&i| eligible(i) && offset(i) <= shortest + tolerance)
        .unwrap_or(0);
    (start, offset(start))
}

/// Occupied intervals in the stacking direction, including the trailing gap.
/// The running position alone cannot describe holes under spanning items.
#[derive(Default)]
struct LaneOccupancy {
    intervals: Vec<Vec<std::ops::Range<f32>>>,
}

impl LaneOccupancy {
    fn reserve(&mut self, tracks: std::ops::Range<usize>, interval: std::ops::Range<f32>) {
        if self.intervals.len() < tracks.end {
            self.intervals.resize_with(tracks.end, Vec::new);
        }
        for lane in &mut self.intervals[tracks] {
            let i = lane.partition_point(|r| r.start <= interval.start);
            lane.insert(i, interval.clone());
        }
    }

    fn next_start(&self, tracks: std::ops::Range<usize>, offset: f32) -> Option<f32> {
        tracks
            .filter_map(|i| {
                let lane = self.intervals.get(i)?;
                let idx = lane.partition_point(|r| r.start <= offset);
                lane.get(idx).map(|r| r.start)
            })
            .reduce(f32::min)
    }

    /// A dense move may use an earlier opening with the same track extent.
    /// Preserve the ordinary placement when there is no strictly earlier fit.
    fn opening(
        &self,
        tracks: std::ops::Range<usize>,
        sizes: &[f32],
        extent: f32,
        limit: f32,
        tolerance: f32,
        reverse: bool,
        fixed: bool,
    ) -> Option<(usize, f32)> {
        let span = tracks.len();
        let size = sizes[tracks.clone()].iter().sum::<f32>();
        let mut choices = Vec::new();
        for i in 0..=sizes.len() - span {
            let start = if reverse { sizes.len() - span - i } else { i };
            if fixed && start != tracks.start {
                continue;
            }
            if (sizes[start..start + span].iter().sum::<f32>() - size).abs() > 0.001 {
                continue;
            }
            let mut at = 0f32;
            // Include the ordinary placement in the tolerance comparison.
            // An earlier lane in flow order wins ties even when its
            // running position is slightly farther along the packing axis.
            while at <= limit {
                let next = (start..start + span)
                    .filter_map(|i| {
                        let lane = self.intervals.get(i)?;
                        let idx = lane.partition_point(|r| r.end <= at);
                        lane.get(idx)
                            // A negative margin can reduce the advance to
                            // zero. Its start must still be in a free interval.
                            .filter(|r| r.start <= at || r.start < at + extent)
                            .map(|r| r.end)
                    })
                    .fold(at, f32::max);
                if next == at {
                    choices.push((start, at));
                    break;
                }
                at = next;
            }
        }
        let first = choices.iter().map(|&(_, y)| y).reduce(f32::min)?;
        choices
            .into_iter()
            .find(|&(_, y)| y <= first + tolerance)
            .filter(|&(_, y)| y < limit)
    }
}

pub(crate) fn font_track(
    t: style::TrackSize,
    cs: &style::ComputedStyle,
    measurer: &dyn TextMeasurer,
) -> style::TrackSize {
    if let style::TrackSize::Ch { count, fallback } = t {
        let advance =
            measurer.text_width("0", cs.font_size, cs.font_weight, cs.font_family.as_deref());
        return style::TrackSize::Px(if advance > 0. {
            count * advance
        } else {
            fallback
        });
    }
    t
}

/// Measure content-based tracks before an inline grid has a containing width.
/// An unplaced lane item contributes to every possible starting position.
pub(crate) fn intrinsic_columns(
    grid: &LayoutBox,
    cs: &style::ComputedStyle,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    minimum: bool,
) -> Option<f32> {
    use style::TrackSize::*;
    // Definite item positions can establish implicit columns before
    // fit-content sizing. Include the gutters between those columns.
    let mut implicit;
    let explicit = cs.grid_template_columns.len();
    // The intrinsic placement pass below advances across columns.
    // Column auto-flow instead needs row occupancy before the number
    // of implicit columns can be determined.
    let row_flow = !cs
        .extra_properties
        .get("grid-auto-flow")
        .is_some_and(|flow| flow.starts_with("column"));
    let tracks = if (cs.width_fit_content || (cs.display == style::Display::InlineGrid && row_flow))
        && !cs.grid_lanes
        && cs.grid_auto_columns.iter().all(|t| matches!(t, Auto))
        && !shares_grid_axis(cs, true)
    {
        let count = grid
            .children
            .iter()
            .filter(|c| !is_out_of_flow(c, styles))
            .map(|item| {
                let (start, span) =
                    placement_to_cell(style_of(item, styles).and_then(|s| s.grid_column), explicit);
                start.unwrap_or(0) + span
            })
            .max()
            .unwrap_or(0);
        if count > explicit && (2..=style::MAX_GRID_TRACKS).contains(&count) {
            implicit = cs.grid_template_columns.clone();
            implicit.resize(count, Auto);
            &implicit
        } else {
            &cs.grid_template_columns
        }
    } else {
        &cs.grid_template_columns
    };
    let count = tracks.len();
    if cs.grid_lanes
        && count == 0
        && !cs.grid_template_rows.is_empty()
        && cs.writing_mode == style::WritingMode::HorizontalTb
    {
        let mut rows = cs.grid_template_rows.len();
        if cs.grid_patterns[1]
            .as_ref()
            .is_some_and(|p| p.repeat.is_some())
        {
            let available = explicit_height(grid, styles).unwrap_or_else(|| {
                intrinsic_repeat_extent(
                    cs,
                    false,
                    clamp_height(grid, 0., 0., styles),
                    None,
                    grid,
                    styles,
                    measurer,
                )
            });
            if available > 0. && cs.grid_template_rows.iter().all(|t| matches!(t, Px(_))) {
                rows = expand_pattern(
                    &cs.grid_template_rows,
                    cs.grid_patterns[1].as_deref(),
                    available,
                    cs.row_gap,
                    |_| 0.,
                )
                .0
                .len();
            } else {
                return None;
            }
        }
        return intrinsic_row_lane_width(grid, cs, rows, styles, measurer, minimum);
    }
    if count == 0
        || count == explicit
            && cs.grid_patterns[0]
                .as_ref()
                .is_some_and(|p| p.repeat.is_some())
        || cs.grid_areas.is_some()
        || cs.writing_mode != style::WritingMode::HorizontalTb
        || !tracks.iter().all(|t| {
            matches!(
                t,
                Auto | AutoCapped(_) | Fr(_) | MinContent | MaxContent | Px(_) | Pct(_) | Ch { .. }
            )
        })
    {
        return None;
    }
    let mut sizes: Vec<_> = tracks
        .iter()
        .map(|&t| match font_track(t, cs, measurer) {
            Px(w) => w,
            _ => 0.,
        })
        .collect();
    let mut flow = GridFlow {
        minor_count: count,
        ..Default::default()
    };
    let dense = cs
        .extra_properties
        .get("grid-auto-flow")
        .is_some_and(|flow| flow.contains("dense"));
    let mut spans = Vec::new();
    let mut lanes = (0f32, 0f32);
    let mut lane_floor = 0f32;
    let mut items = grid
        .children
        .iter()
        .filter(|item| !is_out_of_flow(item, styles))
        .map(|child| {
            let style = style_of(child, styles);
            let (col, width) = placement_to_cell(style.and_then(|s| s.grid_column), count);
            let (row, height) =
                placement_to_cell(style.and_then(|s| s.grid_row), cs.grid_template_rows.len());
            (child, col, width, row, height)
        })
        .collect::<Vec<_>>();
    // A row span reserves cells in later rows even in the intrinsic
    // pass, before there are any physical row sizes to measure.
    items.sort_by_key(|(child, col, _, row, _)| {
        (
            row.is_none(),
            row.is_some() && col.is_none(),
            style_of(child, styles).map_or(0, |s| s.order),
        )
    });
    for (child, start, span, row, height) in items {
        if start.unwrap_or(0) + span > count {
            return None;
        }
        let col = if cs.grid_lanes {
            start.unwrap_or(0)
        } else {
            flow.place(row, start, height, span, dense).1
        };
        if col + span > count {
            return None;
        }
        let m = child.dimensions.margin;
        let edges = m.left + m.right;
        let floor = item_min_width(child, styles);
        let max = intrinsic_width(child, styles, measurer)
            .min(item_max_width(child, styles))
            .max(floor)
            + edges;
        let min = if explicit_width(child, styles).is_some() {
            max
        } else if style_of(child, styles).is_some_and(|s| s.column_count.is_some()) {
            intrinsic_width_for(child, styles, measurer, true).max(floor) + edges
        } else {
            crate::table::cell_min_content_width(child, styles, measurer).max(floor) + edges
        };
        if span > 1 {
            spans.push((
                span,
                start.unwrap_or(col),
                start.is_none() && cs.grid_lanes,
                if minimum { min } else { max },
            ));
        } else if start.is_none() && cs.grid_lanes {
            // The fixed track maximum cannot absorb item decoration
            // or a definite preferred or minimum width.
            let d = child.dimensions;
            let decoration = d.padding.left + d.padding.right + d.border.left + d.border.right;
            let outer = if explicit_width(child, styles).is_some() {
                max
            } else {
                floor.max(decoration) + edges
            };
            lane_floor = lane_floor.max(outer);
            lanes.0 = lanes.0.max(min);
            lanes.1 = lanes.1.max(max);
        } else {
            let amount = match tracks[col] {
                Px(_) | Ch { .. } => continue,
                AutoCapped(limit) => {
                    let d = &child.dimensions;
                    let decoration =
                        d.padding.left + d.padding.right + d.border.left + d.border.right;
                    let base = if explicit_width(child, styles).is_some()
                        || style_of(child, styles).is_some_and(|s| s.width_max_content)
                    {
                        max
                    } else if style_of(child, styles)
                        .is_some_and(|s| s.width_min_content || s.width_fit_content)
                    {
                        min
                    } else {
                        min.min(limit).max(floor.max(decoration) + edges)
                    };
                    if minimum {
                        base
                    } else {
                        limit.max(base)
                    }
                }
                MinContent => min,
                MaxContent => max,
                _ if minimum => min,
                _ => max,
            };
            sizes[col] = sizes[col].max(amount);
        }
    }
    for (size, t) in sizes.iter_mut().zip(tracks) {
        let amount = match t {
            Px(_) | Ch { .. } => continue,
            AutoCapped(limit) if !minimum => limit.max(lane_floor),
            AutoCapped(limit) => lanes.0.min(*limit).max(lane_floor),
            MinContent => lanes.0,
            MaxContent => lanes.1,
            _ if minimum => lanes.0,
            _ => lanes.1,
        };
        *size = size.max(amount);
    }
    spans.sort_by_key(|s| s.0);
    // Equal spans see the same initial widths, including all possible
    // placements for items that can occupy any lane.
    for group in spans.chunk_by(|a, b| a.0 == b.0) {
        let mut planned = sizes.clone();
        for &(span, col, anywhere, width) in group {
            let range = if anywhere {
                0..=count - span
            } else {
                col..=col
            };
            for start in range {
                let end = start + span;
                let deficit = width
                    - cs.column_gap * (span - 1) as f32
                    - sizes[start..end].iter().sum::<f32>();
                if deficit <= 0. {
                    continue;
                }
                let grow = |t: &style::TrackSize| !matches!(t, Px(_) | Ch { .. });
                let n = tracks[start..end].iter().filter(|t| grow(t)).count();
                for i in start..end {
                    if grow(&tracks[i]) {
                        planned[i] = planned[i].max(sizes[i] + deficit / n as f32);
                    }
                }
            }
        }
        sizes = planned;
    }
    if !minimum {
        let unit = tracks
            .iter()
            .zip(&sizes)
            .filter_map(|(t, w)| match t {
                Fr(f) if *f > 0. => Some(w / f.max(1.)),
                _ => None,
            })
            .fold(0f32, f32::max);
        for (t, w) in tracks.iter().zip(&mut sizes) {
            if let Fr(f) = t {
                *w = w.max(unit * f);
            }
        }
    }
    Some(sizes.iter().sum::<f32>() + cs.column_gap * (count - 1) as f32)
}

/// Column flow advances by occupied rows. A definite row before the
/// cursor or a span that no longer fits starts a new implicit column.
pub(crate) fn next_auto_column(
    cursor: &mut usize,
    placement: Option<style::GridPlacement>,
    rows: usize,
) -> usize {
    let (row, span) = placement_to_cell(placement, rows);
    let span = span.min(rows);
    let row = row.map(|r| r.min(rows - span));
    let next = *cursor % rows;
    let advance = row.map_or(next + span > rows, |r| r < next);
    let column = *cursor / rows + usize::from(advance);
    *cursor = column * rows + row.unwrap_or(if advance { 0 } else { next }) + span;
    column
}

pub(crate) fn intrinsic_row_lane_width(
    grid: &LayoutBox,
    cs: &style::ComputedStyle,
    rows: usize,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    minimum: bool,
) -> Option<f32> {
    // In row lanes the intrinsic inline extent is the furthest
    // packing position, including the trailing item's margin box.
    let vertical = cs.writing_mode != style::WritingMode::HorizontalTb;
    let (tracks, track_gap, packing_gap) = if vertical {
        (&cs.grid_template_columns, cs.column_gap, cs.row_gap)
    } else {
        (&cs.grid_template_rows, cs.row_gap, cs.column_gap)
    };
    let mut ends = vec![0f32; rows];
    let mut cursor = 0;
    let tolerance = cs.fit_tolerance.map_or(f32::INFINITY, |v| {
        v.resolve_px(0.).unwrap_or(cs.font_size).max(0.)
    });
    let reverse = cs
        .extra_properties
        .get("grid-lanes-direction")
        .is_some_and(|v| v.contains("track-reverse"));
    let mut items: Vec<_> = grid
        .children
        .iter()
        .filter(|c| !is_out_of_flow(c, styles))
        .collect();
    items.sort_by_key(|child| style_of(child, styles).map_or(0, |s| s.order));
    for child in items {
        let (fixed, span) = placement_to_cell(
            style_of(child, styles).and_then(|s| if vertical { s.grid_column } else { s.grid_row }),
            rows,
        );
        if fixed.unwrap_or(0) + span > rows {
            return None;
        }
        let (row, x) = select_lane(&[], &ends, span, cursor, fixed, tolerance, reverse);
        let m = child.dimensions.margin;
        let use_minimum = style_of(child, styles).map_or(minimum, |s| {
            s.width_min_content || (minimum && !s.width_max_content)
        });
        // Fixed rows already determine the inherited sizes at the
        // selected position, even during shrink-to-fit measurement.
        let transferred = style_of(child, styles)
            .filter(|s| shares_grid_axis(s, s.writing_mode != style::WritingMode::HorizontalTb))
            .and_then(|_| {
                let heights = tracks
                    .get(row..row + span)?
                    .iter()
                    .map(|t| match t {
                        style::TrackSize::Px(h) => Some(*h),
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>()?;
                let width = standalone_width(child, &heights, track_gap, styles, measurer, || {
                    let source = cs.grid_patterns[usize::from(!vertical)]
                        .as_ref()
                        .map(|p| p.expanded_names(1))
                        .unwrap_or_default();
                    (
                        inherited_names(
                            &source,
                            cs.grid_areas.as_deref(),
                            vertical,
                            0,
                            row..row + span,
                            fixed.is_none(),
                        ),
                        reversed_axis(cs, false),
                    )
                })?;
                let d = &child.dimensions;
                Some(width + d.padding.left + d.padding.right + d.border.left + d.border.right)
            });
        let width = transferred
            .or_else(|| {
                let s = style_of(child, styles)?;
                if !s.grid_lanes
                    || !shares_grid_axis(s, s.writing_mode != style::WritingMode::HorizontalTb)
                    || s.width.is_some()
                    || s.width_pct.is_some()
                {
                    return None;
                }
                let d = &child.dimensions;
                intrinsic_row_lane_width(child, s, span, styles, measurer, use_minimum)
                    .map(|w| w + d.border.left + d.border.right + d.padding.left + d.padding.right)
            })
            .unwrap_or_else(|| intrinsic_width_for(child, styles, measurer, use_minimum))
            .max(crate::intrinsic::definite_min_border_width(child, styles));
        let end = x + (width + m.left + m.right + packing_gap).max(0.);
        ends[row..row + span].fill(end);
        if fixed.is_none() {
            cursor = if reverse { rows - row } else { row + span } % rows;
        }
    }
    Some((ends.into_iter().fold(0f32, f32::max) - packing_gap).max(0.))
}

/// Transfer a definite lane height to the content width used for packing.
fn row_ratio_width(
    child: &LayoutBox,
    cs: &style::ComputedStyle,
    h: f32,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Option<f32> {
    let item = style_of(child, styles)?;
    let d = &child.dimensions;
    let edges = d.border.left + d.border.right + d.padding.left + d.padding.right;

    let ratio = item.aspect_ratio?;
    if item.width.is_some()
        || item.width_pct.is_some()
        || item.height.is_some()
        || (item.height_pct.is_none()
            && !matches!(item_alignment(item, cs, false), "normal" | "stretch"))
    {
        return None;
    }
    let v = d.border.top + d.border.bottom + d.padding.top + d.padding.bottom;
    // Once the row is chosen a percentage uses that row's full
    // content size. Only an automatic height stretches between margins.
    let preferred = if let Some(fraction) = item.height_pct {
        let used = h * fraction + item.height_pct_offset;
        if item.box_sizing == style::BoxSizing::BorderBox {
            used - v
        } else {
            used
        }
    } else {
        h - d.margin.top - d.margin.bottom - v
    };
    let height = clamp_height(child, preferred.max(0.), h, styles);
    Some(
        if item.box_sizing == style::BoxSizing::BorderBox && !item.aspect_ratio_auto {
            ((height + v) * ratio - edges).max(0.)
        } else {
            height * ratio
        },
    )
}

/// After row placement a subgrid may have a new definite block size.
/// Propagate it through inherited rows before packing standalone columns.
/// Return a content width only when a descendant transfers a ratio.
fn standalone_width(
    grid: &LayoutBox,
    inherited: &[f32],
    gap: f32,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    inherited_lines: impl FnOnce() -> (Vec<Vec<String>>, bool),
) -> Option<f32> {
    use style::TrackSize::*;
    let cs = style_of(grid, styles)?;
    let vertical = cs.writing_mode != style::WritingMode::HorizontalTb;
    if !shares_grid_axis(cs, vertical)
        || cs.width.is_some()
        || cs.width_pct.is_some()
        || inherited.is_empty()
    {
        return None;
    }
    // Resolve the same inherited names during packing as in final
    // placement. Items in the same area stack in sequence.
    let names = cs
        .grid_lanes
        .then(|| {
            let (mut lines, reversed) = inherited_lines();
            if reversed != reversed_axis(cs, false) {
                lines.reverse();
            }
            add_local_names(&mut lines, cs, vertical);
            lines
        })
        .filter(|lines| lines.iter().any(|line| !line.is_empty()));
    let d = &grid.dimensions;
    let mut rows = inherited.to_vec();
    let last = rows.len() - 1;
    rows[0] = (rows[0] - d.margin.top - d.border.top - d.padding.top).max(0.);
    rows[last] = (rows[last] - d.margin.bottom - d.border.bottom - d.padding.bottom).max(0.);
    let (mut row_gap, packing_gap, tracks) = if vertical {
        (cs.column_gap, cs.row_gap, &cs.grid_template_rows)
    } else {
        (cs.row_gap, cs.column_gap, &cs.grid_template_columns)
    };
    let _ = subgrid_gap(
        &mut rows,
        gap,
        &mut row_gap,
        if vertical {
            !cs.column_gap_normal
        } else {
            cs.gap_fractions[0].is_some()
        },
    );
    let mut cols = vec![0f32; tracks.len().max(1)];
    for (width, track) in cols.iter_mut().zip(tracks) {
        match track {
            Px(w) => *width = *w,
            Auto | MaxContent | MinContent => (),
            _ => return None,
        }
    }
    let mut ends = vec![0f32; rows.len()];
    let mut cursor = 0;
    let mut transferred = false;
    let tolerance = cs.fit_tolerance.map_or(f32::INFINITY, |v| {
        v.resolve_px(0.).unwrap_or(cs.font_size).max(0.)
    });
    let reverse = cs
        .extra_properties
        .get("grid-lanes-direction")
        .is_some_and(|v| v.contains("track-reverse"));
    let mut items: Vec<_> = grid
        .children
        .iter()
        .filter(|c| !is_out_of_flow(c, styles))
        .collect();
    items.sort_by_key(|child| style_of(child, styles).map_or(0, |s| s.order));
    for child in items {
        let item = style_of(child, styles)?;
        let (fixed, span) = placement_to_cell(
            if let Some(names) = &names {
                constrain_subgrid(
                    named_placement(item, vertical, names, rows.len() + 1),
                    Some(rows.len()),
                )
            } else if vertical {
                item.grid_column
            } else {
                item.grid_row
            },
            rows.len(),
        );
        if fixed.unwrap_or(0) + span > rows.len() {
            return None;
        }
        let (row, x) = if cs.grid_lanes {
            select_lane(&[], &ends, span, cursor, fixed, tolerance, reverse)
        } else {
            (fixed.unwrap_or(0), 0.)
        };
        let area = &rows[row..row + span];
        let d = &child.dimensions;
        let h = area.iter().sum::<f32>() + row_gap * (span - 1) as f32;
        let edges = d.border.left + d.border.right + d.padding.left + d.padding.right;
        let preferred = standalone_width(
            child,
            area,
            row_gap,
            styles,
            measurer,
            <(Vec<Vec<String>>, bool)>::default,
        )
        .map(|width| width + edges)
        .or_else(|| row_ratio_width(child, cs, h, styles).map(|w| w + edges));
        transferred |= preferred.is_some();
        let width = preferred
            .unwrap_or_else(|| intrinsic_width(child, styles, measurer))
            .min(item_max_width(child, styles))
            .max(item_min_width(child, styles))
            + d.margin.left
            + d.margin.right;
        if cs.grid_lanes {
            // Multiple items in the same inherited lane contribute their
            // combined packing extent, even without a preferred ratio.
            transferred |= x > 0.;
            ends[row..row + span].fill(x + (width + packing_gap).max(0.));
            if fixed.is_none() {
                cursor = (if reverse {
                    rows.len() - row
                } else {
                    row + span
                }) % rows.len();
            }
        } else {
            let (col, span) = placement_to_cell(
                if vertical {
                    item.grid_row
                } else {
                    item.grid_column
                },
                cols.len(),
            );
            let col = col.unwrap_or(cursor);
            if col >= cols.len() || span != 1 {
                return None;
            }
            if !matches!(tracks.get(col), Some(Px(_))) {
                cols[col] = cols[col].max(width);
            }
            cursor = (col + 1) % cols.len();
        }
    }
    transferred.then(|| {
        if cs.grid_lanes {
            (ends.into_iter().fold(0f32, f32::max) - packing_gap).max(0.)
        } else {
            cols.iter().sum::<f32>() + packing_gap * (cols.len() - 1) as f32
        }
    })
}

/// A single inherited row receives all of the subgrid's in-flow
/// children, including those placed into different implicit columns.
fn single_shared_row_height(
    sub: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> Option<f32> {
    let s = style_of(sub, styles)?;
    if s.writing_mode != style::WritingMode::HorizontalTb || !shares_grid_axis(s, false) {
        return None;
    }
    let d = &sub.dimensions;
    let edges = d.padding.top + d.padding.bottom + d.border.top + d.border.bottom;
    let height = sub
        .children
        .iter()
        .filter(|item| !is_out_of_flow(item, styles))
        .map(|item| {
            let d = &item.dimensions;
            let outer = single_shared_row_height(item, styles, measurer).unwrap_or_else(|| {
                let h = crate::flex::intrinsic_cross_height(item, styles, measurer);
                clamp_height(item, h, 0., styles)
                    + d.padding.top
                    + d.padding.bottom
                    + d.border.top
                    + d.border.bottom
            });
            outer + d.margin.top + d.margin.bottom
        })
        .fold(0., f32::max);
    Some(height + edges)
}

/// Row-major placement in flow coordinates. Transpose the axes for
/// column flow. Store intervals so large spans do not require a cell map.
#[derive(Default)]
struct GridFlow {
    occupied: HashMap<usize, Vec<std::ops::Range<usize>>>,
    locked_cursors: HashMap<usize, usize>,
    minor_count: usize,
    cursor_r: usize,
    cursor_c: usize,
}

impl GridFlow {
    fn place(
        &mut self,
        major: Option<usize>,
        minor: Option<usize>,
        major_span: usize,
        minor_span: usize,
        dense: bool,
    ) -> (usize, usize) {
        self.minor_count = self.minor_count.max(minor.unwrap_or(0) + minor_span);
        if dense {
            self.cursor_r = 0;
            self.cursor_c = 0;
        }
        let fits = |r: usize, c: usize| {
            (r..r + major_span).all(|row| {
                self.occupied.get(&row).is_none_or(|ranges| {
                    ranges
                        .iter()
                        .all(|used| used.end <= c || c + minor_span <= used.start)
                })
            })
        };
        let (r, c) = match (major, minor) {
            (Some(r), Some(c)) => (r, c),
            (Some(r), None) => {
                let mut c = if dense {
                    0
                } else {
                    *self.locked_cursors.get(&r).unwrap_or(&0)
                };
                while !fits(r, c) {
                    c += 1;
                }
                self.locked_cursors.insert(r, c + minor_span);
                (r, c)
            }
            (None, Some(c)) => {
                let mut r = self.cursor_r + usize::from(c < self.cursor_c);
                while !fits(r, c) {
                    r += 1;
                }
                (r, c)
            }
            (None, None) => {
                let (mut r, mut c) = (self.cursor_r, self.cursor_c);
                loop {
                    if c + minor_span > self.minor_count {
                        r += 1;
                        c = 0;
                    }
                    if fits(r, c) {
                        break;
                    }
                    c += 1;
                }
                (r, c)
            }
        };
        self.minor_count = self.minor_count.max(c + minor_span);
        for row in r..r + major_span {
            self.occupied
                .entry(row)
                .or_default()
                .push(c..c + minor_span);
        }
        if major.is_none() {
            self.cursor_r = r;
            self.cursor_c = c + minor_span;
            if self.cursor_c >= self.minor_count {
                self.cursor_c = 0;
                self.cursor_r += 1;
            }
        }
        (r, c)
    }
}

/// Measure implicit auto columns before an enclosing shrink-to-fit
/// block chooses its line width. Spanning items occupy every crossed
/// column even when their own width is smaller than the other items.
pub(crate) fn intrinsic_flow_columns(
    items: &[&LayoutBox],
    cs: &style::ComputedStyle,
    rows: usize,
    minimum: bool,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> f32 {
    let mut flow = GridFlow {
        minor_count: rows,
        ..Default::default()
    };
    let dense = cs
        .extra_properties
        .get("grid-auto-flow")
        .is_some_and(|v| v.contains("dense"));
    let vertical = cs.writing_mode != style::WritingMode::HorizontalTb;
    let (cols_len, gap) = if vertical {
        (cs.grid_template_rows.len(), cs.row_gap)
    } else {
        (cs.grid_template_columns.len(), cs.column_gap)
    };
    let mut placements = items
        .iter()
        .map(|&item| {
            let style = style_of(item, styles);
            let (col, cols) = placement_to_cell(
                style.and_then(|s| if vertical { s.grid_row } else { s.grid_column }),
                cols_len,
            );
            let (row, height) = placement_to_cell(
                style.and_then(|s| if vertical { s.grid_column } else { s.grid_row }),
                rows,
            );
            (item, col, cols, row, height)
        })
        .collect::<Vec<_>>();
    placements.sort_by_key(|(_, col, _, row, _)| (col.is_none(), col.is_some() && row.is_none()));
    let mut widths = vec![0f32; cols_len.max(1)];
    let mut spans = Vec::new();
    for (item, col, cols, row, height) in placements {
        let (start, _) = flow.place(col, row, cols, height, dense);
        if widths.len() < start + cols {
            widths.resize(start + cols, 0.);
        }
        let m = item.dimensions.margin;
        let width = if let Some(nested) = style_of(item, styles).filter(|s| {
            vertical
                && shares_grid_axis(s, false)
                && s.writing_mode == style::WritingMode::HorizontalTb
                && s.grid_template_columns.is_empty()
                && s.width.is_none()
                && s.width_pct.is_none()
                && s.extra_properties
                    .get("grid-auto-flow")
                    .is_some_and(|v| v.starts_with("column"))
        }) {
            // The vertical parent's column span determines how many
            // inherited rows the horizontal grid fills before wrapping.
            let mut children = item
                .children
                .iter()
                .filter(|c| !is_out_of_flow(c, styles))
                .collect::<Vec<_>>();
            children.sort_by_key(|c| style_of(c, styles).map_or(0, |s| s.order));
            let d = &item.dimensions;
            intrinsic_flow_columns(&children, nested, height, minimum, styles, measurer)
                + d.padding.left
                + d.padding.right
                + d.border.left
                + d.border.right
        } else if minimum && explicit_width(item, styles).is_none() {
            crate::table::cell_min_content_width(item, styles, measurer)
        } else {
            intrinsic_width(item, styles, measurer)
        };
        let outer = width.max(item_min_width(item, styles)) + m.left + m.right;
        if cols == 1 {
            widths[start] = widths[start].max(outer);
        } else {
            let gutters = gap * (cols - 1) as f32;
            let min = if minimum || explicit_width(item, styles).is_some() {
                outer
            } else {
                crate::table::cell_min_content_width(item, styles, measurer)
                    .max(item_min_width(item, styles))
                    + m.left
                    + m.right
            };
            spans.push((cols, start, min - gutters, outer - gutters));
        }
    }
    if !spans.is_empty() {
        let mut minima = widths.clone();
        let tracks = vec![style::TrackSize::Auto; widths.len()];
        let occupied = widths.iter().map(|&w| w > 0.).collect::<Vec<_>>();
        spans.sort_by_key(|s| s.0);
        for group in spans.chunk_by(|a, b| a.0 == b.0) {
            let mut contributions = std::collections::BTreeMap::new();
            for &(_, start, min, max) in group {
                let pair = contributions.entry(start).or_insert((min, max));
                pair.0 = pair.0.max(min);
                pair.1 = pair.1.max(max);
            }
            apply_span_group(
                &tracks,
                &occupied,
                0.,
                group[0].0,
                (&minima.clone(), &widths.clone()),
                (&mut minima, &mut widths),
                contributions,
            );
        }
    }
    widths.iter().sum::<f32>() + gap * (widths.len() - 1) as f32
}

#[derive(Default)]
pub(crate) struct GridSpace {
    /// Flex and grid item layout already resolved the physical width.
    pub assigned_width: bool,
    pub assigned_height: Option<f32>,
    pub containing_height: f32,
    pub repeat_height: f32,
    pub ratio_minimum: bool,
    pub fit_available: Option<f32>,
}

/// Resolve grid placement and track sizes, then lay out each item in its area.
pub(crate) fn layout_grid(
    boxx: &mut LayoutBox,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    space: GridSpace,
) -> f32 {
    let GridSpace {
        assigned_width,
        assigned_height,
        containing_height,
        repeat_height,
        ratio_minimum,
        fit_available,
    } = space;
    let mut cs = style_of(boxx, styles).cloned().unwrap_or_default();
    if let Some(original) = style_of(boxx, styles) {
        for t in cs
            .grid_template_columns
            .iter_mut()
            .chain(&mut cs.grid_template_rows)
            .chain(&mut cs.grid_auto_columns)
            .chain(&mut cs.grid_auto_rows)
        {
            *t = font_track(*t, original, measurer);
        }
    }
    let mut content = boxx.dimensions.content;
    let gutters = if boxx.style.clips_overflow {
        cs.scrollbar_gutters(false, boxx.style.auto_scrollbar)
    } else {
        style::Edges::default()
    };
    let container_h = assigned_height
        .or_else(|| explicit_height(boxx, styles))
        .or_else(|| {
            cs.contain_intrinsic_height
                .filter(|_| cs.contain_height && cs.height_pct.is_none())
        })
        // Track sizing uses the scrollport. An assigned height still
        // includes the horizontal scrollbar, whereas content.height
        // has already been inset by the parent formatting context.
        .map(|height| (height - gutters.top - gutters.bottom).max(0.))
        .or_else(|| (cs.height_pct.is_some() && content.height > 0.).then_some(content.height));
    // The sizing passes operate in physical x/y coordinates. Map logical
    // tracks and placements at the boundary, then restore CSSOM axis order.
    let vertical = cs.writing_mode != style::WritingMode::HorizontalTb;
    if vertical {
        cs.grid_patterns.swap(0, 1);
        std::mem::swap(&mut cs.grid_template_rows, &mut cs.grid_template_columns);
        std::mem::swap(&mut cs.grid_auto_rows, &mut cs.grid_auto_columns);
        std::mem::swap(&mut cs.row_gap, &mut cs.column_gap);
        cs.gap_fractions.swap(0, 1);
        std::mem::swap(&mut cs.align_content_css, &mut cs.justify_content_css);
    }
    cs.row_gap = (cs.row_gap
        + cs.gap_fractions[0].unwrap_or_default() * container_h.unwrap_or_default())
    .max(0.);
    cs.column_gap =
        (cs.column_gap + cs.gap_fractions[1].unwrap_or_default() * content.width).max(0.);
    let mut x_corrections = Vec::new();
    let mut y_corrections = Vec::new();
    let mut subgrid = [boxx.subgrid_columns.is_some(), boxx.subgrid_rows.is_some()];
    if vertical {
        subgrid.swap(0, 1);
    }
    let mut inherited_x = Vec::new();
    let mut inherited_y = Vec::new();
    let mut inherited_baselines = Vec::new();
    if let Some(area) = boxx.subgrid_rows.take() {
        let SubgridAxis {
            measuring,
            baselines,
            sizes: mut heights,
            gap,
            mut names,
            reversed,
        } = *area;
        if reversed != reversed_axis(&cs, false) {
            heights.reverse();
            names.reverse();
        }
        inherited_y = names;
        add_local_names(&mut inherited_y, &cs, vertical);
        let d = &boxx.dimensions;
        consume_subgrid_edges(
            &mut heights,
            reversed_axis(&cs, false),
            d.padding.top + d.border.top + d.margin.top + gutters.top,
            d.padding.bottom + d.border.bottom + d.margin.bottom + gutters.bottom,
        );
        let corrections = subgrid_gap(
            &mut heights,
            gap,
            &mut cs.row_gap,
            cs.gap_fractions[0].is_some(),
        );
        if !measuring {
            y_corrections = corrections;
        }
        if !baselines.is_empty() {
            inherited_baselines = baselines;
            if reversed != reversed_axis(&cs, false) {
                inherited_baselines.reverse();
            }
            let half = (cs.row_gap - gap) / 2.;
            let n = inherited_baselines.len();
            for (i, [first, last]) in inherited_baselines.iter_mut().enumerate() {
                *first -= if i == 0 {
                    d.padding.top + d.border.top + d.margin.top + gutters.top
                } else {
                    half
                };
                *last -= if i + 1 == n {
                    d.padding.bottom + d.border.bottom + d.margin.bottom + gutters.bottom
                } else {
                    half
                };
            }
        }
        cs.grid_template_rows = if measuring {
            vec![style::TrackSize::Auto; heights.len()]
        } else {
            heights.into_iter().map(style::TrackSize::Px).collect()
        };
    }
    let mut inherited_columns = Vec::new();
    if let Some(area) = boxx.subgrid_columns.take() {
        let SubgridAxis {
            measuring: _,
            mut baselines,
            sizes: mut widths,
            gap,
            mut names,
            reversed,
        } = *area;
        if reversed != reversed_axis(&cs, true) {
            widths.reverse();
            baselines.reverse();
            names.reverse();
        }
        inherited_x = names;
        add_local_names(&mut inherited_x, &cs, !vertical);
        // The outer lines coincide with the parent's. Consume the item's
        // padding, borders, margins and scrollbars at the outside edges.
        let d = &boxx.dimensions;
        consume_subgrid_edges(
            &mut widths,
            reversed_axis(&cs, true),
            d.padding.left + d.border.left + d.margin.left + gutters.left,
            d.padding.right + d.border.right + d.margin.right + gutters.right,
        );
        x_corrections = subgrid_gap(
            &mut widths,
            gap,
            &mut cs.column_gap,
            cs.gap_fractions[1].is_some(),
        );
        if !baselines.is_empty() {
            let half = (cs.column_gap - gap) / 2.;
            let n = baselines.len();
            for (i, [left, right]) in baselines.iter_mut().enumerate() {
                let physical = if reversed_axis(&cs, true) {
                    n - i - 1
                } else {
                    i
                };
                *left -= if physical == 0 {
                    d.margin.left + gutters.left + d.border.left + d.padding.left
                } else {
                    half
                };
                *right -= if physical + 1 == n {
                    d.margin.right + gutters.right + d.border.right + d.padding.right
                } else {
                    half
                };
            }
            inherited_columns = baselines;
        }
        cs.grid_template_columns = widths.into_iter().map(style::TrackSize::Px).collect();
    }

    // The layout tree is also traversed in paint and hit-test order.
    // Stable sorting preserves document order within each order group.
    if boxx
        .children
        .iter()
        .any(|c| crate::flex::order_of(c, styles) != 0)
    {
        boxx.children.sort_by_key(|c| {
            if is_out_of_flow(c, styles) {
                0
            } else {
                crate::flex::order_of(c, styles)
            }
        });
    }
    // In-flow item indices.
    let mut items: Vec<usize> = boxx
        .children
        .iter()
        .enumerate()
        .filter(|(_, c)| !is_out_of_flow(c, styles))
        .map(|(i, _)| i)
        .collect();

    // A definite placement before the first explicit line contributes
    // to implicit tracks only, even during the initial repeat estimate.
    let repeat_contribution = |i: usize, columns: bool, size: f32, gap: f32| {
        let axis = usize::from(columns == vertical);
        let tracks = if axis == 0 {
            &cs.grid_template_columns
        } else {
            &cs.grid_template_rows
        };
        let pattern = cs.grid_patterns[axis].as_deref();
        let placement = style_of(&boxx.children[i], styles).and_then(|s| {
            if let Some(pattern) = pattern {
                named_placement(s, columns, &pattern.expanded_names(1), tracks.len() + 1)
            } else if columns {
                s.grid_column
            } else {
                s.grid_row
            }
        });
        if matches!(
            placement,
            Some(style::GridPlacement {
                start: None,
                end: style::GridEnd::Line(1),
                ..
            })
        ) {
            return 0.;
        }
        // Divide a spanning item's contribution across its tracks after
        // removing the intervening gutters from the outer size.
        let (start, span) = placement_to_cell(placement, tracks.len());
        // Count intrinsic repeats using the same contributions as the
        // final track pass. A shared axis takes its size from descendants.
        let child = &boxx.children[i];
        let size = if cs.grid_lanes && span == 1 && !vertical {
            if columns {
                style_of(child, styles)
                    .filter(|s| shares_grid_axis(s, true))
                    .map_or(size, |s| {
                        subgrid_column_sizes(
                            child,
                            s,
                            vec![vec![]; 2],
                            SharedRows::default(),
                            gap,
                            styles,
                            measurer,
                        )[0]
                        .1
                    })
            } else {
                single_shared_row_height(child, styles, measurer).unwrap_or(size)
            }
        } else {
            size
        };
        let space = (size - gap * (span - 1) as f32).max(0.);
        if let Some((range, _)) = pattern
            .and_then(|p| p.repeat.as_ref())
            .filter(|(r, _)| !r.is_empty() && r.end <= tracks.len())
        {
            let unit = &tracks[range.clone()];
            if span > 1 && tracks.len() > 1 {
                // An unplaced span can cross a repeat boundary. Reserve
                // fixed tracks before sharing the remainder between the
                // intrinsic tracks at each possible starting position.
                // Include spans crossing the fixed prefix or suffix,
                // plus one full period of starts inside the repetition.
                let prefix = range.start.min(span - 1);
                let suffix = (tracks.len() - range.end).min(span - 1);
                let middle = (span - 1).div_ceil(unit.len()) * unit.len() + unit.len();
                let fixed = |i: usize| match if i < prefix {
                    tracks[range.start - prefix + i]
                } else if i < prefix + middle {
                    unit[(i - prefix) % unit.len()]
                } else {
                    tracks[range.end + i - prefix - middle]
                } {
                    style::TrackSize::Px(v) => Some(v),
                    style::TrackSize::FixedRange(_, v) => Some(v),
                    _ => None,
                };
                let mut sum = 0.;
                let mut flexible = 0;
                for i in 0..span {
                    if let Some(v) = fixed(i) {
                        sum += v;
                    } else {
                        flexible += 1;
                    }
                }
                let mut contribution = 0f32;
                let last = prefix + middle + suffix - span;
                for i in 0..=last {
                    let candidate = start.is_none_or(|s| {
                        if s < range.start {
                            s + prefix == range.start + i
                        } else {
                            i >= prefix
                                && i < prefix + unit.len()
                                && (s - range.start) % unit.len() == i - prefix
                        }
                    });
                    if flexible > 0 && candidate {
                        contribution = contribution.max((space - sum) / flexible as f32);
                    }
                    if i == last {
                        break;
                    }
                    if let Some(v) = fixed(i) {
                        sum -= v;
                    } else {
                        flexible -= 1;
                    }
                    if let Some(v) = fixed(i + span) {
                        sum += v;
                    } else {
                        flexible += 1;
                    }
                }
                return contribution;
            }
        }
        space / span as f32
    };
    // Column tracks: default to a single auto track if unspecified.
    let (mut col_tracks, cols_fit, col_count) = expand_pattern(
        &cs.grid_template_columns,
        cs.grid_patterns[0].as_deref(),
        content.width,
        cs.column_gap,
        |minimum| {
            items
                .iter()
                .map(|&i| {
                    repeat_contribution(
                        i,
                        !vertical,
                        if minimum {
                            let child = &boxx.children[i];
                            if explicit_width(child, styles).is_some() {
                                intrinsic_width(child, styles, measurer)
                            } else {
                                crate::table::cell_min_content_width(child, styles, measurer)
                            }
                        } else {
                            intrinsic_width(&boxx.children[i], styles, measurer)
                        },
                        cs.column_gap,
                    )
                })
                .fold(0., f32::max)
        },
    );
    let sized_columns = col_tracks.len();
    if let Some(areas) = cs
        .grid_areas
        .as_ref()
        .filter(|_| !subgrid[usize::from(vertical)])
    {
        col_tracks.resize(
            col_tracks
                .len()
                .max(if vertical { areas.rows } else { areas.columns }),
            style::TrackSize::Auto,
        );
    }
    let x_names = cs.grid_patterns[0]
        .as_ref()
        .map(|p| p.expanded_names(col_count))
        .unwrap_or(inherited_x);
    let shared_x = subgrid[usize::from(vertical)].then_some(col_tracks.len());
    let x_placement_names = cs.grid_areas.as_deref().map(|areas| {
        inherited_names(
            &x_names,
            Some(areas),
            !vertical,
            0,
            0..col_tracks.len(),
            false,
        )
    });
    let x_line_count = col_tracks.len() + 1;
    let x_placement = |s: &style::ComputedStyle| {
        constrain_subgrid(
            named_placement(
                s,
                !vertical,
                x_placement_names.as_deref().unwrap_or(&x_names),
                x_line_count,
            ),
            shared_x,
        )
    };
    let before_cols = prepend_implicit_tracks(
        &mut col_tracks,
        &cs.grid_auto_columns,
        items
            .iter()
            .filter_map(|&i| x_placement(style_of(&boxx.children[i], styles)?)),
    );
    let col_start = col_tracks.len();
    if col_tracks.is_empty() {
        col_tracks.push(style::TrackSize::Auto);
    }
    // A fallback cell supplies space for auto-placement, but it does
    // not move the final explicit line used by negative indices.
    let explicit_cols = col_start;
    let mut num_cols = col_tracks.len();

    // Determine number of rows: explicit rows, else enough to fit all items row-major.
    let (mut explicit_rows, rows_fit, row_count) = expand_pattern(
        &cs.grid_template_rows,
        cs.grid_patterns[1].as_deref(),
        // The repeat extent determines the count only. Implicit rows
        // still contribute to an auto height before min/max clamping.
        container_h.unwrap_or(repeat_height),
        cs.row_gap,
        |_| {
            items
                .iter()
                .map(|&i| {
                    let item = &boxx.children[i];
                    let height = if cs.grid_lanes
                        && !vertical
                        && explicit_height(item, styles).is_none()
                        && explicit_width(item, styles).is_some()
                        && item
                            .children
                            .iter()
                            .any(|c| matches!(c.content, BoxContent::Text(_)))
                    {
                        // A definite packing-axis width wraps text before
                        // it contributes to the row repetition count.
                        let mut probe = item.clone();
                        let d = &item.dimensions;
                        probe.dimensions.content.width = (intrinsic_width(item, styles, measurer)
                            - d.border.left
                            - d.border.right
                            - d.padding.left
                            - d.padding.right)
                            .max(0.);
                        layout_flex_item_contents(&mut probe, ctx, styles, measurer)
                    } else {
                        crate::flex::intrinsic_cross_height(item, styles, measurer)
                    };
                    repeat_contribution(i, vertical, height, cs.row_gap)
                })
                .fold(0., f32::max)
        },
    );
    let sized_rows = explicit_rows.len();
    if let Some(areas) = cs
        .grid_areas
        .as_ref()
        .filter(|_| !subgrid[usize::from(!vertical)])
    {
        explicit_rows.resize(
            explicit_rows
                .len()
                .max(if vertical { areas.columns } else { areas.rows }),
            style::TrackSize::Auto,
        );
    }
    let y_names = cs.grid_patterns[1]
        .as_ref()
        .map(|p| p.expanded_names(row_count))
        .unwrap_or(inherited_y);
    let shared_y = subgrid[usize::from(!vertical)].then_some(explicit_rows.len());
    let y_placement_names = cs.grid_areas.as_deref().map(|areas| {
        inherited_names(
            &y_names,
            Some(areas),
            vertical,
            0,
            0..explicit_rows.len(),
            false,
        )
    });
    let y_line_count = explicit_rows.len() + 1;
    let y_placement = |s: &style::ComputedStyle| {
        constrain_subgrid(
            named_placement(
                s,
                vertical,
                y_placement_names.as_deref().unwrap_or(&y_names),
                y_line_count,
            ),
            shared_y,
        )
    };
    let flow = cs
        .extra_properties
        .get("grid-auto-flow")
        .map_or("row", String::as_str);
    let column_flow = (flow.starts_with("column") ^ vertical) && !cs.grid_lanes;
    let dense = flow.ends_with("dense");
    let direction = cs
        .extra_properties
        .get("grid-lanes-direction")
        .map_or("normal", String::as_str);
    let row_lanes = cs.grid_lanes
        && if direction == "normal" {
            // With both templates specified, normal uses the logical columns.
            // A subgrid that establishes an independent formatting
            // context retains its declared axis even without shared sizes.
            let subgrid_template = |name: &str| {
                cs.extra_properties
                    .get(name)
                    .is_some_and(|v| v.split_whitespace().next() == Some("subgrid"))
            };
            let rows = !explicit_rows.is_empty()
                || subgrid_template(if vertical {
                    "grid-template-columns"
                } else {
                    "grid-template-rows"
                });
            let columns = !cs.grid_template_columns.is_empty()
                || subgrid_template(if vertical {
                    "grid-template-rows"
                } else {
                    "grid-template-columns"
                });
            if vertical {
                rows || !columns
            } else {
                rows && !columns
            }
        } else {
            direction.starts_with("row") ^ vertical
        };
    // Choose the lane direction from the explicit templates. Negative
    // line numbers on the packing axis cannot create implicit tracks.
    let before_rows = if cs.grid_lanes && !row_lanes {
        0
    } else {
        prepend_implicit_tracks(
            &mut explicit_rows,
            &cs.grid_auto_rows,
            items
                .iter()
                .filter_map(|&i| y_placement(style_of(&boxx.children[i], styles)?)),
        )
    };
    let track_reverse = cs.grid_lanes && direction.contains("track-reverse");
    let fill_reverse = cs.grid_lanes && direction.contains("fill-reverse");
    let num_rows = explicit_rows.len().max(1);

    // Row heights: resolve explicit row tracks; for auto/implicit rows use a content estimate.
    let row_template = if explicit_rows.is_empty() {
        vec![style::TrackSize::Auto; num_rows]
    } else {
        // pad with Auto if fewer tracks than rows
        let mut v = explicit_rows.clone();
        while v.len() < num_rows {
            v.push(style::TrackSize::Auto);
        }
        v
    };

    // Place items into (row, col, col_span, row_span) cells, row-major.
    struct Placed {
        idx: usize,
        row: usize,
        col: usize,
        col_span: usize,
        row_span: usize,
        // A lane item has no column tracks. Keep its packed offset and used content width.
        lane: Option<(f32, f32)>,
    }
    let mut placed: Vec<Placed> = Vec::new();
    let mut cursor_r = 0usize;
    let mut cursor_c = 0usize;
    // CSS placement phases: definite positions, row-locked, then remaining items.
    // Stable sorting preserves source order within each phase.
    let column_lanes = cs.grid_lanes && !row_lanes;
    // Fit tolerance is relative to the grid axis. During intrinsic
    // measurement that axis may still be indefinite. Resolve it again
    // when the tracks and the content box are known.
    let lane_tolerance = |basis| {
        cs.fit_tolerance.map_or(f32::INFINITY, |value| {
            value.resolve_px(basis).unwrap_or(cs.font_size).max(0.)
        })
    };
    let tolerance = lane_tolerance(container_h.unwrap_or_default());
    let mut wrapped_lane_item = false;
    let mut lane_ends = if row_lanes {
        vec![
            0f32;
            items
                .iter()
                .filter_map(|&i| {
                    let placement = y_placement(style_of(&boxx.children[i], styles)?);
                    let (start, span) = placement_to_cell(
                        shift_positive(placement, before_rows),
                        explicit_rows.len(),
                    );
                    Some(start.unwrap_or_default() + span)
                })
                .max()
                .unwrap_or(0)
                .max(num_rows)
        ]
    } else {
        Vec::new()
    };
    items.sort_by_key(|&i| {
        if cs.grid_lanes {
            return (
                0,
                style_of(&boxx.children[i], styles).map_or(0, |s| s.order),
            );
        }
        let Some(cs) = style_of(&boxx.children[i], styles) else {
            return (2, 0);
        };
        let row = placement_to_cell(y_placement(cs), num_rows).0.is_some();
        let col = placement_to_cell(x_placement(cs), explicit_cols)
            .0
            .is_some();
        let locked = if column_flow { col } else { row };
        let phase = if row && col {
            0
        } else if locked {
            1
        } else {
            2
        };
        (phase, cs.order)
    });
    // Establish the implicit minor axis before auto-placement. A wide
    // span late in source order also affects the wrapping of earlier items.
    let mut minor_count = if column_flow { num_rows } else { num_cols };
    for &idx in &items {
        let Some(item) = style_of(&boxx.children[idx], styles) else {
            continue;
        };
        let (start, span) = if column_flow {
            placement_to_cell(
                shift_positive(y_placement(item), before_rows),
                explicit_rows.len(),
            )
        } else {
            placement_to_cell(
                shift_positive(x_placement(item), before_cols),
                explicit_cols,
            )
        };
        minor_count = minor_count.max(start.unwrap_or_default() + span);
    }
    let mut flow = GridFlow {
        minor_count,
        ..Default::default()
    };
    for &i in &items {
        let child = &mut boxx.children[i];
        let ccs = style_of(child, styles).cloned().unwrap_or_default();
        // Explicit placement?
        let (col, col_span) = placement_to_cell(
            shift_positive(x_placement(&ccs), before_cols),
            explicit_cols,
        );
        let (row_opt, row_span) = match y_placement(&ccs) {
            Some(p) => placement_to_cell(shift_positive(Some(p), before_rows), explicit_rows.len()),
            None => (None, 1),
        };

        if row_lanes {
            let (row, x) = select_lane(
                &[],
                &lane_ends,
                row_span,
                cursor_r,
                row_opt,
                tolerance,
                track_reverse,
            );
            let d = &child.dimensions;
            let margins = d.margin.left + d.margin.right;
            let edges = d.padding.left + d.padding.right + d.border.left + d.border.right;
            let wrapped = if ccs.writing_mode != style::WritingMode::HorizontalTb
                && ccs.width_pct.is_none()
            {
                orthogonal_contribution(child, None, ctx, styles, measurer)
                    .map(|width| (width - edges).max(0.))
            } else {
                None
            };
            wrapped_lane_item |= wrapped.is_some();
            let width = wrapped
                .or_else(|| grid_item_width(child, &ccs, content.width, &cs, styles, measurer))
                .unwrap_or_else(|| {
                    // An auto-sized item on the packing axis is fit-content.
                    // Wrap at the available width without breaking a word.
                    let preferred = intrinsic_width(child, styles, measurer);
                    let available = content.width - margins;
                    let outer = if ccs.writing_mode == style::WritingMode::HorizontalTb
                        && preferred > available
                    {
                        let min = crate::table::cell_min_content_width(child, styles, measurer);
                        preferred.min(available.max(min))
                    } else {
                        preferred
                    };
                    clamp_width(child, (outer - edges).max(0.), content.width, styles)
                });
            lane_ends[row..row + row_span]
                .fill(x + (width + edges + margins + cs.column_gap).max(0.));
            // Definite placements occupy lanes but leave the auto cursor alone.
            if row_opt.is_none() {
                cursor_r = if track_reverse {
                    lane_ends.len() - row
                } else {
                    row + row_span
                } % lane_ends.len();
            }
            placed.push(Placed {
                idx: i,
                row,
                col: 0,
                col_span: 1,
                row_span,
                lane: Some((x, width)),
            });
            continue;
        }
        if column_lanes {
            // Use a provisional column for intrinsic sizing. The actual lane
            // depends on preceding items' heights at their final track widths.
            num_cols = num_cols.max(col.unwrap_or_default() + col_span);
            let start = col.unwrap_or_else(|| {
                if cursor_c + col_span <= num_cols {
                    cursor_c
                } else {
                    0
                }
            });
            if col.is_none() {
                cursor_c = (start + col_span) % num_cols;
            }
            placed.push(Placed {
                idx: i,
                row: 0,
                col: start,
                col_span,
                row_span: 1,
                lane: None,
            });
            continue;
        }
        // Run the same placement algorithm in flow coordinates. Column
        // flow fills rows first and creates implicit columns as it wraps.
        let (major, minor, major_span, minor_span) = if column_flow {
            (col, row_opt, col_span, row_span)
        } else {
            (row_opt, col, row_span, col_span)
        };
        let (r, c) = flow.place(major, minor, major_span, minor_span, dense);
        let (final_r, final_c) = if column_flow { (c, r) } else { (r, c) };
        let final_c = shared_x.map_or(final_c, |n| final_c.min(n.saturating_sub(1)));
        let final_r = shared_y.map_or(final_r, |n| final_r.min(n.saturating_sub(1)));
        let col_span =
            shared_x.map_or(col_span, |n| col_span.min(n.saturating_sub(final_c).max(1)));
        let row_span =
            shared_y.map_or(row_span, |n| row_span.min(n.saturating_sub(final_r).max(1)));
        num_cols = num_cols.max(final_c + col_span);
        placed.push(Placed {
            idx: i,
            row: final_r,
            col: final_c,
            col_span,
            row_span,
            lane: None,
        });
    }

    // Recompute number of rows actually used.
    let used_rows = placed
        .iter()
        .map(|p| p.row + p.row_span)
        .max()
        .unwrap_or(num_rows)
        .max(num_rows);
    let mut row_tmpl = row_template;
    while row_tmpl.len() < used_rows {
        row_tmpl.push(style::TrackSize::Auto);
    }

    // Tracks created by grid-template-areas belong to the explicit grid
    // for placement, but their sizes come from the same repeating list as
    // implicit tracks. Start that list after the last authored size.
    col_tracks.resize(num_cols, style::TrackSize::Auto);
    for (track, size) in col_tracks[before_cols + sized_columns..]
        .iter_mut()
        .zip(cs.grid_auto_columns.iter().cycle())
    {
        *track = *size;
    }
    for (track, size) in row_tmpl[before_rows + sized_rows..]
        .iter_mut()
        .zip(cs.grid_auto_rows.iter().cycle())
    {
        *track = *size;
    }
    // The internal fallback cell supports placement only. No implicit
    // tracks exist until an in-flow item creates them.
    if placed.is_empty() {
        if col_start == 0 {
            col_tracks.fill(style::TrackSize::Px(0.));
        }
        if explicit_rows.is_empty() {
            row_tmpl.fill(style::TrackSize::Px(0.));
        }
    }
    // Inspect both explicit and implicit columns before resolving
    // minmax() percentages. A used track size must not feed back into
    // the intrinsic content box that supplied its percentage basis.
    let cyclic_columns = col_tracks.iter().any(|track| {
        use style::{TrackBound, TrackSize::*};
        let relative = |bound: &TrackBound| matches!(bound,TrackBound::Length(v) if !matches!(v,style::InsetValue::Length(_)));
        match track {
            Pct(_) | Calc { .. } => true,
            MinMax(min, max) => relative(min) || relative(max),
            _ => false,
        }
    });
    let unresolved = (cyclic_columns
        && cs.width_min_content
        && !vertical
        && !cs.grid_lanes
        && !subgrid[0]
        && !cs.contain_width)
        .then(|| col_tracks.clone());
    for track in &mut col_tracks {
        *track = match (*track, unresolved.is_some()) {
            (style::TrackSize::Pct(_), true) => style::TrackSize::Auto,
            (_, true) => resolve_relative_track(*track, None),
            _ => resolve_relative_track(*track, Some(content.width)),
        };
    }
    let mut cyclic_rows = Vec::new();
    for (index, track) in row_tmpl.iter_mut().enumerate() {
        if container_h.is_none() && !column_lanes {
            match *track {
                style::TrackSize::Calc { pct, offset } => cyclic_rows.push((index, pct, offset)),
                style::TrackSize::Pct(pct) => cyclic_rows.push((index, pct, 0.)),
                _ => {}
            }
        }
        *track = resolve_relative_track(*track, container_h);
    }
    finish_repeats(
        &mut col_tracks,
        cols_fit.start + before_cols..cols_fit.end + before_cols,
        placed
            .iter()
            .filter(|p| p.lane.is_none())
            .map(|p| (p.col, p.col_span)),
    );
    // Establish auto-fit occupancy before packing. Definite items
    // contribute their own tracks without advancing the auto cursor.
    let mut provisional = 0;
    finish_repeats(
        &mut row_tmpl,
        rows_fit.start + before_rows..rows_fit.end + before_rows,
        placed.iter().map(|p| {
            if !row_lanes
                || style_of(&boxx.children[p.idx], styles)
                    .is_some_and(|s| placement_to_cell(y_placement(s), num_rows).0.is_some())
            {
                return (p.row, p.row_span);
            }
            let start = if provisional + p.row_span <= used_rows {
                provisional
            } else {
                0
            };
            provisional = start + p.row_span;
            (
                if track_reverse {
                    used_rows - provisional
                } else {
                    start
                },
                p.row_span,
            )
        }),
    );
    // Orthogonal text contributes inline sizes to the rows. Resolve these
    // before measuring columns so line wrapping uses the entire row span.
    let mut mixed_rows = None;
    if !vertical
        && !cs.grid_lanes
        && !subgrid[1]
        && placed.iter().any(|p| {
            style_of(&boxx.children[p.idx], styles)
                .is_some_and(|s| s.writing_mode != style::WritingMode::HorizontalTb)
        })
    {
        let mixed = placed.iter().any(|p| {
            style_of(&boxx.children[p.idx], styles)
                .is_some_and(|s| s.writing_mode == style::WritingMode::HorizontalTb)
        });
        let min_rows = mixed
            && row_tmpl
                .iter()
                .all(|t| matches!(t, style::TrackSize::MinContent));
        if let Some(height) = container_h.or(min_rows.then_some(0.)) {
            let available = if min_rows {
                fit_available.unwrap_or(content.width)
            } else {
                content.width
            };
            if let Some(mut sizes) = orthogonal_text_rows(
                &row_tmpl,
                height,
                cs.row_gap,
                placed
                    .iter()
                    .map(|p| (p.row, p.row_span, &boxx.children[p.idx], available)),
                ctx,
                styles,
                measurer,
            ) {
                stretch_auto_rows(&row_tmpl, &mut sizes, height, &cs);
                if mixed {
                    mixed_rows = Some((row_tmpl.clone(), height));
                }
                for (track, size) in row_tmpl.iter_mut().zip(sizes) {
                    *track = style::TrackSize::Px(size);
                }
            }
        }
    }
    // Under a max-content constraint, auto tracks grow to each column’s
    // max-content contribution, including implicit columns. Sharing the
    // viewport width would wrap each card before its scroller could overflow.
    // In vertical writing modes the physical width is the block axis.
    // Its automatic size follows the tracks rather than the parent's width.
    let auto_block_width =
        vertical && !assigned_width && cs.width.is_none() && cs.width_pct.is_none() && !subgrid[1];
    // If every inline track can reach its fixed growth limit, percentages
    // can use the resulting area even during block-axis measurement.
    let inline_limit = |track: &style::TrackSize, capped: bool| {
        use style::TrackSize::*;
        match *track {
            Px(v) => Some(v),
            Pct(pct) => container_h.map(|h| h * pct / 100.),
            AutoCapped(v) | MinContentCapped(v) | MaxContentCapped(v) | FixedRange(_, v)
                if capped =>
            {
                Some(v)
            }
            Collapsed => Some(0.),
            _ => None,
        }
    };
    let at_limits = vertical
        && container_h.is_some_and(|h| {
            row_tmpl
                .iter()
                .map(|track| inline_limit(track, true))
                .sum::<Option<f32>>()
                .is_some_and(|sum| sum + cs.row_gap * gap_count(&row_tmpl) as f32 <= h)
        });
    // When row sizes are definite, distributed alignment is part of
    // the space available to an orthogonal item spanning multiple rows.
    let measured_gap = cs.row_gap
        + container_h
            .and_then(|height| {
                let sizes = row_tmpl
                    .iter()
                    .map(|track| inline_limit(track, at_limits))
                    .sum::<Option<f32>>()?;
                let free = height - sizes - cs.row_gap * gap_count(&row_tmpl) as f32;
                Some(track_distribution(&row_tmpl, free, &cs.align_content_css, false).1)
            })
            .unwrap_or_default();
    let inline_basis = |start: usize, span: usize| {
        let end = (start + span).min(row_tmpl.len());
        let basis = row_tmpl
            .get(start..end)?
            .iter()
            .map(|track| inline_limit(track, at_limits))
            .sum::<Option<f32>>()?;
        Some(basis + measured_gap * gap_count(&row_tmpl[start..end]) as f32)
    };
    if vertical {
        for item in &placed {
            let child = &mut boxx.children[item.idx];
            let Some(style) = style_of(child, styles) else {
                continue;
            };
            if let Some(size) = inline_basis(item.row, item.row_span) {
                crate::block::resolve_margin_percentages(child, style, size, measurer);
                crate::block::resolve_padding(child, style, size);
            }
        }
    }
    // A definite minimum gives an intrinsically sized grid free space
    // for auto track stretch after counting repetitions.
    let constrained_repeat = cs.grid_patterns[0]
        .as_ref()
        .is_some_and(|p| p.repeat.is_some())
        && clamp_width(boxx, 0., content.width, styles) > 0.;
    let max_constrained =
        matches!(cs.max_width,Some(style::SizeConstraint::Px(limit)) if content.width>=limit);
    // A max-content grid takes the sum of the track growth limits,
    // including contributions that placement split across columns.
    let max_content_grid = cs.width_max_content
        && !vertical
        && !cs.grid_lanes
        && !cs.contain_width
        && !cyclic_columns
        && cs.max_width.is_none()
        && !constrained_repeat;
    // Keep automatic minima distinct from growth limits until all
    // spanning contributions to a max-content grid have been distributed.
    let spanning_auto = max_content_grid && placed.iter().any(|p| p.col_span > 1);
    if ((cs.width_max_content && !max_constrained && !spanning_auto) || auto_block_width)
        && !row_lanes
        && !constrained_repeat
    {
        for track in &mut col_tracks {
            if *track == style::TrackSize::Auto {
                *track = style::TrackSize::MaxContent;
            }
        }
    }
    // Replaced items whose width follows their row height can determine
    // the intrinsic column widths. When every row contribution is independent
    // of the columns, resolve auto row stretch before collecting those widths.
    let needs_basis = !cs.grid_lanes
        && !vertical
        && placed.iter().any(|p| {
            let child = &boxx.children[p.idx];
            matches!(child.content, BoxContent::Image(_))
                || sole_block_child(child, styles).is_some_and(|c| {
                    matches!(c.content, BoxContent::Image(_))
                        && style_of(c, styles).is_some_and(|s| s.height_pct.is_some())
                })
                || style_of(child, styles)
                    .is_some_and(|s| shares_grid_axis(s, true) && shares_grid_axis(s, false))
        });
    let mut independent_rows = Vec::new();
    let mut independent = needs_basis;
    if needs_basis {
        independent_rows.resize(used_rows, 0f32);
        for p in &placed {
            let child = &boxx.children[p.idx];
            let d = &child.dimensions;
            if p.row_span != 1 || p.row >= used_rows {
                independent = false;
                continue;
            }
            let image_height =
                matches!(child.content, BoxContent::Image(_)).then_some(d.content.height);
            let height = explicit_height(child, styles).or(image_height).or_else(|| {
                let nested = sole_block_child(child, styles)?;
                let d = &nested.dimensions;
                let h = if matches!(nested.content, BoxContent::Image(_)) {
                    d.content.height
                } else {
                    explicit_height(nested, styles)?
                };
                Some(
                    h + d.padding.top
                        + d.padding.bottom
                        + d.border.top
                        + d.border.bottom
                        + d.margin.top
                        + d.margin.bottom,
                )
            });
            if let Some(h) = height {
                let edges = d.margin.top
                    + d.margin.bottom
                    + d.padding.top
                    + d.padding.bottom
                    + d.border.top
                    + d.border.bottom;
                independent_rows[p.row] =
                    independent_rows[p.row].max(clamp_height(child, h, 0., styles) + edges);
            } else {
                independent = false;
            }
        }
        if independent
            && row_tmpl.iter().all(|t| *t == style::TrackSize::Auto)
            && matches!(cs.align_content_css.as_str(), "normal" | "stretch")
        {
            if let Some(height) = container_h {
                let extra = (height
                    - independent_rows.iter().sum::<f32>()
                    - cs.row_gap * used_rows.saturating_sub(1) as f32)
                    .max(0.)
                    / used_rows.max(1) as f32;
                for h in &mut independent_rows {
                    *h += extra;
                }
            }
        }
    }
    // Resolve single-column contributions before sharing space with other tracks.
    let mut minima = vec![0f32; num_cols];
    let mut maxima = vec![0f32; num_cols];
    // Flexible tracks consume free space before alignment. First let an
    // adjacent auto track grow from its minimum up to max-content, so
    // breakable text is not forced down to the longest single word.
    let flex_sum = col_tracks
        .iter()
        .filter_map(|track| match track {
            style::TrackSize::MinFr(_, f)
            | style::TrackSize::Fr(f)
            | style::TrackSize::MaxContentFr(f) => Some(*f),
            _ => None,
        })
        .sum::<f32>();
    let flexible = flex_sum > 0.;
    let stretch = matches!(cs.justify_content_css.as_str(), "normal" | "stretch");
    // Auto maxima grow to content before any remaining space stretches
    // them. Keep fixed minima independent of the item's min-content size.
    let mut stretch_cols = Vec::new();
    // Auto-placed items can land in any lane. Collect the largest
    // contributions once, independently of the provisional packing order.
    let mut lane_min = 0f32;
    let mut lane_max = 0f32;
    let mut lane_auto = 0f32;
    let mut lane_floor = 0f32;
    let intrinsic_lane = column_lanes
        && col_tracks.iter().any(|t| {
            !matches!(
                t,
                style::TrackSize::Px(_) | style::TrackSize::Pct(_) | style::TrackSize::Collapsed
            )
        });
    // Share baselines along the physical x axis. Opposite block
    // directions share a group when one requests the last baseline and
    // the other the first. Measure distances from the common edge.
    let rtl = reversed_axis(&cs, true);
    // A synthesized baseline depends on the final border box. When a
    // percentage needs an intrinsically sized track, its measurement
    // during track sizing cannot supply that baseline. Use self-start.
    let depends_on_item = |track: &style::TrackSize| {
        use style::TrackSize::*;
        !matches!(track, Px(_) | Pct(_) | FixedRange(..) | Collapsed)
    };
    let cyclic_x = placed
        .iter()
        .filter(|p| {
            style_of(&boxx.children[p.idx], styles).is_some_and(|s| s.width_pct.is_some())
                && (boxx.children[p.idx].children.is_empty()
                    || style_of(&boxx.children[p.idx], styles)
                        .is_some_and(|s| s.writing_mode == style::WritingMode::HorizontalTb))
                && col_tracks[p.col..p.col + p.col_span]
                    .iter()
                    .any(depends_on_item)
        })
        .map(|p| p.idx)
        .collect::<std::collections::HashSet<_>>();
    let inline_baselines = |placed: &[Placed], boxx: &LayoutBox, cs: &style::ComputedStyle| {
        let mut x_baselines = vec![None; boxx.children.len()];
        let mut x_groups = vec![[0f32; 2]; num_cols];
        for p in placed {
            let child = &boxx.children[p.idx];
            let Some(s) = style_of(child, styles) else {
                continue;
            };
            if p.lane.is_some() || cyclic_x.contains(&p.idx) {
                continue;
            }
            let Some((from_right, offset)) = column_baseline(child, s, cs, styles, measurer) else {
                continue;
            };
            let column = if from_right ^ rtl {
                p.col + p.col_span - 1
            } else {
                p.col
            };
            let direction = usize::from(from_right);
            x_groups[column][direction] = x_groups[column][direction].max(offset);
            x_baselines[p.idx] = Some((column, direction, offset, from_right));
        }

        (x_baselines, x_groups)
    };
    let (mut x_baselines, mut x_groups) = inline_baselines(&placed, boxx, &cs);

    // Placement may add columns that were absent from the inline
    // shrink-to-fit estimate. Include the max-content flex fraction
    // before distributing space between explicit and implicit tracks.
    // A flex sum below one consumes only a fraction of the intrinsic
    // size. Recompute its definite tracks from that shrink-to-fit size.
    let implicit_flex = flexible
        && !row_lanes
        && !vertical
        && (before_cols > 0 || num_cols > col_start || flex_sum < 1.)
        && cs.display == style::Display::InlineGrid
        && cs.width.is_none()
        && cs.width_pct.is_none()
        && !cs.width_min_content
        && !subgrid[0]
        && !cs.contain_width;
    let baseline_flex = flexible
        && !cs.grid_lanes
        && x_baselines.iter().any(Option::is_some)
        && cs.display == style::Display::InlineGrid
        && cs.width.is_none()
        && cs.width_pct.is_none()
        && !cs.width_min_content
        && !subgrid[0]
        && !cs.contain_width;
    let mut intrinsic_fraction = 0f32;
    let mut transferred_columns = false;
    // Collect each item's contribution once, after placement has created
    // implicit tracks. An intrinsic minimum may exceed a fixed maximum.
    for p in placed
        .iter()
        .filter(|p| p.lane.is_none() && p.col_span == 1)
    {
        use style::TrackSize::*;
        let track = col_tracks[p.col];
        // A baseline shim participates in track sizing like an extra
        // margin on the alignment side of the item.
        let shim = x_baselines[p.idx]
            .filter(|_| !column_lanes || num_cols == 1)
            .map_or(0., |(col, side, offset, _)| x_groups[col][side] - offset);
        if implicit_flex && !baseline_flex {
            if let Fr(f) | MinFr(_, f) | MaxContentFr(f) = track {
                let item = &boxx.children[p.idx];
                let m = item.dimensions.margin;
                let width = intrinsic_width(item, styles, measurer) + m.left + m.right + shim;
                if f > 0. {
                    intrinsic_fraction = intrinsic_fraction.max(width / f.max(1.));
                }
            }
        }
        let unplaced = intrinsic_lane
            && placement_to_cell(
                style_of(&boxx.children[p.idx], styles).and_then(x_placement),
                explicit_cols,
            )
            .0
            .is_none();
        if !unplaced
            && !(baseline_flex && matches!(track, MinFr(..)))
            && !matches!(
                track,
                Auto | AutoCapped(_)
                    | FitContent(_)
                    | Fr(_)
                    | MinContent
                    | MaxContent
                    | MinAuto(_)
                    | MinIntrinsic(_)
                    | MaxIntrinsic(_)
                    | MinContentCapped(_)
                    | MaxContentCapped(_)
                    | MaxContentFr(_)
            )
        {
            continue;
        }
        let child = &boxx.children[p.idx];
        let margin = child.dimensions.margin;
        let edges = margin.left + margin.right + shim;
        // A text field scrolls its value internally. Use its size attribute
        // for intrinsic track sizing, not the length of the current value.
        let definite = child.input_size.is_some()
            || explicit_width(child, styles).is_some()
            || matches!(child.content, BoxContent::Image(_) | BoxContent::Widget(_))
            || style_of(child, styles).is_some_and(|s| s.width_max_content);
        // In column lanes, block percentages refer to the container,
        // since there is no row track on the packing axis.
        let row_height = if column_lanes {
            container_h
        } else if p.row_span == 1 {
            match row_tmpl.get(p.row) {
                Some(Px(v)) => Some(*v),
                Some(Pct(p)) => container_h.map(|h| h * p / 100.),
                Some(Auto) if independent => independent_rows.get(p.row).copied(),
                // A single stretched auto track supplies a definite inline
                // basis for the replaced item's percentage maximum.
                Some(Auto)
                    if vertical
                        && used_rows == 1
                        && matches!(cs.align_content_css.as_str(), "normal" | "stretch")
                        && matches!(child.content, BoxContent::Image(_))
                        && style_of(child, styles).is_some_and(|s| {
                            matches!(s.max_height, Some(style::SizeConstraint::Pct(_)))
                        }) =>
                {
                    container_h
                }
                _ => None,
            }
        } else {
            None
        };
        let area_height = row_height.or_else(|| {
            if !column_lanes && p.row_span > 1 {
                inline_basis(p.row, p.row_span)
            } else {
                None
            }
        });
        // A definite block size transfers through an aspect ratio
        // independently of the available row size. The automatic minimum
        // for a non-replaced item still protects unbreakable content.
        let preferred_ratio = style_of(child, styles).and_then(|s| {
            if s.aspect_ratio.is_none() || matches!(child.content, BoxContent::Image(_)) {
                return None;
            }
            let height = explicit_height(child, styles)?;
            let width = transferred_ratio_width(child, s, &cs, height, styles)?;
            Some(
                if s.min_width.is_none() && !scrollable_axis(s, "overflow-x") {
                    width.max(crate::table::cell_min_content_width(
                        child, styles, measurer,
                    ))
                } else {
                    width
                },
            )
        });
        let transferred = preferred_ratio.or_else(|| {
            area_height.and_then(|height| {
                let s = style_of(child, styles)?;
                if !matches!(child.content, BoxContent::Image(_)) {
                    return transferred_ratio_width(child, s, &cs, height, styles).or_else(|| {
                        nested_image_width(child, s, &cs, content.width, height, styles)
                    });
                }
                let width = transferred_image_width(child, s, &cs, content.width, height, styles)?;
                let d = &child.dimensions;
                Some(width + d.padding.left + d.padding.right + d.border.left + d.border.right)
            })
        });
        transferred_columns |= transferred.is_some();
        // A definite inline extent fixes the wrapping of orthogonal text
        // for both min-content and max-content block contributions.
        let fit_height = row_tmpl
            .get(p.row)
            .filter(|_| p.row_span == 1 && !column_lanes && !vertical)
            .and_then(|&track| text_wrap_limit(track, row_tmpl.len(), container_h))
            .and_then(|limit| fit_vertical_text(child, limit, styles, measurer));
        let orthogonal =
            orthogonal_contribution(child, area_height.or(fit_height), ctx, styles, measurer);
        // The item's own definite height can also force additional
        // vertical lines before the row tracks are sized.
        transferred_columns |= orthogonal.is_some();
        let min = if let Some(width) = transferred.or(orthogonal) {
            width
        } else if definite
            || style_of(child, styles).is_some_and(|s| {
                // A vertical subgrid's rows size its physical width.
                // Measure vertical text along its block axis even when
                // the rows themselves are shared with the parent.
                s.writing_mode != style::WritingMode::HorizontalTb
                    && (matches!(s.display, style::Display::Grid | style::Display::InlineGrid)
                        || child
                            .children
                            .iter()
                            .all(|c| matches!(c.content, BoxContent::Text(_))))
            })
        {
            intrinsic_width(child, styles, measurer)
        } else if style_of(child, styles).is_some_and(|s| {
            shares_grid_axis(s, false)
                && !shares_grid_axis(s, true)
                && !s.grid_lanes
                && s.grid_template_columns.is_empty()
                && s.writing_mode == style::WritingMode::HorizontalTb
        }) {
            // On the standalone axis each nested item contributes its
            // unbreakable content and its own box edges together.
            let d = &child.dimensions;
            let nested = child
                .children
                .iter()
                .filter(|c| !is_out_of_flow(c, styles))
                .map(|c| {
                    let m = c.dimensions.margin;
                    crate::table::cell_min_content_width(c, styles, measurer) + m.left + m.right
                })
                .fold(0., f32::max);
            nested + d.padding.left + d.padding.right + d.border.left + d.border.right
        } else if style_of(child, styles)
            .is_some_and(|s| is_flex_row(s) || s.column_count.is_some())
        {
            // Text alone misses flex bases and multi-column gutters.
            intrinsic_width_for(child, styles, measurer, true)
        } else {
            crate::table::cell_min_content_width(child, styles, measurer)
        };
        let ceiling = item_max_width(child, styles);
        let min = min.min(ceiling);
        // A definite minimum can exceed the intrinsic width of the icon
        // inside a control. Reserve its border box before sharing free space.
        let floor = match style_of(child, styles)
            .and_then(|s| s.extra_properties.get("min-width"))
            .map(String::as_str)
        {
            Some("max-content") => intrinsic_width(child, styles, measurer),
            Some("min-content") => crate::table::cell_min_content_width(child, styles, measurer),
            _ => item_min_width(child, styles),
        };
        // An auto track takes the item's minimum contribution. A
        // scrollable item has no automatic content minimum, and an
        // explicit min-width replaces it. Keep the full intrinsic width
        // for min-content tracks and for growth toward max-content.
        // A percentage on a replaced item depends on its own track.
        // Ignore its natural width for the automatic minimum only.
        let cyclic_image = matches!(child.content, BoxContent::Image(_))
            && style_of(child, styles).is_some_and(|s| {
                s.width_pct.is_some() || matches!(s.max_width, Some(style::SizeConstraint::Pct(_)))
            });
        if unplaced {
            let auto = if cyclic_image
                || !definite
                    && style_of(child, styles)
                        .is_some_and(|s| scrollable_axis(s, "overflow-x") || s.min_width.is_some())
            {
                floor
            } else {
                min.max(floor)
            };
            // Only the content-based part of an automatic minimum is
            // capped. Margins, decoration and a specified size still fit.
            let d = &child.dimensions;
            let outer = if explicit_width(child, styles).is_some() {
                min
            } else {
                d.padding.left + d.padding.right + d.border.left + d.border.right
            };
            lane_floor = lane_floor.max(outer.max(floor) + edges);
            lane_auto = lane_auto.max(auto + edges);
            lane_min = lane_min.max(min.max(floor) + edges);
            let max = if definite {
                min
            } else {
                intrinsic_width(child, styles, measurer)
            };
            lane_max = lane_max.max(max.min(ceiling).max(floor) + edges);
            continue;
        }
        let minimum = if matches!(track, Auto | AutoCapped(_))
            && !definite
            && style_of(child, styles)
                .is_some_and(|s| scrollable_axis(s, "overflow-x") || s.min_width.is_some())
        {
            let d = &child.dimensions;
            floor.max(d.padding.left + d.padding.right + d.border.left + d.border.right)
        } else {
            min.max(floor)
        };
        let min = if (matches!(track, Fr(_)) || (matches!(track, FitContent(_)) && !definite))
            && style_of(child, styles).is_some_and(|s| {
                s.min_width.is_some()
                    || scrollable_axis(s, "overflow-x")
                    || (s.width_pct.is_some() && matches!(child.content, BoxContent::Image(_)))
            }) {
            floor
        } else {
            minimum
        };
        // A fixed maximum limits an automatic content minimum. Explicit
        // minimum and preferred sizes can still exceed that maximum.
        let min = match track {
            Auto | AutoCapped(_) if cyclic_image => floor,
            AutoCapped(limit)
                if (!definite
                    || (matches!(child.content, BoxContent::Image(_))
                        && explicit_width(child, styles).is_none()))
                    && !style_of(child, styles)
                        .is_some_and(|s| s.width_min_content || s.width_fit_content) =>
            {
                let d = &child.dimensions;
                let decoration = d.padding.left + d.padding.right + d.border.left + d.border.right;
                min.min(limit - edges).max(floor).max(decoration)
            }
            _ => min,
        };
        minima[p.col] = minima[p.col].max(min + edges);
        if matches!(
            track,
            MaxContent
                | MaxContentFr(_)
                | MaxIntrinsic(_)
                | MaxContentCapped(_)
                | MinAuto(_)
                | FitContent(_)
        ) || track == Auto
            || (baseline_flex && matches!(track, MinFr(..)))
            || (matches!(track, Fr(_))
                && (cs.display == style::Display::InlineGrid || cs.float != style::Float::None))
        {
            let max = if let Some(width) = transferred.or(orthogonal) {
                width
            } else if style_of(child, styles).is_some_and(|s| {
                shares_grid_axis(s, false)
                    && !shares_grid_axis(s, true)
                    && s.writing_mode == style::WritingMode::HorizontalTb
                    && !s.grid_lanes
                    && s.grid_template_columns.is_empty()
                    && child.children.len() <= p.row_span
                    && s.width.is_none()
                    && s.width_pct.is_none()
            }) {
                // The shared-track pass below measures the standalone
                // columns individually. Inline siblings in different rows
                // must not contribute as one continuous text run.
                minimum
            } else if definite
                || style_of(child, styles).is_some_and(|s| {
                    s.width_min_content
                        || vertical
                            && x_baselines[p.idx].is_some_and(|(_, _, _, from_right)| from_right)
                            && s.writing_mode == style::WritingMode::HorizontalTb
                })
            {
                // An explicit min-content width also constrains the
                // item's contribution to the track's growth limit.
                minimum
            } else {
                intrinsic_width(child, styles, measurer)
            };
            maxima[p.col] = maxima[p.col].max(max.min(ceiling).max(floor) + edges);
        }
    }
    if intrinsic_lane {
        for (index, track) in col_tracks.iter().enumerate() {
            use style::TrackSize::*;
            let min = match track {
                Auto | Fr(_) | FitContent(_) => lane_auto,
                AutoCapped(limit) => lane_auto.min(*limit).max(lane_floor),
                MinContent | MaxContent | MinContentCapped(_) | MaxContentCapped(_)
                | MinIntrinsic(_) | MaxIntrinsic(_) | MinAuto(_) | MaxContentFr(_) => lane_min,
                _ => continue,
            };
            minima[index] = minima[index].max(min);
            maxima[index] = maxima[index].max(lane_max);
        }
    }
    // A subgrid's children participate directly in the shared tracks.
    // Its outer edges are extra margins only for the outermost tracks.
    let mut shared_columns = false;
    let has_column_baselines = x_baselines.iter().any(Option::is_some);
    for p in &mut placed {
        let sub = &boxx.children[p.idx];
        let Some(s) = style_of(sub, styles) else {
            continue;
        };
        if p.col_span == 1
            && (s.writing_mode == style::WritingMode::HorizontalTb || s.grid_lanes)
            && shares_grid_axis(s, s.writing_mode != style::WritingMode::HorizontalTb)
            && (s.grid_lanes
                || !s.grid_template_columns.is_empty()
                || (sub.children.len() <= p.row_span
                    && s.grid_template_columns
                        .iter()
                        .all(|t| *t == style::TrackSize::Auto))
                || s.extra_properties
                    .get("grid-auto-flow")
                    .is_some_and(|v| v.starts_with("column")))
        {
            shared_columns = true;
            let packed = if s.grid_lanes {
                intrinsic_row_lane_width(sub, s, p.row_span, styles, measurer, false)
            } else if !s.grid_template_columns.is_empty() {
                intrinsic_columns(sub, s, styles, measurer, cs.width_min_content)
            } else {
                None
            };
            let width = packed.unwrap_or_else(|| {
                let mut widths = Vec::<f32>::new();
                let column_flow = s
                    .extra_properties
                    .get("grid-auto-flow")
                    .is_some_and(|v| v.starts_with("column"));
                let mut cursor = 0;
                for item in sub.children.iter().filter(|c| !is_out_of_flow(c, styles)) {
                    let child_style = style_of(item, styles);
                    let (fixed_column, _) = placement_to_cell(
                        child_style.and_then(|s| s.grid_column),
                        s.grid_template_columns.len(),
                    );
                    let column = if column_flow {
                        fixed_column.unwrap_or_else(|| {
                            next_auto_column(
                                &mut cursor,
                                child_style.and_then(|s| s.grid_row),
                                p.row_span,
                            )
                        })
                    } else {
                        0
                    };
                    if column >= widths.len() {
                        widths.resize(column + 1, 0.);
                    }
                    let margin = item.dimensions.margin;
                    let preferred = intrinsic_width(item, styles, measurer)
                        .max(crate::intrinsic::definite_min_border_width(item, styles));
                    widths[column] = widths[column].max(preferred + margin.left + margin.right);
                }
                widths.iter().sum::<f32>() + s.column_gap * widths.len().saturating_sub(1) as f32
            });
            let d = &sub.dimensions;
            // The standalone columns occupy the scrollport. Reserve
            // its gutters before assigning the subgrid's packing width.
            let gutter = s.scrollbar_gutters(false, sub.style.auto_scrollbar);
            let reserved = gutter.left + gutter.right;
            let width = width + reserved;
            // The initial lane packing pass cannot see how the shared
            // rows constrain auto-placement in the standalone columns.
            // Use their measured width when packing the final positions.
            if s.width.is_none() && s.width_pct.is_none() {
                if let Some((_, packed_width)) = &mut p.lane {
                    // An automatic packing-axis size is fit-content. A
                    // definite lane container can constrain flexible columns
                    // and cause the text in a shared row to wrap.
                    let available = content.width
                        - d.margin.left
                        - d.margin.right
                        - d.border.left
                        - d.border.right
                        - d.padding.left
                        - d.padding.right;
                    // An auto-sized inline grid is still collecting its
                    // intrinsic width. Its provisional width is not a cap.
                    let shrink_to_fit = cs.display == style::Display::InlineGrid
                        && cs.width.is_none()
                        && cs.width_pct.is_none();
                    let fit = if !shrink_to_fit
                        && width > available
                        && !s.grid_template_columns.is_empty()
                        && !cs.width_max_content
                        && !s.width_max_content
                    {
                        let minimum = intrinsic_columns(sub, s, styles, measurer, true)
                            .map_or(width, |min| min + reserved);
                        width.min(available.max(minimum))
                    } else {
                        width
                    };
                    *packed_width = clamp_width(sub, fit, content.width, styles);
                }
            }
            // A specified standalone width was already accounted for
            // during normal item sizing. Overflowing descendants cannot
            // override it or an explicit maximum on the subgrid.
            if s.width.is_none() && s.width_pct.is_none() && !s.width_min_content {
                let border_width =
                    width + d.padding.left + d.padding.right + d.border.left + d.border.right;
                let size = border_width
                    .min(item_max_width(sub, styles))
                    .max(crate::intrinsic::definite_min_border_width(sub, styles))
                    + d.margin.left
                    + d.margin.right;
                // A single implicit column has the ordinary item's
                // min-content contribution already collected above.
                // Raising it to max-content would prevent line wrapping.
                if s.grid_lanes
                    || !s.grid_template_columns.is_empty()
                    || s.extra_properties
                        .get("grid-auto-flow")
                        .is_some_and(|v| v.starts_with("column"))
                {
                    // A standalone auto column can wrap when its shared
                    // rows are laid out. Use its minimum contribution for
                    // the track floor and keep the preferred size as the limit.
                    let minimum = if !s.grid_lanes && !s.width_max_content {
                        intrinsic_columns(sub, s, styles, measurer, true)
                            .map(|min| {
                                (border_width - width + reserved + min)
                                    .min(item_max_width(sub, styles))
                                    .max(crate::intrinsic::definite_min_border_width(sub, styles))
                                    + d.margin.left
                                    + d.margin.right
                            })
                            .unwrap_or(size)
                    } else {
                        size
                    };
                    minima[p.col] = minima[p.col].max(minimum);
                }
                maxima[p.col] = maxima[p.col].max(size);
            }
        }
        if !shares_grid_axis(s, s.writing_mode == style::WritingMode::HorizontalTb) {
            continue;
        }
        shared_columns = true;
        let reverse = reversed_axis(s, true) != reversed_axis(&cs, true);
        let ambiguous =
            column_lanes && placement_to_cell(x_placement(s), explicit_cols).0.is_none();
        let mut names = inherited_names(
            &x_names,
            cs.grid_areas.as_deref(),
            !vertical,
            before_cols,
            p.col..p.col + p.col_span,
            ambiguous,
        );
        if reverse {
            names.reverse();
        }
        let height = if p.row_span == 1 && shares_grid_axis(s, false) {
            inline_basis(p.row, 1)
                .or_else(|| independent_rows.get(p.row).copied().filter(|h| *h > 0.))
        } else {
            None
        };
        let inline_min = if column_lanes {
            standalone_inline_minimum(sub, s, styles, measurer)
        } else {
            None
        };
        let contributions = subgrid_column_sizes(
            sub,
            s,
            names,
            SharedRows {
                wrap: inline_min.map(|h| (ctx, h)),
                count: p.row_span,
                height,
                baselines: if (ambiguous && p.col_span < num_cols) || !has_column_baselines {
                    Vec::new()
                } else {
                    let mut groups = x_groups[p.col..p.col + p.col_span].to_vec();
                    if reverse {
                        groups.reverse();
                    }
                    groups
                },
            },
            cs.column_gap,
            styles,
            measurer,
        );
        // Before packing, an auto-placed subgrid can contribute its
        // largest edge requirement to any lane, including an empty lane.
        if ambiguous {
            let (min, max) = contributions
                .iter()
                .fold((0f32, 0f32), |(a, b), &(lo, hi)| (a.max(lo), b.max(hi)));
            for (lo, hi) in minima.iter_mut().zip(&mut maxima) {
                *lo = lo.max(min);
                *hi = hi.max(max);
            }
            continue;
        }
        for (local, (min, max)) in contributions.into_iter().enumerate() {
            let index = p.col
                + if reverse {
                    p.col_span - 1 - local
                } else {
                    local
                };
            if index < num_cols {
                minima[index] = minima[index].max(min);
                maxima[index] = maxima[index].max(max);
            }
        }
    }
    // Distribute only the unmet part of a spanning contribution, in
    // increasing span order. Flexible tracks have their own sizing phase.
    let mut flex_spans = Vec::new();
    let mut spanning: Vec<_> = placed
        .iter()
        .filter(|p| p.col_span > 1 && p.lane.is_none())
        .collect();
    spanning.sort_by_key(|p| p.col_span);
    // All items with an equal span see the same starting sizes. Apply
    // the largest planned increase per track after the group is complete.
    // A non-spanning item may establish a finite zero growth limit.
    // Distinguish that case from a track with no contributions at all.
    let mut occupied = vec![false; num_cols];
    for item in placed
        .iter()
        .filter(|p| p.lane.is_none() && p.col_span == 1)
    {
        occupied[item.col] = true;
    }
    let mut min_content_limits = Vec::<f32>::new();
    for group in spanning.chunk_by(|a, b| a.col_span == b.col_span) {
        let initial_min = minima.clone();
        let initial_max = maxima.clone();
        let mut contributions = std::collections::BTreeMap::new();
        for p in group {
            use style::TrackSize::*;
            // An unplaced lane item contributes at every possible start.
            // Different starts can cross different types of tracks.
            let any_lane = column_lanes
                && placement_to_cell(
                    style_of(&boxx.children[p.idx], styles).and_then(x_placement),
                    explicit_cols,
                )
                .0
                .is_none();
            let starts = if any_lane {
                0..=num_cols - p.col_span
            } else {
                p.col..=p.col
            };
            for start in starts {
                let range = start..start + p.col_span;
                let tracks = &col_tracks[range.clone()];
                if any_lane && tracks.contains(&Collapsed) {
                    continue;
                }
                if tracks
                    .iter()
                    .any(|t| matches!(t, Fr(_) | MinFr(..) | MaxContentFr(_)))
                {
                    let child = &boxx.children[p.idx];
                    let d = &child.dimensions;
                    let min = match style_of(child, styles)
                        .and_then(|s| s.extra_properties.get("min-width"))
                        .map(String::as_str)
                    {
                        Some("min-content") => {
                            crate::table::cell_min_content_width(child, styles, measurer)
                        }
                        Some("max-content") => intrinsic_width(child, styles, measurer),
                        _ if explicit_width(child, styles).is_some() => {
                            intrinsic_width(child, styles, measurer)
                                .max(item_min_width(child, styles))
                        }
                        // Under a min-content constraint the flexible tracks
                        // must absorb the spanning item's limited min-content
                        // contribution after the fixed tracks and gaps.
                        _ if cs.width_min_content => {
                            crate::table::cell_min_content_width(child, styles, measurer)
                                .min(item_max_width(child, styles))
                                .max(item_min_width(child, styles))
                        }
                        _ => item_min_width(child, styles)
                            .max(d.border.left + d.border.right + d.padding.left + d.padding.right),
                    };
                    flex_spans.push((
                        range,
                        min + d.margin.left + d.margin.right
                            - cs.column_gap * gap_count(tracks) as f32,
                    ));
                    continue;
                }
                if tracks.iter().all(|t| matches!(t, AutoCapped(_))) {
                    let child = &boxx.children[p.idx];
                    let d = &child.dimensions;
                    let preferred = if explicit_width(child, styles).is_some() {
                        intrinsic_width(child, styles, measurer)
                    } else {
                        d.border.left + d.border.right + d.padding.left + d.padding.right
                    };
                    let mut plan = initial_min[range.clone()].to_vec();
                    distribute_capped_minimum(
                        tracks,
                        &mut plan,
                        preferred.max(item_min_width(child, styles))
                            + d.margin.left
                            + d.margin.right
                            - cs.column_gap * gap_count(tracks) as f32,
                    );
                    for (i, value) in range.zip(plan) {
                        minima[i] = minima[i].max(value);
                    }
                    continue;
                }
                if !tracks.iter().any(|t| {
                    matches!(
                        t,
                        Auto | MinContent
                            | MaxContent
                            | MinContentCapped(_)
                            | MaxContentCapped(_)
                            | FitContent(_)
                            | MaxIntrinsic(_)
                            | MinIntrinsic(_)
                            | MinAuto(_)
                    )
                }) {
                    continue;
                }
                let child = &boxx.children[p.idx];
                let s = style_of(child, styles);
                if s.is_some_and(|c| {
                    shares_grid_axis(c, c.writing_mode == style::WritingMode::HorizontalTb)
                }) {
                    continue;
                }
                let m = child.dimensions.margin;
                let edges = m.left + m.right - cs.column_gap * gap_count(tracks) as f32;
                let floor = match s
                    .and_then(|s| s.extra_properties.get("min-width"))
                    .map(String::as_str)
                {
                    Some("max-content") => intrinsic_width(child, styles, measurer),
                    Some("min-content") => {
                        crate::table::cell_min_content_width(child, styles, measurer)
                    }
                    _ => item_min_width(child, styles),
                };
                // A definite row can force an orthogonal item onto
                // several lines even when it spans multiple columns.
                let wrapped = s
                    .filter(|s| s.writing_mode != style::WritingMode::HorizontalTb)
                    .and_then(|_| {
                        let height = inline_basis(p.row, p.row_span);
                        orthogonal_contribution(child, height, ctx, styles, measurer)
                    });
                let max = wrapped
                    .unwrap_or_else(|| intrinsic_width(child, styles, measurer))
                    .min(item_max_width(child, styles))
                    .max(floor)
                    + edges;
                let min = if wrapped.is_some() || explicit_width(child, styles).is_some() {
                    max
                } else if tracks.iter().any(|t| matches!(t, FitContent(_)))
                    && tracks
                        .iter()
                        .all(|t| matches!(t, FitContent(_) | MinAuto(_) | Px(_)))
                    && s.is_some_and(|s| s.min_width.is_some())
                {
                    // A fit-content track has an automatic minimum.
                    // An explicit item minimum replaces the content floor.
                    floor + edges
                } else if s.is_some_and(|s| {
                    scrollable_axis(s, "overflow-x")
                        || (s.min_width.is_some()
                            && tracks.iter().all(|t| {
                                matches!(t, Auto | AutoCapped(_) | Px(_) | FixedRange(..))
                            }))
                }) {
                    item_min_width(child, styles) + edges
                } else {
                    crate::table::cell_min_content_width(child, styles, measurer).max(floor) + edges
                };
                // A fixed minimum with a min-content maximum can grow
                // toward the item's min-content contribution. Preserve the
                // fixed floor when the available space is smaller.
                let mut max = max;
                if tracks.iter().any(|t| matches!(t, MinIntrinsic(_)))
                    && !tracks.iter().any(|t| {
                        matches!(
                            t,
                            Auto | MinContent
                                | MaxContent
                                | MinContentCapped(_)
                                | MaxContentCapped(_)
                                | FitContent(_)
                        )
                    })
                {
                    min_content_limits.resize(num_cols, 0.);
                    let mut rest = min;
                    let mut count = 0;
                    for (i, track) in range.clone().zip(tracks) {
                        rest -= match track {
                            MinIntrinsic(v) | MaxIntrinsic(v) | MinAuto(v) => {
                                count += 1;
                                initial_min[i].max(*v)
                            }
                            Px(v) | FixedRange(_, v) | Capped(v) => *v,
                            Pct(v) => content.width * v / 100.,
                            _ => initial_min[i],
                        };
                    }
                    if rest > 0. {
                        for (i, track) in range.clone().zip(tracks) {
                            if let MinIntrinsic(v) = track {
                                let limit = initial_min[i].max(*v) + rest / count as f32;
                                min_content_limits[i] = min_content_limits[i].max(limit);
                                // Only the other intrinsic maxima can absorb
                                // the remaining max-content contribution.
                                max -= limit - *v;
                            }
                        }
                    }
                }
                // Under a max-content constraint a spanning item's
                // preferred size participates in the automatic base-size
                // phase, before single-track growth limits are applied.
                let min = if spanning_auto && tracks.iter().all(|t| matches!(t, Auto)) {
                    max
                } else {
                    min
                };
                // Items crossing the same tracks share a minimum-sizing
                // phase. A larger minimum from one item reduces the space
                // left to distribute for another item's max-content size.
                let pair = contributions.entry(start).or_insert((min, max));
                pair.0 = pair.0.max(min);
                pair.1 = pair.1.max(max);
            }
        }
        apply_span_group(
            &col_tracks,
            &occupied,
            content.width,
            group[0].col_span,
            (&initial_min, &initial_max),
            (&mut minima, &mut maxima),
            contributions,
        );

        // A spanning minimum distributed beyond the other tracks'
        // growth limits increases the base itself, even when the
        // container is too narrow to maximize the tracks later.
        for (i, track) in col_tracks.iter_mut().enumerate() {
            if let style::TrackSize::MinIntrinsic(floor) | style::TrackSize::MaxIntrinsic(floor) =
                track
            {
                if minima[i] > initial_min[i] {
                    *floor = floor.max(minima[i]);
                }
            }
        }
    }
    apply_flex_spans(&col_tracks, &mut minima, flex_spans);
    // The packing pass now knows the block size of orthogonal text
    // wrapped at a definite height. Include any extra lines in the
    // shrink-to-fit width, without feeding percentage items back into it.
    if wrapped_lane_item
        && cs.display == style::Display::InlineGrid
        && cs.width.is_none()
        && cs.width_pct.is_none()
        && placed
            .iter()
            .all(|p| style_of(&boxx.children[p.idx], styles).is_none_or(|s| s.width_pct.is_none()))
    {
        let extent = lane_ends.iter().copied().fold(0f32, f32::max) - cs.column_gap;
        content.width = clamp_width(boxx, content.width.max(extent), content.width, styles);
        boxx.dimensions.content.width = content.width;
    }
    if (shared_columns
        || max_content_grid
        || has_column_baselines && !row_lanes && !cs.width_min_content
        || implicit_flex
        || transferred_columns && !cs.grid_lanes && !cs.width_min_content)
        && (max_content_grid
            || fit_available.is_some() && (transferred_columns || has_column_baselines)
            || cs.display == style::Display::InlineGrid
            || cs.float != style::Float::None)
        && cs.width.is_none()
        && cs.width_pct.is_none()
        && !subgrid[0]
    {
        // A spanning subgrid contributes through its individual
        // descendants. Recompute the indefinite flex fraction once
        // their max-content contributions have reached each track.
        if shared_columns || baseline_flex {
            for (track, width) in col_tracks.iter().zip(&maxima) {
                if let style::TrackSize::Fr(f)
                | style::TrackSize::MaxContentFr(f)
                | style::TrackSize::MinFr(_, f) = track
                {
                    if *f > 0. {
                        intrinsic_fraction = intrinsic_fraction.max(width / f.max(1.));
                    }
                }
            }
        }
        let width = col_tracks
            .iter()
            .enumerate()
            .map(|(i, track)| match track {
                style::TrackSize::Px(v) => Some(*v),
                style::TrackSize::Auto | style::TrackSize::MaxContent => {
                    Some(maxima[i].max(minima[i]))
                }
                style::TrackSize::MinContent => Some(minima[i]),
                style::TrackSize::FitContent(limit) => Some(maxima[i].min(*limit).max(minima[i])),
                style::TrackSize::MaxIntrinsic(floor) | style::TrackSize::MinAuto(floor) => {
                    Some(maxima[i].max(*floor))
                }
                style::TrackSize::MinIntrinsic(floor) => Some(minima[i].max(*floor)),
                style::TrackSize::Fr(f) | style::TrackSize::MaxContentFr(f)
                    if implicit_flex || shared_columns || baseline_flex =>
                {
                    Some(minima[i].max(intrinsic_fraction * f))
                }
                style::TrackSize::MinFr(min, f)
                    if implicit_flex || baseline_flex || shared_columns =>
                {
                    Some(min.max(intrinsic_fraction * f))
                }
                _ => None,
            })
            .sum::<Option<f32>>();
        if let Some(width) = width {
            // A standalone column inside a row subgrid describes that
            // item's width only. Other items can pack before or after it.
            let width = if row_lanes {
                let extent = lane_ends.iter().copied().fold(0f32, f32::max) - cs.column_gap;
                width.max(extent)
            } else {
                width
            };
            // Orthogonal wrapping can increase the preferred width
            // after the block's initial fit-content measurement.
            let preferred = width + cs.column_gap * gap_count(&col_tracks) as f32;
            let fitted = fit_available.map_or(preferred, |limit| preferred.min(limit));
            content.width = clamp_width(boxx, fitted, content.width, styles);
            boxx.dimensions.content.width = content.width;
        }
    }
    for (i, track) in col_tracks.iter_mut().enumerate() {
        if stretch && matches!(track, style::TrackSize::Auto | style::TrackSize::MinAuto(_)) {
            stretch_cols.push(i);
        }
        *track = match *track {
            style::TrackSize::Auto => {
                style::TrackSize::FixedRange(minima[i], maxima[i].max(minima[i]))
            }
            style::TrackSize::MinIntrinsic(floor) => style::TrackSize::FixedRange(
                floor,
                floor
                    .max(minima[i])
                    .max(min_content_limits.get(i).copied().unwrap_or_default()),
            ),
            style::TrackSize::Fr(f) => style::TrackSize::MinFr(minima[i], f),
            other => measured_track(other, minima[i], maxima[i]),
        };
    }
    // Min-content sizing has no free space to distribute to tracks.
    // Percentages still refer to the grid's content box.
    let min_constraint =
        !vertical && cs.width_min_content && !row_lanes && !subgrid[0] && !constrained_repeat;
    if let Some(authored) = unresolved {
        let widths = resolve_tracks(&col_tracks, 0., cs.column_gap, &minima);
        let intrinsic = widths.iter().sum::<f32>() + cs.column_gap * gap_count(&col_tracks) as f32;
        content.width = clamp_width(boxx, intrinsic, content.width, styles);
        boxx.dimensions.content.width = content.width;
        for (i, track) in authored.into_iter().enumerate() {
            if matches!(
                track,
                style::TrackSize::Pct(_)
                    | style::TrackSize::MinMax(..)
                    | style::TrackSize::Calc { .. }
            ) {
                col_tracks[i] = measured_track(
                    resolve_relative_track(track, Some(content.width)),
                    minima[i],
                    maxima[i],
                );
            }
        }
    }
    if min_constraint {
        for track in &mut col_tracks {
            if let style::TrackSize::Pct(p) = *track {
                *track = style::TrackSize::Px(content.width * p / 100.);
            }
        }
    }
    let baseline_sized = (cs.float != style::Float::None
        || (cs.display == style::Display::InlineGrid && !row_lanes && !subgrid[0]))
        && cs.width.is_none()
        && cs.width_pct.is_none()
        && has_column_baselines;
    let available = if min_constraint && !cyclic_columns {
        // The minimum constraint provides a definite lower bound on
        // available space even when preferred width is min-content.
        clamp_width(boxx, 0., content.width, styles)
    } else if baseline_sized && !flexible && !stretch {
        // A shrink-to-fit grid's preferred size includes the baseline
        // adjustment, even when the sizing function has a zero floor.
        content.width.max(
            col_tracks
                .iter()
                .map(|t| match t {
                    style::TrackSize::FixedRange(_, cap) | style::TrackSize::Px(cap) => *cap,
                    _ => 0.,
                })
                .sum::<f32>()
                + cs.column_gap * gap_count(&col_tracks) as f32,
        )
    } else {
        content.width
    };
    let mut col_widths = resolve_tracks(&col_tracks, available, cs.column_gap, &minima);
    if !min_constraint && !stretch_cols.is_empty() {
        let spare = (content.width
            - cs.column_gap * gap_count(&col_tracks) as f32
            - col_widths.iter().sum::<f32>())
        .max(0.);
        let share = spare / stretch_cols.len() as f32;
        for col in stretch_cols {
            col_widths[col] += share;
        }
    }
    // Placement phase order must not change painting/source order.
    if !cs.grid_lanes {
        placed.sort_by_key(|p| p.idx);
    }

    let natural_width =
        col_widths.iter().sum::<f32>() + cs.column_gap * gap_count(&col_tracks) as f32;
    // Placement can create fixed implicit columns after shrink-to-fit
    // measurement. Include those columns in the used intrinsic width.
    let implicit_fixed = (before_cols > 0
        || num_cols > col_start
        || cs
            .grid_template_columns
            .iter()
            .any(|track| matches!(track, style::TrackSize::AutoCapped(_))))
        && cs.width.is_none()
        && cs.width_pct.is_none()
        && (cs.float != style::Float::None
            || cs.width_fit_content
            || cs.display == style::Display::InlineGrid
            || (is_out_of_flow(boxx, styles) && (cs.left.is_none() || cs.right.is_none())))
        && col_tracks.iter().all(|t| {
            matches!(
                t,
                style::TrackSize::Px(_)
                    | style::TrackSize::AutoCapped(_)
                    | style::TrackSize::Collapsed
            )
        });
    // Spanning items in column flow can create additional intrinsic
    // columns that weren't available to the shrink-to-fit estimate.
    let implicit_growth = column_flow
        && cs.display == style::Display::InlineGrid
        && cs.width.is_none()
        && cs.width_pct.is_none()
        && cs.grid_template_columns.is_empty()
        && natural_width > content.width
        && !subgrid[0];
    if (cs.width_max_content
        || cs.width_min_content
        || auto_block_width
        || (cs.width_fit_content && transferred_columns && !cs.grid_lanes)
        || baseline_sized
        || implicit_fixed
        || implicit_growth)
        && !cyclic_columns
        && !constrained_repeat
        && !cs.contain_width
        && !row_lanes
    {
        content.width = if cs
            .max_width
            .is_some_and(|v| !matches!(v, style::SizeConstraint::Px(_)))
        {
            natural_width.min(content.width)
        } else {
            clamp_width(boxx, natural_width, content.width, styles)
        };
        boxx.dimensions.content.width = content.width;
    }
    let reverse_y = reversed_axis(&cs, false);
    let (lead, distributed) = if row_lanes {
        (0., 0.)
    } else {
        track_distribution(
            &col_tracks,
            content.width - natural_width,
            &cs.justify_content_css,
            rtl,
        )
    };
    cs.column_gap += distributed;
    let mut col_x = track_offsets(&col_tracks, &col_widths, cs.column_gap, lead);
    adjust_subgrid_lines(&mut col_x, &x_corrections);

    // Regular grids resolve widths inside a column span. Lane widths were
    // already resolved against the container during packing.
    let cell_width = |p: &Placed, container_width: f32| {
        if p.lane.is_some() {
            return container_width;
        }
        let end_col = (p.col + p.col_span).min(num_cols);
        area_extent(&col_widths, &x_corrections, p.col..end_col, cs.column_gap)
    };

    let resolved_align: Vec<style::AlignSelf> = boxx
        .children
        .iter()
        .map(|c| {
            let item = style_of(c, styles);
            // Normal alignment preserves a preferred ratio in a taller row.
            // Explicit stretch still fills the row.
            if item.is_some_and(|s| {
                (s.aspect_ratio.is_some()
                    || c.style.auto_image_ratio.is_some()
                    || matches!(c.content, BoxContent::Image(_)))
                    && item_alignment(s, &cs, false) == "normal"
            }) {
                return style::AlignSelf::FlexStart;
            }
            if cs.writing_mode != style::WritingMode::HorizontalTb {
                if let Some(value) = item.map(|s| item_alignment(s, &cs, false)) {
                    match value {
                        "baseline" | "first baseline" => return style::AlignSelf::Baseline,
                        "last baseline" => return style::AlignSelf::LastBaseline,
                        _ => {}
                    }
                }
                return match item
                    .and_then(|s| {
                        item_alignment(s, &cs, false)
                            .split_ascii_whitespace()
                            .next_back()
                    })
                    .unwrap_or("normal")
                {
                    "center" => style::AlignSelf::Center,
                    "end" | "self-end" | "flex-end" | "flow-end" => style::AlignSelf::FlexEnd,
                    "start" | "self-start" | "flex-start" | "flow-start" => {
                        style::AlignSelf::FlexStart
                    }
                    _ => style::AlignSelf::Stretch,
                };
            }
            match item.map(|s| s.align_self).unwrap_or(style::AlignSelf::Auto) {
                style::AlignSelf::Auto => crate::flex::align_items_to_self(cs.align_items),
                other => other,
            }
        })
        .collect();
    // Measure each placed item's real content height by laying its contents out at its actual cell
    // width. The single-line `intrinsic_cross_height` estimate used for auto rows badly
    // underestimates wrapped paragraphs and nested flex/block subtrees, which would let the row
    // collapse and following grid rows / siblings overlap. We capture the laid-out height here and
    // feed it into the auto-row sizing below. (Items are laid out again at their final cell rect
    // after row heights are known, so this is purely a measurement pass.)
    let mut subgrid_heights = HashMap::new();
    let mut measured_h: Vec<f32> = vec![0.0; boxx.children.len()];
    // Per-item baseline offsets (first/last line baseline from the item's margin-box top) and
    // margin-box height — used for cross-axis (`align-items`) baseline alignment within cells.
    let mut orthogonal_baselines = Vec::new();
    let mut groups = vec![[[0f32; 2]; 2]; used_rows];
    let mut shared_baselines = false;
    let mut column_groups = Vec::<[f32; 2]>::new();
    let mut first_bl: Vec<Option<f32>> = vec![None; boxx.children.len()];
    let mut last_bl: Vec<Option<f32>> = vec![None; boxx.children.len()];
    let mut mbox_h: Vec<f32> = vec![0.0; boxx.children.len()];
    let dense_lanes = cs
        .extra_properties
        .get("grid-lanes-pack")
        .is_some_and(|v| v == "dense");
    let mut occupied_lanes = LaneOccupancy::default();
    let tolerance = lane_tolerance(content.width);
    let mut packed = vec![None; if column_lanes { boxx.children.len() } else { 0 }];
    if column_lanes {
        lane_ends.resize(num_cols, 0.);
        cursor_c = 0;
    }
    for p in &mut placed {
        let mut y = 0.;
        let mut fixed = None;
        if column_lanes {
            let placement = style_of(&boxx.children[p.idx], styles).and_then(x_placement);
            fixed = placement_to_cell(shift_positive(placement, before_cols), explicit_cols).0;
            (p.col, y) = select_lane(
                &col_tracks,
                &lane_ends,
                p.col_span,
                cursor_c,
                fixed,
                tolerance,
                track_reverse,
            );
        }
        let w = cell_width(p, content.width);
        let item = &mut boxx.children[p.idx];
        if let Some(s) = style_of(item, styles) {
            let basis = if vertical {
                inline_basis(p.row, p.row_span)
                    .or(container_h)
                    .unwrap_or_default()
            } else {
                w
            };
            crate::block::resolve_margin_percentages(item, s, basis, measurer);
            crate::block::resolve_padding(item, s, basis);
            let m = item.dimensions.margin;
            item.used_margins = Some([m.top, m.right, m.bottom, m.left]);
        }
        if !row_lanes
            && style_of(item, styles).is_some_and(|s| {
                shares_grid_axis(s, s.writing_mode == style::WritingMode::HorizontalTb)
            })
        {
            let end = (p.col + p.col_span).min(num_cols);
            item.subgrid_columns = Some(Box::new(SubgridAxis {
                measuring: false,
                baselines: Vec::new(),
                sizes: col_widths[p.col..end].to_vec(),
                gap: cs.column_gap,
                names: inherited_names(
                    &x_names,
                    cs.grid_areas.as_deref(),
                    !vertical,
                    before_cols,
                    p.col..end,
                    column_lanes
                        && placement_to_cell(
                            style_of(item, styles).and_then(x_placement),
                            explicit_cols,
                        )
                        .0
                        .is_none(),
                ),
                reversed: reversed_axis(&cs, true),
            }));
        }
        let align = resolved_align[p.idx];
        let key = item.node.filter(|_| {
            matches!(item.content, BoxContent::Block)
                && item.generated_pseudo.is_none()
                && item.subgrid_columns.is_none()
                && !style_of(item, styles).is_some_and(|s| shares_grid_axis(s, false))
                && x_baselines[p.idx].is_none()
                && !matches!(
                    align,
                    style::AlignSelf::Baseline | style::AlignSelf::LastBaseline
                )
        });
        let constraints = GridConstraints {
            dimensions: item.dimensions,
            cell_width: w,
            lane_width: p.lane.map(|(_, width)| width),
            positioned: ctx.positioned,
            query_height: ctx.query_height,
            quirks_table_basis: ctx.quirks_table_basis,
            scrollport: ctx.scrollport,
            measuring_flex: ctx.measuring_flex,
            defer_stretch: ctx.defer_stretch,
        };
        if let Some(probe) = key
            .and_then(|id| ctx.grid_probes.borrow().get(&id).copied())
            .filter(|probe| probe.constraints == constraints)
        {
            measured_h[p.idx] = probe.height;
        } else {
            // Keep the structural children intact for final placement, notably nested table rows.
            let mut probe = boxx.children[p.idx].clone();
            let child = &mut probe;
            let m = child.dimensions.margin;
            let b = child.dimensions.border;
            let pad = child.dimensions.padding;
            let edges_h = m.left + m.right + b.left + b.right + pad.left + pad.right;
            let edges_v = m.top + m.bottom + b.top + b.bottom + pad.top + pad.bottom;
            let ccs = style_of(child, styles).cloned().unwrap_or_default();
            // Auto-placement needs the inherited row boundaries even before
            // sizing has established the heights of those rows.
            if !column_lanes
                && shares_grid_axis(&ccs, ccs.writing_mode != style::WritingMode::HorizontalTb)
            {
                let end_row = (p.row + p.row_span).min(used_rows);
                child.subgrid_rows = Some(Box::new(SubgridAxis {
                    measuring: true,
                    baselines: Vec::new(),
                    sizes: vec![0.; end_row - p.row],
                    gap: cs.row_gap,
                    names: inherited_names(
                        &y_names,
                        cs.grid_areas.as_deref(),
                        vertical,
                        before_rows,
                        p.row..end_row,
                        row_lanes && placement_to_cell(y_placement(&ccs), num_rows).0.is_none(),
                    ),
                    reversed: reversed_axis(&cs, false),
                }));
            }
            let cw = p
                .lane
                .map(|(_, width)| width)
                .or_else(|| grid_item_width(child, &ccs, w, &cs, styles, measurer))
                .unwrap_or_else(|| clamp_width(child, (w - edges_h).max(0.), w, styles));
            let image_ratio = if !child.style.independent_image_axes
                && matches!(child.content, BoxContent::Image(_))
                && child.dimensions.content.height > 0.
            {
                Some(child.dimensions.content.width / child.dimensions.content.height)
            } else {
                None
            };
            let constrained_width = cw != child.dimensions.content.width
                && (ccs.max_width.is_some() || ccs.min_width.is_some());
            child.dimensions.content.width = cw;
            // A percentage block size without a definite row basis
            // behaves as auto when transferring a preferred ratio.
            let auto_height = ccs.height.is_none()
                && (ccs.height_pct.is_none()
                    || container_h.is_none()
                    || (!column_lanes
                        && row_tmpl.get(p.row).is_some_and(|t| {
                            matches!(
                                t,
                                style::TrackSize::Auto
                                    | style::TrackSize::MinContent
                                    | style::TrackSize::MaxContent
                            )
                        })));
            if vertical && used_rows == 1 && matches!(child.content, BoxContent::Anonymous) {
                if let Some(h) = container_h {
                    child.dimensions.content.height = (h - edges_v).max(0.);
                }
            }
            let laid = if matches!(child.content, BoxContent::Image(_) | BoxContent::Widget(_)) {
                // A percentage width was indefinite when the image was built.
                // Transfer the resolved cell width before sizing the row, so the
                // bitmap's unscaled height cannot push following content down.
                if let Some(ratio) = child
                    .style
                    .auto_image_ratio
                    .or(image_ratio)
                    .filter(|ratio| {
                        *ratio > 0.
                            && (ccs.width_pct.is_some()
                                || constrained_width
                                || item_alignment(&ccs, &cs, true) == "stretch")
                            && auto_height
                    })
                {
                    let height = if ccs.aspect_ratio_auto {
                        cw / ratio
                    } else {
                        ratio_content_height(
                            &ccs,
                            cw,
                            edges_h - m.left - m.right,
                            edges_v - m.top - m.bottom,
                        )
                        .unwrap_or(cw / ratio)
                    };
                    child.dimensions.content.height =
                        clamp_height(child, height, content.height, styles);
                }
                child.dimensions.content.height
            } else {
                // The track has supplied a definite inline size even when the
                // item has no explicit width. Reserve its preferred block size
                // in the auto row before any descendants or images have loaded.
                // A cyclic percentage height behaves as auto while its
                // intrinsic row is sized, then resolves against the final row.
                let preferred = if auto_height {
                    ratio_content_height(
                        &ccs,
                        cw,
                        edges_h - m.left - m.right,
                        edges_v - m.top - m.bottom,
                    )
                } else {
                    None
                };
                // Percentage-height descendants depend on this definite ratio size,
                // even during the measurement pass before external images load.
                if let Some(height) = preferred {
                    child.dimensions.content.height = height;
                }
                let natural = layout_flex_item_contents(child, ctx, styles, measurer);
                natural.max(preferred.unwrap_or_default())
            };
            measured_h[p.idx] = laid;
            // A row subgrid's descendants join the parent's baseline
            // groups. Translate their contributions across each boundary
            // before sizing the parent tracks.
            if !vertical
                && !column_lanes
                && shares_grid_axis(&ccs, ccs.writing_mode != style::WritingMode::HorizontalTb)
            {
                if p.row_span > 1 && !ccs.grid_lanes {
                    for item in &child.children {
                        if let Some(id) = item.node {
                            subgrid_heights.insert(id, item.dimensions.content.height);
                        }
                    }
                }
                if let Some(geometry) = &child.grid_geometry {
                    let half = if ccs.writing_mode != style::WritingMode::HorizontalTb {
                        if ccs.column_gap_normal {
                            0.
                        } else {
                            (ccs.column_gap - cs.row_gap) / 2.
                        }
                    } else if ccs.gap_fractions[0].is_some() {
                        (ccs.row_gap - cs.row_gap) / 2.
                    } else {
                        0.
                    };
                    for (local, pair) in geometry.row_groups.iter().take(p.row_span).enumerate() {
                        let local = if reversed_axis(&ccs, false) != reversed_axis(&cs, false) {
                            p.row_span - local - 1
                        } else {
                            local
                        };
                        let Some(target) = groups.get_mut(p.row + local) else {
                            break;
                        };
                        let top = if local == 0 {
                            m.top + b.top + pad.top
                        } else {
                            half
                        };
                        let bottom = if local + 1 == p.row_span {
                            m.bottom + b.bottom + pad.bottom
                        } else {
                            half
                        };
                        for (group, &[above, below]) in target.iter_mut().zip(pair) {
                            if above > 0. || below > 0. {
                                shared_baselines = true;
                                group[0] = group[0].max(above + top);
                                group[1] = group[1].max(below + bottom);
                            }
                        }
                    }
                }
            }
            if !row_lanes
                && shares_grid_axis(&ccs, ccs.writing_mode == style::WritingMode::HorizontalTb)
            {
                if let Some(geometry) = child
                    .grid_geometry
                    .as_ref()
                    .filter(|g| !g.column_groups.is_empty())
                {
                    column_groups.resize(num_cols, [0.; 2]);
                    let half = if ccs.gap_fractions[1].is_some() {
                        (ccs.column_gap - cs.column_gap) / 2.
                    } else {
                        0.
                    };
                    let reverse = reversed_axis(&ccs, true) != rtl;
                    for (local, pair) in geometry.column_groups.iter().take(p.col_span).enumerate()
                    {
                        let index = if reverse {
                            p.col_span - 1 - local
                        } else {
                            local
                        };
                        let physical = if rtl { p.col_span - 1 - index } else { index };
                        let left = if physical == 0 {
                            m.left + b.left + pad.left
                        } else {
                            half
                        };
                        let right = if physical + 1 == p.col_span {
                            m.right + b.right + pad.right
                        } else {
                            half
                        };
                        let group = &mut column_groups[p.col + index];
                        for (side, edge) in [left, right].into_iter().enumerate() {
                            if pair[side] > 0. {
                                group[side] = group[side].max(pair[side] + edge);
                            }
                        }
                    }
                }
            }
            // A nested vertical grid can supply its own first/last line
            // only after its tracks have been measured.
            if let Some((_, _, offset, right)) = &mut x_baselines[p.idx] {
                let last = *right != ccs.writing_mode.block_reversed();
                // A synthesized alphabetic baseline follows the used
                // border edge after percentages and wrapping resolve.
                if *right
                    && (ccs.writing_mode == style::WritingMode::HorizontalTb
                        || child.children.is_empty())
                    && ccs.text_orientation == style::TextOrientation::Sideways
                {
                    *offset = cw + edges_h - m.left;
                }
                if let Some(distance) = child
                    .grid_geometry
                    .as_ref()
                    .and_then(|g| g.vertical_baselines[usize::from(last)])
                {
                    *offset = if *right {
                        m.right + b.right + pad.right + child.dimensions.content.width - distance
                    } else {
                        m.left + b.left + pad.left + distance
                    };
                }
            }
            if let Some(id) = key {
                ctx.grid_probes.borrow_mut().insert(
                    id,
                    GridProbe {
                        constraints,
                        height: laid,
                    },
                );
            }
            // A subgrid contributes its descendants' baselines on the
            // shared axis. Its own margin box must not join that group.
            if matches!(
                align,
                style::AlignSelf::Baseline | style::AlignSelf::LastBaseline
            ) && !shares_grid_axis(&ccs, ccs.writing_mode != style::WritingMode::HorizontalTb)
            {
                let last = align == style::AlignSelf::LastBaseline;
                // Orthogonal text can wrap along the row axis. Size the
                // baseline group from its unbreakable runs, then fit the
                // inline extent to the resolved row before final alignment.
                let source = &boxx.children[p.idx];
                let height = if !column_lanes
                    && p.row_span == 1
                    && ccs.writing_mode != style::WritingMode::HorizontalTb
                    && explicit_height(child, styles).is_none()
                    && ccs.height_pct.is_none()
                    && !source.children.is_empty()
                    && source
                        .children
                        .iter()
                        .all(|c| matches!(c.content, BoxContent::Text(_)))
                {
                    let min = crate::table::cell_min_content_width(source, styles, measurer);
                    let min = clamp_height(source, min.min(laid), 0., styles);
                    orthogonal_baselines.push((
                        p.idx,
                        p.row,
                        laid.max(min),
                        edges_v,
                        m.bottom,
                        last,
                    ));
                    measured_h[p.idx] = min;
                    min
                } else {
                    // The baseline offset is relative to the margin box.
                    // Convert a declared border-box height to content size
                    // before adding padding and borders to the measurement.
                    let definite = explicit_height(child, styles).or_else(|| {
                        let fraction = ccs.height_pct?;
                        if column_lanes || !child.children.is_empty() {
                            return None;
                        }
                        Some(inline_basis(p.row, p.row_span)? * fraction + ccs.height_pct_offset)
                    });
                    definite.map_or(laid, |h| {
                        if ccs.box_sizing == style::BoxSizing::BorderBox {
                            (h - b.top - b.bottom - pad.top - pad.bottom).max(0.)
                        } else {
                            h
                        }
                    })
                };
                // A synthesized baseline follows the used border edge,
                // including an empty item's minimum block size.
                let height = clamp_height(child, height, 0., styles);
                child.dimensions.content.height = height;
                mbox_h[p.idx] = height + edges_v;
                let baseline = if vertical
                    && ccs.writing_mode != style::WritingMode::HorizontalTb
                    && ccs.text_orientation != style::TextOrientation::Sideways
                {
                    // A vertical inline axis uses a central baseline for
                    // boxes that cannot supply a horizontal line.
                    m.top + (height + b.top + b.bottom + pad.top + pad.bottom) * 0.5
                } else if ccs.writing_mode != style::WritingMode::HorizontalTb
                    || child.children.is_empty()
                {
                    // Incompatible writing modes have no parallel line box.
                    // Synthesize an alphabetic baseline at the border edge.
                    mbox_h[p.idx] - m.bottom
                } else if !last
                    && source
                        .children
                        .first()
                        .is_some_and(|c| matches!(c.content, BoxContent::LineBreak))
                {
                    // A forced break creates an empty first line whose
                    // font strut supplies the first baseline.
                    m.top + b.top + pad.top + crate::flex::text_baseline(child)
                } else if let [atomic] = child.children.as_slice() {
                    let line = ccs.line_height.unwrap_or_else(|| {
                        measurer.line_height(ccs.font_size, ccs.font_family.as_deref())
                    });
                    let start = m.top + b.top + pad.top;
                    let strut = crate::flex::text_baseline(child);
                    match atomic.style.vertical_align {
                        style::VerticalAlign::Middle if child.middle_baseline.is_some() => {
                            start + child.middle_baseline.unwrap()
                        }
                        style::VerticalAlign::Top => start + strut,
                        style::VerticalAlign::Bottom => start + (height - line).max(0.) + strut,
                        _ => crate::flex::flex_item_baseline(
                            child,
                            last,
                            false,
                            styles,
                            &crate::flex::text_baseline,
                        ),
                    }
                } else {
                    crate::flex::flex_item_baseline(
                        child,
                        last,
                        false,
                        styles,
                        &crate::flex::text_baseline,
                    )
                };
                let cyclic_y = !column_lanes
                    && ccs.height_pct.is_some()
                    && (child.children.is_empty()
                        || ccs.writing_mode != style::WritingMode::HorizontalTb)
                    && row_tmpl[p.row..p.row + p.row_span]
                        .iter()
                        .any(depends_on_item);
                if cyclic_y {
                    mbox_h[p.idx] = edges_v;
                } else if last {
                    last_bl[p.idx] = Some(baseline);
                } else {
                    first_bl[p.idx] = Some(baseline);
                }
            }
        }
        if column_lanes {
            let child = &boxx.children[p.idx];
            let d = &child.dimensions;
            let edges = d.border.top + d.border.bottom + d.padding.top + d.padding.bottom;
            let basis = container_h.unwrap_or_default();
            let height = style_of(child, styles)
                .and_then(|s| {
                    let px = explicit_height(child, styles).or_else(|| {
                        container_h
                            .zip(s.height_pct)
                            .map(|(h, pct)| h * pct + s.height_pct_offset)
                    })?;
                    Some(if s.box_sizing == style::BoxSizing::BorderBox {
                        px - edges
                    } else {
                        px
                    })
                })
                .or_else(|| {
                    standalone_inline_minimum(child, style_of(child, styles)?, styles, measurer)
                })
                .unwrap_or(measured_h[p.idx]);
            let h = clamp_height(child, height.max(0.), basis, styles)
                + edges
                + d.margin.top
                + d.margin.bottom;
            let advance = (h + cs.row_gap).max(0.);
            let tracks = p.col..p.col + p.col_span;
            let opening = if dense_lanes && y > 0. {
                occupied_lanes.opening(
                    tracks,
                    &col_widths,
                    advance,
                    y,
                    tolerance,
                    track_reverse,
                    fixed.is_some(),
                )
            } else {
                None
            };
            if let Some((col, offset)) = opening {
                p.col = col;
                y = offset;
            } else if fixed.is_none() {
                cursor_c = (if track_reverse {
                    num_cols - p.col
                } else {
                    p.col + p.col_span
                }) % num_cols;
            }
            packed[p.idx] = Some((y, h));
            for end in &mut lane_ends[p.col..p.col + p.col_span] {
                *end = end.max(y + advance);
            }
            occupied_lanes.reserve(p.col..p.col + p.col_span, y..y + advance);
        }
    }

    // Row heights: resolve. For auto rows, use an equal share of explicit container height if
    // set, else the tallest measured item (margin-box) in that row.
    let placed_rows: Vec<_> = placed.iter().map(|p| (p.row, p.row_span, p.idx)).collect();
    // Columns are now final. Reflow horizontal items at their actual
    // area widths and resolve rows again without feeding the new block
    // sizes back into the column calculation.
    if let Some((tracks, height)) = mixed_rows {
        if let Some(mut sizes) = orthogonal_text_rows(
            &tracks,
            height,
            cs.row_gap,
            placed.iter().map(|p| {
                (
                    p.row,
                    p.row_span,
                    &boxx.children[p.idx],
                    cell_width(p, content.width),
                )
            }),
            ctx,
            styles,
            measurer,
        ) {
            stretch_auto_rows(&tracks, &mut sizes, height, &cs);
            for (track, size) in row_tmpl.iter_mut().zip(sizes) {
                *track = style::TrackSize::Px(size);
            }
        }
    }
    let size_rows = |tracks: &[style::TrackSize], cs: &style::ComputedStyle| {
        resolve_row_heights(
            tracks,
            container_h,
            cs.row_gap,
            used_rows,
            &placed_rows,
            boxx,
            styles,
            measurer,
            &measured_h,
            &subgrid_heights,
            ctx.min_content_height,
            |sub, range| {
                let ambiguous =
                    row_lanes && placement_to_cell(y_placement(sub), num_rows).0.is_none();
                let mut names = inherited_names(
                    &y_names,
                    cs.grid_areas.as_deref(),
                    vertical,
                    before_rows,
                    range,
                    ambiguous,
                );
                if reversed_axis(sub, false) != reversed_axis(cs, false) {
                    names.reverse();
                }
                add_local_names(&mut names, sub, false);
                names
            },
        )
    };
    let mut row_heights = if column_lanes {
        let extent = (lane_ends.iter().copied().fold(0f32, f32::max) - cs.row_gap).max(0.);
        row_tmpl = vec![style::TrackSize::Px(extent)];
        vec![extent]
    } else {
        size_rows(&row_tmpl, &cs)
    };

    // Baseline alignment may need more space than the tallest individual
    // item. Account for both sides of the shared baseline before stretching.
    if !column_lanes {
        for p in placed.iter().filter(|p| p.row_span == 1) {
            let Some(offset) = first_bl[p.idx].or(last_bl[p.idx]) else {
                continue;
            };
            let group = &mut groups[p.row][usize::from(last_bl[p.idx].is_some())];
            group[0] = group[0].max(offset);
            group[1] = group[1].max(mbox_h[p.idx] - offset);
        }
        for p in placed.iter().filter(|p| p.row_span == 1) {
            if let style::TrackSize::AutoCapped(cap) = row_tmpl[p.row] {
                let Some(offset) = first_bl[p.idx].or(last_bl[p.idx]) else {
                    continue;
                };
                let last = last_bl[p.idx].is_some();
                let group = groups[p.row][usize::from(last)];
                let shim = if last {
                    group[1] - (mbox_h[p.idx] - offset)
                } else {
                    group[0] - offset
                };
                let d = &boxx.children[p.idx].dimensions;
                let edges = d.padding.top
                    + d.padding.bottom
                    + d.border.top
                    + d.border.bottom
                    + d.margin.top
                    + d.margin.bottom;
                // Only content can shrink to fit a fixed track limit.
                // The alignment shim acts as an additional outer margin.
                row_heights[p.row] =
                    row_heights[p.row].max((mbox_h[p.idx] + shim).min(cap).max(edges + shim));
            }
        }
        for ((height, track), pair) in row_heights
            .iter_mut()
            .zip(&row_tmpl)
            .zip(groups.iter().copied())
        {
            if (container_h.is_none()
                && matches!(
                    track,
                    style::TrackSize::Fr(_)
                        | style::TrackSize::MinFr(_, _)
                        | style::TrackSize::MaxContentFr(_)
                ))
                || matches!(
                    track,
                    style::TrackSize::Auto
                        | style::TrackSize::MinContent
                        | style::TrackSize::MaxContent
                        | style::TrackSize::MinAuto(_)
                        | style::TrackSize::MinIntrinsic(_)
                        | style::TrackSize::MaxIntrinsic(_)
                        | style::TrackSize::FitContent(_)
                )
            {
                for [above, below] in pair {
                    *height = height.max(above + below);
                }
            }
        }
    }

    let mut flex_extent = None;
    if container_h.is_none() {
        // Indefinite flexible rows share one fraction derived from the
        // largest content contribution. If that violates a container
        // constraint, recompute it using the constrained available space.
        use style::TrackSize::*;
        let factor = |t: &style::TrackSize| match *t {
            Fr(f) | MinFr(_, f) | MaxContentFr(f) => f,
            _ => 0.,
        };
        let fraction = row_tmpl
            .iter()
            .zip(&row_heights)
            .filter(|(track, _)| factor(track) > 0.)
            .map(|(track, height)| height / factor(track).max(1.))
            .fold(0., f32::max);
        if row_tmpl.iter().any(|track| factor(track) > 0.) {
            let natural = row_tmpl
                .iter()
                .zip(&row_heights)
                .map(|(track, height)| {
                    let floor = match *track {
                        MinFr(min, _) => min,
                        _ => *height,
                    };
                    floor.max(fraction * factor(track))
                })
                .sum::<f32>()
                + cs.row_gap * gap_count(&row_tmpl) as f32;
            let constrained = clamp_height(boxx, natural, containing_height, styles);
            // A fixed minimum can be smaller than the content that
            // established the intrinsic fraction. Resolve the final tracks
            // against the resulting box, retaining its original extent.
            let tracks: Vec<_> = row_tmpl
                .iter()
                .zip(&row_heights)
                .map(|(track, height)| match *track {
                    Fr(f) | MaxContentFr(f) => MinFr(*height, f),
                    MinFr(..) | Collapsed => *track,
                    _ => Px(*height),
                })
                .collect();
            flex_extent = Some(constrained);
            row_heights = resolve_tracks(&tracks, constrained, cs.row_gap, &row_heights);
        }
    }

    // For an indefinite block size, percentages contribute as auto tracks to
    // the intrinsic grid height. Resolve them once against that content box
    // without feeding the result (including overflow) back into its height.
    // Auto rows may establish a content minimum larger than the
    // preferred ratio height. Align against that used size.
    let total_h = container_h
        .or(flex_extent)
        .filter(|_| !ratio_minimum)
        .unwrap_or_else(|| {
            // An empty row-lane container has no in-flow items to
            // establish its automatic block size. Keep the repeated
            // tracks for grid geometry even if they overflow that size.
            let natural = if row_lanes && placed.is_empty() {
                0.
            } else {
                row_heights.iter().sum::<f32>() + cs.row_gap * gap_count(&row_tmpl) as f32
            };
            let height = natural.max(container_h.unwrap_or_default());
            clamp_height(boxx, height, containing_height, styles)
        });
    if container_h.is_none() {
        // A cyclic percentage gutter contributes only its fixed component
        // during intrinsic sizing. The final gap can overflow that size.
        if shared_y.is_none() && !column_lanes {
            cs.row_gap = (cs.row_gap + cs.gap_fractions[0].unwrap_or_default() * total_h).max(0.);
        }
        cyclic_rows.retain(|&(i, _, _)| row_tmpl[i] != style::TrackSize::Collapsed);
        for &(index, pct, offset) in &cyclic_rows {
            let px = (total_h * pct / 100. + offset).max(0.);
            row_tmpl[index] = style::TrackSize::Px(px);
            row_heights[index] = px;
        }
        // Spanning items distribute their deficit again after the percentage
        // tracks have become definite. Keep the original container height.
        if !cyclic_rows.is_empty()
            && placed_rows.iter().any(|&(start, span, idx)| {
                // An auto-placed lane span contributes at every possible
                // start during sizing, including across a percentage row.
                if span > 1
                    && row_lanes
                    && placement_to_cell(
                        style_of(&boxx.children[idx], styles).and_then(y_placement),
                        row_tmpl.len(),
                    )
                    .0
                    .is_none()
                {
                    return true;
                }
                let first = cyclic_rows.partition_point(|&(i, _, _)| i < start);
                span > 1
                    && cyclic_rows
                        .get(first)
                        .is_some_and(|&(i, _, _)| i < start + span)
            })
        {
            row_heights = size_rows(&row_tmpl, &cs);
        }
    }
    stretch_auto_rows(&row_tmpl, &mut row_heights, total_h, &cs);
    let natural_height = row_heights.iter().sum::<f32>() + cs.row_gap * gap_count(&row_tmpl) as f32;
    // In a reversed stack, flow-relative alignment reverses with the
    // packing order. Logical start/end still refer to the container.
    let block_alignment = match cs.align_content_css.as_str() {
        value
            if column_lanes
                && fill_reverse
                && natural_height > total_h
                && value.starts_with("safe ") =>
        {
            "end"
        }
        "normal" | "stretch" | "flex-start" | "flow-start" if column_lanes && fill_reverse => "end",
        "flex-end" | "flow-end" if column_lanes && fill_reverse => "start",
        value => value,
    };
    let (lead, distributed) = track_distribution(
        &row_tmpl,
        total_h - natural_height,
        block_alignment,
        reverse_y,
    );
    cs.row_gap += distributed;
    let mut row_y = track_offsets(&row_tmpl, &row_heights, cs.row_gap, lead);
    adjust_subgrid_lines(&mut row_y, &y_corrections);

    // Only now are intrinsic row sizes known. Repack in source order so
    // dense backfilling can compare actual track extents and later items
    // see the changed cursor. A move preserves the item's cross size.
    let mut lane_width = 0f32;
    let mut transferred_lane_width = false;
    if row_lanes {
        let tolerance = lane_tolerance(total_h);
        lane_ends.resize(row_heights.len(), 0.);
        lane_ends.fill(0.);
        cursor_r = 0;
        for p in &mut placed {
            let Some((_, width)) = p.lane else { continue };
            let child = &boxx.children[p.idx];
            let placement = style_of(child, styles).and_then(y_placement);
            let fixed =
                placement_to_cell(shift_positive(placement, before_rows), explicit_rows.len()).0;
            let (mut row, mut x) = select_lane(
                &row_tmpl,
                &lane_ends,
                p.row_span,
                cursor_r,
                fixed,
                tolerance,
                track_reverse,
            );
            let d = &child.dimensions;
            // A percentage block size is now definite. Advance by the
            // transferred width that the image will actually occupy.
            let width = if matches!(child.content, BoxContent::Image(_)) {
                let h = row_heights[row..row + p.row_span].iter().sum::<f32>()
                    + cs.row_gap * (p.row_span - 1) as f32;
                style_of(child, styles)
                    .and_then(|s| transferred_image_width(child, s, &cs, content.width, h, styles))
                    .inspect(|_| transferred_lane_width = true)
                    .unwrap_or(width)
            } else {
                standalone_width(
                    child,
                    &row_heights[row..row + p.row_span],
                    cs.row_gap,
                    styles,
                    measurer,
                    || {
                        (
                            inherited_names(
                                &y_names,
                                cs.grid_areas.as_deref(),
                                vertical,
                                before_rows,
                                row..row + p.row_span,
                                row_lanes
                                    && style_of(child, styles).and_then(y_placement).is_none(),
                            ),
                            reversed_axis(&cs, false),
                        )
                    },
                )
                .map(|preferred| {
                    // A definite packing axis constrains the subgrid's
                    // fit-content width even after ratio transfer.
                    if cs.width.is_some() || cs.width_pct.is_some() {
                        let available = content.width
                            - d.margin.left
                            - d.margin.right
                            - d.padding.left
                            - d.padding.right
                            - d.border.left
                            - d.border.right;
                        preferred.min(available.max(width))
                    } else {
                        preferred
                    }
                })
                .or_else(|| {
                    let h = row_heights[row..row + p.row_span].iter().sum::<f32>()
                        + cs.row_gap * (p.row_span - 1) as f32;
                    row_ratio_width(child, &cs, h, styles)
                        .map(|w| clamp_width(child, w, content.width, styles))
                        .or_else(|| {
                            // For an intrinsically sized grid the item
                            // was initially measured without a row basis.
                            if container_h.is_some() {
                                return None;
                            }
                            let height = fit_vertical_text(child, h, styles, measurer)?;
                            let outer = orthogonal_contribution(
                                child,
                                Some(height),
                                ctx,
                                styles,
                                measurer,
                            )?;
                            Some(
                                (outer
                                    - d.padding.left
                                    - d.padding.right
                                    - d.border.left
                                    - d.border.right)
                                    .max(0.),
                            )
                        })
                })
                .inspect(|_| transferred_lane_width = true)
                .unwrap_or(width)
            };
            let outer = width
                + d.margin.left
                + d.margin.right
                + d.padding.left
                + d.padding.right
                + d.border.left
                + d.border.right;
            let advance = (outer + cs.column_gap).max(0.);
            let opening = if dense_lanes && x > 0. {
                occupied_lanes.opening(
                    row..row + p.row_span,
                    &row_heights,
                    advance,
                    x,
                    tolerance,
                    track_reverse,
                    fixed.is_some(),
                )
            } else {
                None
            };
            if let Some((start, offset)) = opening {
                row = start;
                x = offset;
            } else if fixed.is_none() {
                cursor_r = (if track_reverse {
                    lane_ends.len() - row
                } else {
                    row + p.row_span
                }) % lane_ends.len();
            }
            p.row = row;
            p.lane = Some((x, width));
            for end in &mut lane_ends[row..row + p.row_span] {
                *end = end.max(x + advance);
            }
            occupied_lanes.reserve(row..row + p.row_span, x..x + advance);
            lane_width = lane_width.max(x + outer);
        }
    }

    // A replaced item's percentage height may only have acquired
    // a basis after row sizing. Use the updated packed extent for the
    // intrinsic inline size as well as for subsequent item positions.
    // With a percentage tolerance the final row heights can change
    // which lane receives an item, including in a shrink-to-fit float.
    let repacked = row_lanes
        && (shared_columns || lane_tolerance(total_h) != lane_tolerance(0.))
        && (cs.float != style::Float::None || cs.display == style::Display::InlineGrid)
        && cs.width.is_none()
        && cs.width_pct.is_none();
    // Intrinsic measurement only tracks the running ends. Dense
    // packing can fill holes and reduce the final inline extent.
    if ((transferred_lane_width
        || (row_lanes && dense_lanes)
        || (row_lanes
            && cs.grid_patterns[1]
                .as_ref()
                .is_some_and(|p| p.repeat.is_some())))
        && (cs.width_min_content || cs.width_max_content)
        || repacked
        || (row_lanes && (auto_block_width || cs.width_min_content)))
        && !cs.contain_width
        && !subgrid[0]
    {
        // The containing block has already supplied the percentage
        // maximum. Applying it to the resulting width would scale twice.
        content.width = if cs
            .max_width
            .is_some_and(|v| !matches!(v, style::SizeConstraint::Px(_)))
        {
            lane_width.min(content.width)
        } else {
            clamp_width(boxx, lane_width, content.width, styles)
        };
        boxx.dimensions.content.width = content.width;
    }

    for (idx, row, max, edges, bottom, last) in orthogonal_baselines {
        let height = (row_heights[row] - edges).min(max).max(measured_h[idx]);
        let height = clamp_height(&boxx.children[idx], height, row_heights[row], styles);
        measured_h[idx] = height;
        mbox_h[idx] = height + edges;
        let baseline = if last { &mut last_bl } else { &mut first_bl };
        baseline[idx] = Some(mbox_h[idx] - bottom);
    }

    // Cross-axis (`align-items`/`align-self`) baseline references per row: the deepest first-line
    // ascent for `baseline` groups, and the deepest descent (margin box below the last baseline) for
    // `last baseline` groups. Items in a group then share a baseline line within their cells.
    let mut row_ascent = vec![f32::MIN; used_rows + 1];
    let mut row_descent = vec![f32::MIN; used_rows + 1];
    if shared_baselines {
        for (r, pair) in groups.iter().enumerate() {
            row_ascent[r] = pair[0][0];
            row_descent[r] = pair[1][1];
        }
    }
    for (r, &[first, last]) in inherited_baselines.iter().take(used_rows).enumerate() {
        row_ascent[r] = row_ascent[r].max(first);
        row_descent[r] = row_descent[r].max(last);
    }
    for p in &placed {
        let r = p.row.min(used_rows);
        match resolved_align[p.idx] {
            style::AlignSelf::Baseline => {
                if let Some(o) = first_bl[p.idx] {
                    row_ascent[r] = row_ascent[r].max(o);
                }
            }
            style::AlignSelf::LastBaseline => {
                if let Some(o) = last_bl[p.idx] {
                    let end = (p.row + p.row_span - 1).min(used_rows);
                    row_descent[end] = row_descent[end].max(mbox_h[p.idx] - o);
                }
            }
            _ => {}
        }
    }

    // Lane placement can change after the items' heights are known.
    if column_lanes {
        // Keep measured offsets from nested grids. Only the group
        // index depends on the item’s final packing position.
        for p in &placed {
            if let Some((col, _, _, right)) = &mut x_baselines[p.idx] {
                *col = if *right ^ rtl {
                    p.col + p.col_span - 1
                } else {
                    p.col
                };
            }
        }
    }
    x_groups.fill([0.; 2]);
    for &(col, dir, offset, _) in x_baselines.iter().flatten() {
        x_groups[col][dir] = x_groups[col][dir].max(offset);
    }

    for shared in [&column_groups, &inherited_columns] {
        for (target, pair) in x_groups.iter_mut().zip(shared) {
            for side in 0..2 {
                target[side] = target[side].max(pair[side]);
            }
        }
    }
    let positioned = cs.position != style::Position::Static || crate::sizing::captures_fixed(&cs);
    let x_end = col_x.last().copied().unwrap_or_default();
    let y_end = row_y.last().copied().unwrap_or_default();
    let mut geometry = GridGeometry {
        track_end: if vertical {
            [y_end, x_end]
        } else {
            [x_end, y_end]
        },
        lane_edges: Default::default(),
        vertical_baselines: [None; 2],
        column_groups: if !row_lanes
            && shares_grid_axis(&cs, !vertical)
            && x_groups.iter().any(|g| g[0] > 0. || g[1] > 0.)
        {
            x_groups.clone()
        } else {
            Vec::new()
        },
        row_groups: if shares_grid_axis(&cs, vertical) {
            groups
        } else {
            Vec::new()
        },
        baseline_items: if column_lanes || vertical {
            [None; 2]
        } else {
            // A single-track item can supply either baseline of its
            // track. A spanning item participates only at its aligned edge.
            let priority = |p: &Placed, last: bool| match resolved_align[p.idx] {
                _ if style_of(&boxx.children[p.idx], styles)
                    .is_some_and(|s| s.margin_auto[0] || s.margin_auto[2]) =>
                {
                    0
                }
                style::AlignSelf::Baseline if !last => 2,
                style::AlignSelf::LastBaseline if last => 2,
                style::AlignSelf::Baseline | style::AlignSelf::LastBaseline if p.row_span == 1 => 1,
                _ if boxx.children[p.idx]
                    .children
                    .iter()
                    .all(|c| is_out_of_flow(c, styles))
                    && matches!(boxx.children[p.idx].content, BoxContent::Block) =>
                {
                    -1
                }
                _ => 0,
            };
            // Placement is already in order-modified document order.
            // Preserve that ordering when multiple items share a cell.
            [
                placed
                    .iter()
                    .min_by_key(|p| (p.row, std::cmp::Reverse(priority(p, false)), p.col))
                    .map(|p| p.idx),
                placed
                    .iter()
                    .max_by_key(|p| (p.row + p.row_span, priority(p, true), p.col + p.col_span))
                    .map(|p| p.idx),
            ]
        },
        line_names: if positioned {
            let names = |lines: &[Vec<String>]| {
                if lines.iter().any(|names| !names.is_empty()) {
                    Box::from(lines)
                } else {
                    Box::default()
                }
            };
            let x = names(x_placement_names.as_deref().unwrap_or(&x_names));
            let y = names(y_placement_names.as_deref().unwrap_or(&y_names));
            if vertical {
                [y, x]
            } else {
                [x, y]
            }
        } else {
            Default::default()
        },
        tracks: if !positioned {
            Default::default()
        } else if vertical {
            [row_heights.clone(), col_widths.clone()]
        } else {
            [col_widths.clone(), row_heights.clone()]
        },
        explicit_tracks: if vertical {
            [
                explicit_rows.len().saturating_sub(before_rows),
                col_start.saturating_sub(before_cols),
            ]
        } else {
            [
                col_start.saturating_sub(before_cols),
                explicit_rows.len().saturating_sub(before_rows),
            ]
        },
        subgrid,
        repetitions: if vertical {
            [row_count, col_count]
        } else {
            [col_count, row_count]
        },
        implicit_before: if vertical {
            [before_rows, before_cols]
        } else {
            [before_cols, before_rows]
        },
        column_lines: match rtl {
            false => col_x.iter().map(|x| content.x + *x).collect(),
            true => col_x
                .iter()
                .map(|x| content.x + content.width - *x)
                .collect(),
        },
        row_lines: row_y
            .iter()
            .map(|y| content.y + if reverse_y { total_h - *y } else { *y })
            .collect(),
        writing_mode: cs.writing_mode,
        direction: cs.used_direction(),
    };

    // In Grid Lanes the stacking range has just two outside lines.
    // Negative line numbers count from the end of that range even
    // when a track template was specified on the stacking axis.
    if column_lanes || row_lanes {
        let stacking_axis = usize::from(column_lanes != vertical);
        geometry.explicit_tracks[stacking_axis] = 1;
        geometry.implicit_before[stacking_axis] = 0;
    }

    let ctx = if positioned {
        let mut pad = boxx.dimensions.padding_box();
        pad.height = total_h + boxx.dimensions.padding.top + boxx.dimensions.padding.bottom;
        Ctx {
            positioned_grid: Some(&geometry),
            positioned: pad,
            defer_stretch: false,
            ..ctx
        }
    } else {
        ctx
    };

    // On the stacking axis the packed lanes form one alignment subject.
    // Packing already measures from the opposite edge for fill-reverse.
    let mut packed_end = 0.;
    let lane_shift = if row_lanes {
        let free = content.width - lane_width;
        let alignment = match cs.justify_content_css.as_str() {
            value if fill_reverse && free < 0. && value.starts_with("safe ") => "end",
            "normal" | "stretch" | "flex-start" | "flow-start" if fill_reverse => "end",
            "flex-end" | "flow-end" if fill_reverse => "start",
            other => other,
        };
        let (lead, _) =
            track_distribution(&[style::TrackSize::Px(lane_width)], free, alignment, rtl);
        packed_end = lead + lane_width;
        let shift = lead - if fill_reverse { free } else { 0. };
        if rtl {
            -shift
        } else {
            shift
        }
    } else {
        0.
    };

    for p in &placed {
        // Cell rect: from start column/row to span.
        let w = cell_width(p, content.width);
        let cell_x = content.x
            + lane_shift
            + if let Some((x, width)) = p.lane {
                if rtl ^ fill_reverse {
                    let d = &boxx.children[p.idx].dimensions;
                    content.width
                        - x
                        - width
                        - d.margin.left
                        - d.margin.right
                        - d.padding.left
                        - d.padding.right
                        - d.border.left
                        - d.border.right
                } else {
                    x
                }
            } else if rtl {
                content.width - col_x[p.col] - w
            } else {
                col_x[p.col]
            };
        let mut cell_y = content.y + row_y[p.row.min(used_rows)];
        let end_row = (p.row + p.row_span).min(used_rows);
        let mut h = area_extent(&row_heights, &y_corrections, p.row..end_row, cs.row_gap);

        if let Some((offset, height)) = packed.get(p.idx).copied().flatten() {
            cell_y += if fill_reverse {
                natural_height - offset - height
            } else {
                offset
            };
            h = height;
            // A spanning successor may leave extra alignment space below
            // this item. Normal alignment in the stacking axis is start.
            if let Some(item) = style_of(&boxx.children[p.idx], styles) {
                let alignment = item_alignment(item, &cs, false);
                if !matches!(alignment, "normal" | "auto" | "flow-start") {
                    let end = occupied_lanes
                        .next_start(p.col..p.col + p.col_span, offset)
                        .map_or_else(
                            || {
                                if matches!(cs.align_content_css.as_str(), "normal" | "stretch") {
                                    total_h.max(natural_height)
                                } else {
                                    natural_height
                                }
                            },
                            |next| next - cs.row_gap,
                        );
                    h = height.max(end - offset);
                    if fill_reverse {
                        cell_y -= h - height;
                    }
                }
            }
        }
        if reverse_y {
            cell_y = content.y + total_h - (cell_y - content.y) - h;
        }
        let child = &mut boxx.children[p.idx];
        let ccs = style_of(child, styles).cloned().unwrap_or_default();
        if vertical {
            crate::block::resolve_margin_percentages(child, &ccs, h, measurer);
            crate::block::resolve_padding(child, &ccs, h);
            let m = child.dimensions.margin;
            child.used_margins = Some([m.top, m.right, m.bottom, m.left]);
        }
        let item_width = p
            .lane
            .map(|(_, width)| width)
            .or_else(|| grid_item_width(child, &ccs, w, &cs, styles, measurer));
        let m = child.dimensions.margin;
        let b = child.dimensions.border;
        let pad = child.dimensions.padding;
        let edges_h = m.left + m.right + b.left + b.right + pad.left + pad.right;
        let edges_v = m.top + m.bottom + b.top + b.bottom + pad.top + pad.bottom;
        let available = (w - edges_h).max(0.);
        let mut cw = item_width.unwrap_or_else(|| clamp_width(child, available, w, styles));
        if !cs.grid_lanes && item_width.is_some() && shares_grid_axis(&ccs, false) {
            if let Some(preferred) = standalone_width(
                child,
                &row_heights[p.row..end_row],
                cs.row_gap,
                styles,
                measurer,
                || {
                    (
                        inherited_names(
                            &y_names,
                            cs.grid_areas.as_deref(),
                            vertical,
                            before_rows,
                            p.row..p.row + p.row_span,
                            row_lanes && style_of(child, styles).and_then(y_placement).is_none(),
                        ),
                        reversed_axis(&cs, false),
                    )
                },
            ) {
                cw = clamp_width(
                    child,
                    if ccs.width_max_content {
                        preferred
                    } else {
                        preferred.min(available.max(cw))
                    },
                    w,
                    styles,
                );
            }
        }
        // A non-stretched orthogonal item fits its inline size to the
        // final row area, then wraps into as many columns as needed.
        let fit_height = if !vertical
            && !cs.grid_lanes
            && ccs.height.is_none()
            && !ccs.extra_properties.contains_key("height")
            && !matches!(
                resolved_align[p.idx],
                style::AlignSelf::Stretch
                    | style::AlignSelf::Baseline
                    | style::AlignSelf::LastBaseline
            ) {
            fit_vertical_text(child, h, styles, measurer).map(|limit| limit.min(measured_h[p.idx]))
        } else {
            None
        };
        if ccs.writing_mode != style::WritingMode::HorizontalTb
            && ccs.width_pct.is_none()
            && p.lane.is_none()
            && (x_baselines[p.idx].is_some() || (fit_height.is_some() && item_width.is_some()))
        {
            if let Some(width) =
                orthogonal_contribution(child, fit_height.or(Some(h)), ctx, styles, measurer)
            {
                cw = clamp_width(
                    child,
                    (width - edges_h + m.left + m.right).max(0.),
                    w,
                    styles,
                );
            }
        }
        // A non-stretching grid item with an automatic width transfers
        // its resolved block size through the preferred aspect ratio.
        if ccs.width.is_none()
            && ccs.width_pct.is_none()
            && p.lane.is_none()
            && (explicit_height(child, styles).is_some()
                && item_alignment(&ccs, &cs, true) == "normal"
                || !matches!(
                    item_alignment(&ccs, &cs, true),
                    "normal" | "stretch" | "legacy"
                ))
            && !matches!(child.content, BoxContent::Image(_))
        {
            let height = explicit_height(child, styles).or_else(|| {
                let basis = if column_lanes { container_h? } else { h };
                ccs.height_pct
                    .map(|pct| pct * basis + ccs.height_pct_offset)
            });
            if let (Some(ratio), Some(height)) = (ccs.aspect_ratio, height) {
                let border_box = ccs.box_sizing == style::BoxSizing::BorderBox;
                let block_edges = edges_v - m.top - m.bottom;
                let inline_edges = edges_h - m.left - m.right;
                let block = clamp_height(
                    child,
                    if border_box {
                        height - block_edges
                    } else {
                        height
                    },
                    h,
                    styles,
                );
                let width = if border_box && !ccs.aspect_ratio_auto {
                    (block + block_edges) * ratio - inline_edges
                } else {
                    block * ratio
                };
                cw = clamp_width(child, width.max(0.), w, styles);
            }
        }
        if let Some(width) = transferred_image_width(child, &ccs, &cs, w, h, styles) {
            cw = width;
            if ccs.margin_auto[1] || ccs.margin_auto[3] {
                resolve_block_margins(child, styles, w, cw, true);
            }
        }
        let m = child.dimensions.margin;
        // A subgrid stretches across its area in each shared axis.
        // Self-alignment cannot displace the inherited grid lines.
        let shared_y = !column_lanes
            && shares_grid_axis(&ccs, ccs.writing_mode != style::WritingMode::HorizontalTb);
        let inline_off = if let Some(axis) = child.subgrid_columns.as_mut() {
            if !column_groups.is_empty() || !inherited_columns.is_empty() {
                axis.baselines = x_groups[p.col..p.col + p.col_span].to_vec();
            }
            cw = available;
            0.
        } else if let Some((column, direction, offset, align_right)) = x_baselines[p.idx] {
            let shift = x_groups[column][direction] - offset;
            if align_right {
                w - edges_h - cw - shift
            } else {
                shift
            }
        } else if let Some((x, _)) = p.lane {
            let end = occupied_lanes
                .next_start(p.row..p.row + p.row_span, x)
                .map_or_else(
                    || {
                        // In normal row packing the alignment gap after
                        // the last item ends at the furthest occupied edge.
                        // Stretch can consume the remaining container width.
                        let packed_inline = !vertical
                            && !dense_lanes
                            && !fill_reverse
                            && !track_reverse
                            && cs.justify_items != "stretch"
                            && item_alignment(&ccs, &cs, true) != "stretch";
                        if cs.justify_content_css == "stretch"
                            || cs.justify_content_css == "normal" && !packed_inline
                        {
                            content.width.max(lane_width)
                        } else {
                            lane_width
                        }
                    },
                    |next| next - cs.column_gap,
                );
            let free = (end - x - cw - edges_h).max(0.);
            match item_alignment(&ccs, &cs, true) {
                "stretch"
                    if ccs.width.is_none()
                        && ccs.width_pct.is_none()
                        && !ccs.margin_auto[1]
                        && !ccs.margin_auto[3] =>
                {
                    let original = cw;
                    cw = clamp_width(child, cw + free, w, styles);
                    if rtl ^ fill_reverse {
                        original - cw
                    } else {
                        0.
                    }
                }
                "normal" | "auto" | "flow-start" => 0.,
                "flow-end" => {
                    if rtl ^ fill_reverse {
                        -free
                    } else {
                        free
                    }
                }
                _ => {
                    alignment_offset(&ccs, &cs, true, free)
                        - if rtl ^ fill_reverse { free } else { 0. }
                }
            }
        } else if ccs.margin_auto[1] || ccs.margin_auto[3] {
            0.
        } else {
            alignment_offset(&ccs, &cs, true, w - edges_h - cw)
        };
        let r = p.row.min(used_rows);
        // Cross-axis size + offset (margin-box top within the cell) per `align-items`/`align-self`.
        // Stretch fills the row; everything else uses the content height and is positioned.
        let auto_top = ccs.margin_auto[0];
        let auto_bottom = ccs.margin_auto[2];
        let align = resolved_align[p.idx];
        let definite = explicit_height(child, styles).or_else(|| {
            ccs.height_pct.and_then(|p| {
                let basis = if column_lanes { container_h? } else { h };
                Some(p * basis + ccs.height_pct_offset)
            })
        });
        let stretch_height = align == style::AlignSelf::Stretch
            && !auto_top
            && !auto_bottom
            && !ccs.extra_properties.contains_key("height");
        let height = if let Some(px) = definite {
            if ccs.box_sizing == style::BoxSizing::BorderBox {
                px - b.top - b.bottom - pad.top - pad.bottom
            } else {
                px
            }
        } else if stretch_height {
            h - edges_v
        } else if p.lane.is_some() && ccs.aspect_ratio.is_some() {
            ratio_content_height(
                &ccs,
                cw,
                edges_h - m.left - m.right,
                edges_v - m.top - m.bottom,
            )
            .unwrap_or(measured_h[p.idx])
        } else {
            fit_height.unwrap_or(measured_h[p.idx])
        };
        // Stacking-axis percentages refer to the lane container. Using
        // the packed item height here applies percentage offsets twice.
        let height_basis = if column_lanes {
            container_h.unwrap_or_default()
        } else {
            h
        };
        let ch = if shared_y {
            (h - edges_v).max(0.)
        } else {
            clamp_height(child, height.max(0.), height_basis, styles)
        };
        let free = (h - ch - edges_v).max(0.);
        let cross_off = if shared_y {
            0.
        } else if auto_top || auto_bottom {
            let share = if auto_top && auto_bottom {
                free / 2.
            } else {
                free
            };
            let margin = &mut child.dimensions.margin;
            if auto_top {
                margin.top = share;
            }
            if auto_bottom {
                margin.bottom = share;
            }
            child.used_margins = Some([margin.top, margin.right, margin.bottom, margin.left]);
            0.
        } else {
            match align {
                style::AlignSelf::FlexStart
                | style::AlignSelf::FlexEnd
                | style::AlignSelf::Center
                | style::AlignSelf::Stretch => {
                    let value = item_alignment(&ccs, &cs, false);
                    // Layout clients may construct a computed style directly from the enum.
                    if value == "normal" && align != style::AlignSelf::Stretch {
                        match align {
                            style::AlignSelf::Center => (h - ch - edges_v) / 2.,
                            style::AlignSelf::FlexEnd => h - ch - edges_v,
                            _ => 0.,
                        }
                    } else {
                        alignment_offset(&ccs, &cs, false, h - ch - edges_v)
                    }
                }
                style::AlignSelf::Baseline => first_bl[p.idx]
                    .filter(|_| row_ascent[r] > f32::MIN)
                    .map_or(0.0, |o| row_ascent[r] - o),
                style::AlignSelf::LastBaseline => {
                    let end = (p.row + p.row_span - 1).min(used_rows);
                    last_bl[p.idx]
                        .filter(|_| row_descent[end] > f32::MIN)
                        .map_or(0., |o| h - row_descent[end] - o)
                }
                _ => 0.,
            }
        };
        let cx = cell_x + inline_off + m.left + b.left + pad.left;
        let cy = cell_y + cross_off + child.dimensions.margin.top + b.top + pad.top;
        child.dimensions.content = Rect {
            x: cx,
            y: cy,
            width: cw,
            height: ch,
        };
        if shared_y {
            child.subgrid_rows = Some(Box::new(SubgridAxis {
                measuring: false,
                baselines: if !vertical
                    && !column_lanes
                    && (shared_baselines || !inherited_baselines.is_empty())
                {
                    (p.row..end_row)
                        .map(|r| [row_ascent[r], row_descent[r]])
                        .collect()
                } else {
                    Vec::new()
                },
                sizes: row_heights[p.row..end_row].to_vec(),
                gap: cs.row_gap,
                names: inherited_names(
                    &y_names,
                    cs.grid_areas.as_deref(),
                    vertical,
                    before_rows,
                    p.row..end_row,
                    row_lanes && placement_to_cell(y_placement(&ccs), num_rows).0.is_none(),
                ),
                reversed: reversed_axis(&cs, false),
            }));
        }
        // Only the final pass knows the stretched grid area.
        let assigned = shared_y || definite.is_some() || stretch_height;
        crate::flex::layout_item_contents_with_height(
            child,
            ctx,
            styles,
            measurer,
            assigned.then_some(ch),
        );
        // Orthogonal inline layout measures its intrinsic block size.
        // Keep the stretched grid item's assigned border edges in place.
        if ccs.writing_mode != style::WritingMode::HorizontalTb
            && (item_width.is_none()
                || ccs.width_pct.is_some()
                || child
                    .children
                    .iter()
                    .any(|c| matches!(c.content, BoxContent::Block)))
        {
            crate::flex::restore_vertical_width(child, cw, ccs.writing_mode, styles);
        }
        // Relative positioning moves the finished subtree, leaving its
        // original area and the placement of subsequent items unchanged.
        crate::block::apply_relative_offset(
            child,
            if ccs.position == style::Position::Sticky {
                // Sticky movement is constrained by the grid container.
                // The item's grid area determines its normal position.
                Rect {
                    height: total_h,
                    ..content
                }
            } else {
                Rect {
                    x: if row_lanes { content.x } else { cell_x },
                    y: if column_lanes { content.y } else { cell_y },
                    width: if row_lanes { content.width } else { w },
                    height: if column_lanes { total_h } else { h },
                }
            },
            &ctx,
            styles,
            !column_lanes || container_h.is_some(),
        );
    }

    if column_lanes && !placed.is_empty() {
        // Dense placement can put a later item before an earlier one.
        // Find both physical extremes independently in each column.
        let mut lanes = vec![[None::<(f32, usize)>; 2]; num_cols];
        for p in &placed {
            let rect = boxx.children[p.idx].dimensions.margin_box();
            for lane in &mut lanes[p.col..(p.col + p.col_span).min(num_cols)] {
                if lane[0].is_none_or(|(y, _)| rect.y < y) {
                    lane[0] = Some((rect.y, p.idx));
                }
                if lane[1].is_none_or(|(y, _)| rect.y + rect.height >= y) {
                    lane[1] = Some((rect.y + rect.height, p.idx));
                }
            }
        }
        for (i, edge) in geometry.lane_edges.iter_mut().enumerate() {
            let mut candidates = lanes
                .iter()
                .filter_map(|lane| lane[i].map(|(_, idx)| idx))
                .collect::<Vec<_>>();
            candidates.sort_unstable();
            candidates.dedup();
            *edge = candidates.into_boxed_slice();
        }
    }

    // A fallback lane used to lay out an empty grid is not a CSS track.
    if placed.is_empty() {
        if col_start == 0 {
            col_widths.clear();
        }
        if explicit_rows.is_empty() {
            row_heights.clear();
        }
    }
    geometry.tracks = if vertical {
        [row_heights, col_widths]
    } else {
        [col_widths, row_heights]
    };
    if vertical && !cs.grid_lanes {
        for (i, baseline) in geometry.vertical_baselines.iter_mut().enumerate() {
            let last = i == 1;
            let selected = placed.iter().min_by_key(|p| {
                let col = if last {
                    num_cols - p.col - p.col_span
                } else {
                    p.col
                };
                let row = if last {
                    used_rows - p.row - p.row_span
                } else {
                    p.row
                };
                let priority = match x_baselines[p.idx] {
                    Some((_, _, _, right)) if right == (rtl ^ last) => 0,
                    Some(_) if p.col_span == 1 => 1,
                    _ => 2,
                };
                (col, priority, row)
            });
            let Some(p) = selected else {
                continue;
            };
            let child = &boxx.children[p.idx];
            let rect = child.dimensions.margin_box();
            let distance = if let Some((_, _, offset, right)) = x_baselines[p.idx] {
                if right {
                    rect.width - offset
                } else {
                    offset
                }
            } else if let Some((_, first, end)) =
                crate::intrinsic::vertical_atomic_metrics(child, styles, measurer)
            {
                let d = &child.dimensions;
                let offset = if last { end } else { first };
                if rtl ^ last {
                    rect.width - d.margin.right - d.border.right - d.padding.right - offset
                } else {
                    d.margin.left + d.border.left + d.padding.left + offset
                }
            } else {
                continue;
            };
            *baseline = Some(rect.x + distance - content.x);
        }
    }
    if row_lanes {
        // There are no columns on the stacking axis. The furthest
        // packed edge defines scrollable overflow including end padding.
        geometry.track_end[usize::from(vertical)] = packed_end;
    }
    boxx.grid_geometry = Some(geometry);

    total_h
}

/// A subgrid inherits the intersection of named areas with its own
/// extent, including implicit start/end lines at clipped boundaries.
fn inherited_names(
    source: &[Vec<String>],
    areas: Option<&style::GridAreas>,
    columns: bool,
    before: usize,
    range: std::ops::Range<usize>,
    ambiguous: bool,
) -> Vec<Vec<String>> {
    let mut result = vec![Vec::new(); range.len() + 1];
    if ambiguous {
        return result;
    }
    for (i, names) in result.iter_mut().enumerate() {
        if let Some(parent) = (range.start + i)
            .checked_sub(before)
            .and_then(|index| source.get(index))
        {
            names.clone_from(parent);
        }
    }
    if let Some(areas) = areas {
        for (name, (row, col)) in &areas.placements {
            let placement = if columns { col } else { row };
            let (Some(first), style::GridEnd::Line(last)) = (placement.start, placement.end) else {
                continue;
            };
            let start = (before + first.saturating_sub(1) as usize).max(range.start);
            let end = (before + last.saturating_sub(1) as usize).min(range.end);
            if start < end {
                result[start - range.start].push(format!("{name}-start"));
                result[end - range.start].push(format!("{name}-end"));
            }
        }
    }
    result
}

fn add_local_names(lines: &mut [Vec<String>], style: &style::ComputedStyle, columns: bool) {
    let key = if columns {
        "grid-template-columns"
    } else {
        "grid-template-rows"
    };
    let Some(value) = style.extra_properties.get(key) else {
        return;
    };
    let expanded = style::resolved_subgrid(value, lines.len().saturating_sub(1));
    for (line, names) in lines.iter_mut().zip(expanded.split('[').skip(1)) {
        line.extend(
            names
                .trim_end()
                .trim_end_matches(']')
                .split_whitespace()
                .map(str::to_owned),
        );
    }
}

/// Resolve an occurrence against the expanded list, keeping the identifier
/// and occurrence intact in computed style. Lines outside the explicit grid
/// count as matching when a requested occurrence is missing.
/// A subgrid has no implicit tracks on a shared axis. Intersect a
/// definite area with the inherited range, retaining the nearest track
/// if the entire area is outside. Negative lines are relative to its end.
fn constrain_subgrid(
    placement: Option<style::GridPlacement>,
    tracks: Option<usize>,
) -> Option<style::GridPlacement> {
    use style::GridEnd;
    let mut p = placement?;
    let Some(count) = tracks.filter(|n| *n > 0) else {
        return Some(p);
    };
    let last = count as i64 + 1;
    let line = |n: i32| if n < 0 { last + 1 + n as i64 } else { n as i64 };
    let span = p
        .start_span
        .or(match p.end {
            GridEnd::Span(n) => Some(n),
            _ => None,
        })
        .unwrap_or(1)
        .max(1) as i64;
    let (mut a, mut b) = match (p.start.map(line), p.end) {
        (Some(a), GridEnd::Line(b)) => (a, line(b)),
        (None, GridEnd::Line(b)) => (line(b) - span, line(b)),
        (Some(a), _) => (a, a + span),
        (None, _) => {
            p.start_span = None;
            p.end = GridEnd::Span(span.min(count as i64) as i32);
            return Some(p);
        }
    };
    if a > b {
        std::mem::swap(&mut a, &mut b);
    }
    let start = a.clamp(1, last - 1);
    Some(style::GridPlacement {
        start: Some(start as i32),
        start_span: None,
        end: GridEnd::Line(b.clamp(start + 1, last) as i32),
    })
}

fn named_placement(
    item: &style::ComputedStyle,
    columns: bool,
    lines: &[Vec<String>],
    line_count: usize,
) -> Option<style::GridPlacement> {
    let (placement, start, end) = if columns {
        (item.grid_column, "grid-column-start", "grid-column-end")
    } else {
        (item.grid_row, "grid-row-start", "grid-row-end")
    };
    let resolve = |key: &str| -> Option<i32> {
        let field = item.extra_properties.get(key)?;
        let mut words = field.split_whitespace();
        let first = words.next()?;
        if matches!(first, "auto" | "span") {
            return None;
        }
        let (n, name) = match first.parse::<i32>() {
            Ok(n) => (n, words.next()?),
            Err(_) => (1, first),
        };
        // Area edges and explicit names share one ordered line list.
        // This also permits literal and numbered references to area edges.
        // A bare custom identifier first looks for the corresponding
        // named area edge. Explicit occurrence numbers use literal names.
        if field == name {
            let edge = format!("{name}-{}", if key == start { "start" } else { "end" });
            if let Some(index) = lines.iter().position(|labels| labels.contains(&edge)) {
                return Some(index as i32 + 1);
            }
        }
        let mut left = n.unsigned_abs();
        for i in 0..lines.len() {
            let index = if n < 0 { lines.len() - 1 - i } else { i };
            if lines[index].iter().any(|label| label == name) {
                left -= 1;
                if left == 0 {
                    return Some(index as i32 + 1);
                }
            }
        }
        let distance = left.min(style::MAX_GRID_TRACKS as u32) as i32;
        let line = line_count as i32 + distance;
        Some(if n < 0 { -line } else { line })
    };
    let span = |key: &str, anchor: i32, step: i32| -> Option<i32> {
        let mut fields = item
            .extra_properties
            .get(key)?
            .strip_prefix("span ")?
            .split_whitespace();
        let first = fields.next()?;
        let (mut left, name) = match first.parse::<usize>() {
            Ok(n) => (n, fields.next()?),
            Err(_) => (1, first),
        };
        let mut line = if anchor < 0 {
            line_count as i32 + 1 + anchor
        } else {
            anchor
        };
        // Only implicit lines on the side we are searching toward
        // acquire the requested name. Skip implicit lines on the other
        // side before checking the explicit grid.
        line = if step > 0 {
            line.max(0)
        } else {
            line.min(line_count as i32 + 1)
        };
        while left > 0 {
            line = line.saturating_add(step);
            if line < 1 || line > line_count as i32 {
                // Every implicit line in the search direction matches the name.
                let remaining = (left - 1).min(style::MAX_GRID_TRACKS) as i32;
                let target = line.saturating_add(step * remaining);
                return Some(if target < 1 {
                    target.saturating_sub(line_count as i32 + 1)
                } else {
                    target
                });
            }
            if lines
                .get(line as usize - 1)
                .is_some_and(|labels| labels.iter().any(|n| n == name))
            {
                left -= 1;
            }
        }
        Some(line)
    };
    let mut a = resolve(start);
    let mut b = resolve(end);
    if let Some(line) = a.or(placement.and_then(|p| p.start)) {
        b = b.or_else(|| span(end, line, 1));
    }
    if let Some(line) = b.or(placement.and_then(|p| match p.end {
        style::GridEnd::Line(v) => Some(v),
        _ => None,
    })) {
        a = a.or_else(|| span(start, line, -1));
    }
    if a.is_none() && b.is_none() {
        return placement;
    }
    let mut result = placement.unwrap_or_default();
    if let Some(line) = a {
        result.start = Some(line);
        result.start_span = None;
    }
    if let Some(line) = b {
        result.end = style::GridEnd::Line(line);
    }
    Some(result)
}

fn resolve_relative_track(track: style::TrackSize, basis: Option<f32>) -> style::TrackSize {
    use style::TrackSize::*;
    match track {
        Ch { fallback, .. } => Px(fallback),
        Calc { pct, offset } => basis.map_or(Auto, |size| Px((pct * size / 100. + offset).max(0.))),
        MinMax(min, max) => {
            use style::TrackBound as B;
            let resolve = |bound| match bound {
                B::Length(v) if basis.is_some() || matches!(v, style::InsetValue::Length(_)) => {
                    B::Length(style::InsetValue::Length(
                        v.resolve_px(basis.unwrap_or_default())
                            .unwrap_or_default()
                            .max(0.),
                    ))
                }
                B::Length(_) => B::Auto,
                other => other,
            };
            use style::InsetValue::Length as PxValue;
            match (resolve(min), resolve(max)) {
                (B::Length(PxValue(a)), B::Length(PxValue(b))) => FixedRange(a, b.max(a)),
                (B::Length(PxValue(a)), B::MinContent) => MinIntrinsic(a),
                (B::Length(PxValue(a)), B::MaxContent) => MaxIntrinsic(a),
                (B::Length(PxValue(a)), B::Flex(f)) => MinFr(a, f),
                (B::Length(PxValue(a)), _) => MinAuto(a),
                (B::MinContent, B::Length(PxValue(b))) => MinContentCapped(b),
                (B::MaxContent, B::Length(PxValue(b))) => MaxContentCapped(b),
                (_, B::Length(PxValue(b))) => AutoCapped(b),
                (B::MaxContent, B::Flex(f)) => MaxContentFr(f),
                (_, B::Flex(f)) => Fr(f),
                (B::MaxContent, _) => MaxContent,
                (_, B::MinContent) => MinContent,
                (_, B::MaxContent) => FitContent(f32::MAX),
                _ => Auto,
            }
        }
        FitContentPct { pct, offset } => basis.map_or(MaxContent, |size| {
            FitContent((size * pct / 100. + offset).max(0.))
        }),
        _ => track,
    }
}

/// Auto-repeat uses the largest number that fits a definite maximum.
/// With only a minimum, round up instead to cover that minimum.
pub(crate) fn intrinsic_repeat_extent(
    cs: &style::ComputedStyle,
    horizontal: bool,
    minimum: f32,
    containing_size: Option<f32>,
    grid: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> f32 {
    use style::TrackSize::*;
    let limit = if horizontal {
        cs.max_width
    } else {
        cs.max_height
    };
    let maximum = limit
        .filter(|v| containing_size.is_some() || matches!(v, style::SizeConstraint::Px(_)))
        .map(|_| {
            let cb = containing_size.unwrap_or_default();
            if horizontal {
                clamp_width(grid, f32::MAX, cb, styles)
            } else {
                clamp_height(grid, f32::MAX, cb, styles)
            }
        });
    if minimum <= 0. && maximum.is_none() {
        return 0.;
    }
    let basis = maximum.unwrap_or(minimum).max(minimum);
    let columns = horizontal == (cs.writing_mode == style::WritingMode::HorizontalTb);
    let (tracks, gap) = if columns {
        (&cs.grid_template_columns, cs.column_gap)
    } else {
        (&cs.grid_template_rows, cs.row_gap)
    };
    let Some((range, fit)) = cs.grid_patterns[usize::from(!columns)]
        .as_ref()
        .and_then(|p| p.repeat.as_ref())
    else {
        return 0.;
    };
    let intrinsic = || {
        grid.children
            .iter()
            .filter(|c| !is_out_of_flow(c, styles))
            .map(|item| {
                if horizontal {
                    intrinsic_width(item, styles, measurer)
                } else {
                    crate::flex::intrinsic_cross_height(item, styles, measurer)
                }
            })
            .fold(0., f32::max)
    };
    let mut fixed = 0.;
    let mut unit = 0.;
    for (i, t) in tracks.iter().enumerate() {
        let size = match *t {
            Px(v) | MinFr(v, _) | MinAuto(v) | Capped(v) => v,
            // The maximum determines the repeat count, but an intrinsic
            // minimum can shrink below that cap under a min-content constraint.
            MinContentCapped(_) | MaxContentCapped(_) | AutoCapped(_)
                if horizontal && cs.width_min_content =>
            {
                return 0.
            }
            FixedRange(_, v) | MinContentCapped(v) | MaxContentCapped(v) | AutoCapped(v) => v,
            Pct(p) => basis * p / 100.,
            Auto | MinContent | MaxContent => intrinsic(),
            _ => return 0.,
        };
        if range.contains(&i) {
            unit += size.max(1.) + gap;
        } else {
            fixed += size + gap;
        }
    }
    // Empty auto-fit columns collapse before shrink-to-fit chooses
    // an inline size. Only the fixed tracks and the minimum remain.
    if horizontal
        && *fit
        && maximum.is_none()
        && grid.children.iter().all(|c| is_out_of_flow(c, styles))
    {
        return minimum.max(fixed - gap);
    }
    if unit <= 0. {
        return 0.;
    }
    let count = (basis + gap - fixed) / unit;
    let count = if maximum.is_some() {
        count.floor()
    } else {
        count.ceil()
    }
    .clamp(1., style::MAX_GRID_TRACKS as f32);
    fixed + unit * count - gap
}

/// Column auto-placement wraps at the expanded row count. When every
/// implicit column has a fixed breadth we can measure the grid before
/// its parent has chosen a width.
pub(crate) fn fixed_implicit_width(
    grid: &LayoutBox,
    cs: &style::ComputedStyle,
    cb_height: f32,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> Option<f32> {
    use style::TrackSize::Px;
    if !cs.grid_template_columns.is_empty()
        || cs.grid_auto_columns.is_empty()
        || !cs.grid_auto_columns.iter().all(|t| matches!(t, Px(_)))
        || cs.grid_lanes
        || cs.grid_areas.is_some()
        || cs.writing_mode != style::WritingMode::HorizontalTb
        || !cs
            .extra_properties
            .get("grid-auto-flow")
            .is_some_and(|v| v.starts_with("column"))
    {
        return None;
    }
    let mut items = 0usize;
    for child in grid.children.iter().filter(|c| !is_out_of_flow(c, styles)) {
        if style_of(child, styles).is_some_and(|s| s.grid_row.is_some() || s.grid_column.is_some())
        {
            return None;
        }
        items += 1;
    }
    let height = explicit_height(grid, styles)
        .or_else(|| {
            cs.height_pct
                .filter(|_| cb_height > 0.)
                .map(|p| p * cb_height + cs.height_pct_offset)
        })
        .map(|h| clamp_height(grid, h, cb_height, styles))
        .unwrap_or_else(|| {
            intrinsic_repeat_extent(
                cs,
                false,
                clamp_height(grid, 0., cb_height, styles),
                (cb_height > 0.).then_some(cb_height),
                grid,
                styles,
                measurer,
            )
        });
    let (rows, _, _) = expand_pattern(
        &cs.grid_template_rows,
        cs.grid_patterns[1].as_deref(),
        height,
        cs.row_gap,
        |_| 0.,
    );
    let count = items
        .div_ceil(rows.len().max(1))
        .min(style::MAX_GRID_TRACKS);
    let tracks: f32 = cs
        .grid_auto_columns
        .iter()
        .cycle()
        .take(count)
        .map(|t| match t {
            Px(v) => *v,
            _ => unreachable!(),
        })
        .sum();
    Some(tracks + cs.column_gap * count.saturating_sub(1) as f32)
}

fn expand_pattern(
    tracks: &[style::TrackSize],
    pattern: Option<&style::GridPattern>,
    available: f32,
    gap: f32,
    measure: impl Fn(bool) -> f32,
) -> (Vec<style::TrackSize>, std::ops::Range<usize>, usize) {
    use style::TrackSize::*;
    let Some((range, fit)) = pattern
        .and_then(|p| p.repeat.as_ref())
        .filter(|(r, _)| r.end <= tracks.len())
    else {
        return (expand_auto_repeat_tracks(tracks, available, gap), 0..0, 1);
    };
    // Resolve minmax() before choosing the hypothetical breadth.
    // Mixed repeat patterns can need both intrinsic contributions,
    // but each requires only one traversal of the items.
    let minimum = std::cell::OnceCell::new();
    let maximum = std::cell::OnceCell::new();
    let min_content = || *minimum.get_or_init(|| measure(true));
    let max_content = || *maximum.get_or_init(|| measure(false));
    let breadth = |track: &style::TrackSize| match resolve_relative_track(*track, Some(available)) {
        MinContentCapped(v) | MaxContentCapped(v) | AutoCapped(v) => v,
        Px(v) | MinFr(v, _) | Capped(v) | MinAuto(v) | MinIntrinsic(v) | MaxIntrinsic(v) => v,
        FitContent(limit) => max_content().min(limit),
        MinContent => min_content(),
        Auto | MaxContent => max_content(),
        Pct(p) => p * available / 100.,
        FixedRange(_, max) => max,
        _ => 0.,
    };
    let fixed = tracks[..range.start]
        .iter()
        .chain(&tracks[range.end..])
        .map(|t| breadth(t) + gap)
        .sum::<f32>();
    let unit = tracks[range.clone()]
        .iter()
        .map(|t| breadth(t).max(1.) + gap)
        .sum::<f32>();
    let limit = style::MAX_GRID_TRACKS.saturating_sub(tracks.len() - range.len()) / range.len();
    let count = (((available + gap - fixed) / unit).floor() as usize)
        .max(1)
        .min(limit);
    let mut expanded = tracks[..range.start].to_vec();
    for _ in 0..count {
        // Hypothetical breadths determine only the repetition count.
        // Actual sizing still depends on which tracks the items occupy.
        expanded.extend_from_slice(&tracks[range.clone()]);
    }
    let collapse = if *fit {
        range.start..expanded.len()
    } else {
        0..0
    };
    expanded.extend_from_slice(&tracks[range.end..]);
    (expanded, collapse, count)
}

fn expand_auto_repeat_tracks(
    tracks: &[style::TrackSize],
    available: f32,
    gap: f32,
) -> Vec<style::TrackSize> {
    use style::TrackSize::*;
    let reserved = tracks
        .iter()
        .map(|t| match *t {
            Px(v) | MinFr(v, _) => v,
            Pct(p) => available * p / 100.,
            FixedRange(_, max) => max,
            _ => 0.,
        })
        .sum::<f32>()
        + gap * tracks.len().saturating_sub(1) as f32;
    let mut expanded = Vec::new();
    for &track in tracks {
        if expanded.len() == style::MAX_GRID_TRACKS {
            break;
        }
        let size = match track {
            AutoRepeatFill(size) | AutoRepeatFit(size) | AutoRepeatMinFr { min: size, .. } => size,
            _ => {
                expanded.push(track);
                continue;
            }
        };
        // CSS Grid floors the breadth for counting only, avoiding division
        // by zero for minmax(0, 1fr). Retain the parser's track bound.
        let count = ((available - reserved + gap) / (size.max(1.) + gap)).floor() as usize;
        let limit = style::MAX_GRID_TRACKS.saturating_sub(expanded.len());
        expanded.extend(std::iter::repeat_n(track, count.max(1).min(limit)));
    }
    expanded
}

// Collapse only after placement so explicit lines, spans and later rows
// participate in deciding which tracks are empty.
fn finish_repeats(
    tracks: &mut [style::TrackSize],
    fit: std::ops::Range<usize>,
    spans: impl Iterator<Item = (usize, usize)>,
) {
    use style::TrackSize::*;
    if fit.is_empty()
        && !tracks.iter().any(|t| {
            matches!(
                t,
                AutoRepeatFill(_) | AutoRepeatFit(_) | AutoRepeatMinFr { .. }
            )
        })
    {
        return;
    }
    let mut occupied = vec![false; tracks.len()];
    for (start, span) in spans {
        if start < tracks.len() {
            occupied[start..(start + span).min(tracks.len())].fill(true);
        }
    }
    for (i, (t, used)) in tracks.iter_mut().zip(occupied).enumerate() {
        if !used && fit.contains(&i) {
            *t = Collapsed;
            continue;
        }
        *t = match *t {
            AutoRepeatFit(_) | AutoRepeatMinFr { fit: true, .. } if !used => Collapsed,
            AutoRepeatFit(v) | AutoRepeatFill(v) => Px(v),
            AutoRepeatMinFr { min, fr, .. } => MinFr(min, fr),
            other => other,
        };
    }
}

fn gap_count(tracks: &[style::TrackSize]) -> usize {
    tracks
        .iter()
        .filter(|t| !matches!(t, style::TrackSize::Collapsed))
        .count()
        .saturating_sub(1)
}

/// Return the leading inset and extra space per gutter. Distributed space
/// belongs to the gutter, so a spanning item also covers that space.
fn track_distribution(
    tracks: &[style::TrackSize],
    free: f32,
    alignment: &str,
    rtl: bool,
) -> (f32, f32) {
    if free < 0. && alignment.starts_with("safe ") {
        return (0., 0.);
    }
    let gaps = gap_count(tracks) as f32;
    match alignment.split_whitespace().next_back() {
        Some("space-between") if gaps > 0. => (0., free.max(0.) / gaps),
        Some("space-evenly") => {
            let space = free.max(0.) / (gaps + 2.);
            (space, space)
        }
        Some("space-around") => {
            let space = free.max(0.) / (gaps + 1.);
            (space * 0.5, space)
        }
        Some("center") => (free * 0.5, 0.),
        Some("end" | "flex-end" | "flow-end") => (free, 0.),
        Some("left") if rtl => (free, 0.),
        Some("right") if !rtl => (free, 0.),
        _ => (0., 0.),
    }
}

fn track_offsets(tracks: &[style::TrackSize], sizes: &[f32], gap: f32, lead: f32) -> Vec<f32> {
    let mut offsets = vec![lead; sizes.len() + 1];
    let mut visible = false;
    for (i, track) in tracks.iter().enumerate() {
        if *track != style::TrackSize::Collapsed {
            if visible {
                offsets[i] += gap;
            }
            visible = true;
        }
        offsets[i + 1] = offsets[i] + sizes[i];
    }
    offsets
}

/// Fixed growth limits clamp an automatic content minimum but cannot
/// erase the margin, border, padding, or definite size of the item.
fn distribute_capped_minimum(tracks: &[style::TrackSize], sizes: &mut [f32], preferred: f32) {
    let deficit = preferred - sizes.iter().sum::<f32>();
    if deficit <= 0. {
        return;
    }
    let mut capacities = tracks
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            let style::TrackSize::AutoCapped(cap) = *t else {
                return None;
            };
            Some((i, (cap - sizes[i]).max(0.)))
        })
        .collect::<Vec<_>>();
    capacities.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut rest = deficit;
    for (j, &(i, cap)) in capacities.iter().enumerate() {
        let increase = cap.min(rest / (capacities.len() - j) as f32);
        sizes[i] += increase;
        rest -= increase;
    }
    if rest > 0. {
        let extra = rest / sizes.len() as f32;
        for v in sizes {
            *v += extra;
        }
    }
}

/// Spans across flexible tracks form a single group, independent of
/// span length. They all start from the bases established by the
/// intrinsic tracks and the items that cross no flexible tracks.
fn apply_flex_spans(
    tracks: &[style::TrackSize],
    bases: &mut [f32],
    spans: Vec<(std::ops::Range<usize>, f32)>,
) {
    if spans.is_empty() {
        return;
    }
    // Single-track flex contributions are part of this same group.
    // Retain them as planned increases, not as pre-existing bases.
    let mut initial = bases.to_vec();
    for (track, size) in tracks.iter().zip(&mut initial) {
        if matches!(
            track,
            style::TrackSize::Fr(_) | style::TrackSize::MaxContentFr(_)
        ) {
            *size = 0.;
        }
    }
    let mut plan = Vec::new();
    for (range, minimum) in spans {
        plan.clear();
        plan.extend_from_slice(&initial[range.clone()]);
        distribute_flex_minimum(&tracks[range.clone()], &mut plan, minimum);
        for (base, &value) in bases[range].iter_mut().zip(&plan) {
            *base = base.max(value);
        }
    }
}

/// A multi-track item crossing a flexible track has no automatic content
/// minimum. Share its explicit minimum among flexible tracks with intrinsic
/// minima, reserving other tracks' bases first. Zero factors share equally
/// when no eligible track has a positive factor.
fn distribute_flex_minimum(tracks: &[style::TrackSize], bases: &mut [f32], minimum: f32) {
    use style::TrackSize::*;
    if minimum <= 0. {
        return;
    }
    let mut remaining = minimum;
    let mut sum = 0.;
    let mut count = 0;
    for (t, base) in tracks.iter().zip(bases.iter()) {
        remaining -= match *t {
            Px(v)
            | MinFr(v, _)
            | FixedRange(v, _)
            | MinIntrinsic(v)
            | MaxIntrinsic(v)
            | MinAuto(v) => v,
            Fr(f) | MaxContentFr(f) => {
                sum += f;
                count += 1;
                *base
            }
            _ => *base,
        };
    }
    if remaining <= 0. || count == 0 {
        return;
    }
    for (t, base) in tracks.iter().zip(bases) {
        if let Fr(f) | MaxContentFr(f) = t {
            *base += remaining
                * if sum > 0. {
                    *f / sum
                } else {
                    1. / count as f32
                };
        }
    }
}

fn distribute_intrinsic_span(
    tracks: &[style::TrackSize],
    occupied: &[bool],
    minima: &mut [f32],
    maxima: &mut [f32],
    basis: f32,
    min: f32,
    max: f32,
) {
    use style::{TrackSize, TrackSize::*};
    // A single-track item establishes a growth limit before spanning
    // items are considered. Freeze finite limits in increasing order of
    // remaining capacity so a narrow column never takes another's share.
    let mut bases: Vec<_> = tracks
        .iter()
        .enumerate()
        .map(|(i, t)| match *t {
            Px(v) | MinAuto(v) | FixedRange(v, _) | MinIntrinsic(v) | MaxIntrinsic(v) => v,
            Pct(p) => basis * p / 100.,
            MaxContent | MaxContentCapped(_) => maxima[i].max(minima[i]),
            _ => minima[i],
        })
        .collect();
    let intrinsic = |t: TrackSize| {
        matches!(
            t,
            Auto | MinContent
                | MaxContent
                | MinContentCapped(_)
                | MaxContentCapped(_)
                | FitContent(_)
                | AutoCapped(_)
        )
    };
    let max_min = |t: TrackSize| matches!(t, MaxContent | MaxContentCapped(_));
    let limits: Vec<_> = tracks
        .iter()
        .enumerate()
        .map(|(i, t)| match *t {
            MinContentCapped(v) | MaxContentCapped(v) | AutoCapped(v) => v,
            FitContent(v) if maxima[i] > 0. => v.min(maxima[i]),
            FitContent(v) => v,
            MinContent if minima[i] != 0. => minima[i],
            MinContent | MaxContent if occupied.get(i) == Some(&true) => maxima[i].max(minima[i]),
            _ if maxima[i] > 0. => maxima[i],
            _ => f32::INFINITY,
        })
        .collect();
    for (target, eligible, max_phase) in
        [(min, intrinsic as fn(_) -> _, false), (max, max_min, true)]
    {
        if !tracks.iter().copied().any(eligible) {
            continue;
        }
        let need = target - bases.iter().sum::<f32>();
        if need <= 0. {
            continue;
        }
        let mut room: Vec<_> = tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| eligible(**t))
            .map(|(i, _)| (i, (limits[i] - bases[i]).max(0.)))
            .collect();
        room.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut rest = need;
        for (j, &(i, cap)) in room.iter().enumerate() {
            let inc = cap.min(rest / (room.len() - j) as f32);
            bases[i] += inc;
            rest -= inc;
        }
        if rest > 0. {
            // If all affected tracks were frozen, prefer intrinsic
            // growth functions for the beyond-limit portion.
            let uncapped_maximum = max_phase && tracks.contains(&MaxContent);
            let mut grow: Vec<_> = tracks
                .iter()
                .enumerate()
                .filter_map(|(i, t)| {
                    (matches!(
                        t,
                        Auto | MinContent
                            | MaxContent
                            | FitContent(_)
                            | MinIntrinsic(_)
                            | MaxIntrinsic(_)
                            | MinAuto(_)
                    ) && (!max_phase || !matches!(t, FitContent(_)))
                        && !(uncapped_maximum && matches!(t, MinContent))
                        // A fixed-minimum track with an established
                        // limit is not an unbounded growth opportunity.
                        && (eligible(*t) || occupied.get(i) != Some(&true))
                        && limits[i] > bases[i])
                        .then_some(i)
                })
                .collect();
            if grow.is_empty() {
                // Beyond a fixed cap, prefer eligible tracks whose
                // growth function is itself intrinsic.
                grow.extend(room.iter().filter_map(|&(i, _)| {
                    matches!(tracks[i], Auto | MinContent | MaxContent | FitContent(_)).then_some(i)
                }));
            }
            if grow.is_empty() {
                grow.extend(room.iter().map(|&(i, _)| i));
            }
            let share = rest / grow.len() as f32;
            for i in grow {
                bases[i] += share;
            }
        }
    }
    // The growth-limit pass uses fixed maxima even when their minimum
    // has not reached that size. Preserve intrinsic bases separately.
    let mut deficit = max;
    let mut grow = Vec::new();
    let unbounded: Vec<_> = maxima.iter().map(|&m| m == 0.).collect();
    for (i, t) in tracks.iter().enumerate() {
        if intrinsic(*t) || matches!(t, MinIntrinsic(_) | MaxIntrinsic(_)) {
            minima[i] = bases[i];
        }
        if max_min(*t) {
            maxima[i] = bases[i];
        }
        deficit -= match *t {
            Capped(v)
            | FixedRange(_, v)
            | MinContentCapped(v)
            | MaxContentCapped(v)
            | AutoCapped(v) => v.max(bases[i]),
            FitContent(cap) => {
                // Charge only the capped growth limit against the span,
                // leaving any excess for its other tracks.
                maxima[i] = maxima[i].min(cap).max(bases[i]);
                if maxima[i] < cap {
                    grow.push(i);
                }
                maxima[i]
            }
            Auto | MaxContent | MaxIntrinsic(_) | MinAuto(_) => {
                maxima[i] = maxima[i].max(bases[i]);
                grow.push(i);
                maxima[i]
            }
            _ => bases[i],
        };
    }
    if deficit > 0. && !grow.is_empty() {
        if grow.iter().any(|&i| unbounded[i]) {
            grow.retain(|&i| unbounded[i]);
        }
        let share = deficit / grow.len() as f32;
        for i in grow {
            maxima[i] += share;
        }
    }
}

/// Each equal-span group uses the same starting sizes, even when the
/// ranges overlap. Accumulate the greatest increase for each track.
fn apply_span_group(
    tracks: &[style::TrackSize],
    occupied: &[bool],
    basis: f32,
    span: usize,
    (initial_min, initial_max): (&[f32], &[f32]),
    (minima, maxima): (&mut [f32], &mut [f32]),
    contributions: std::collections::BTreeMap<usize, (f32, f32)>,
) {
    // Complete the minimum phase across overlapping auto spans before
    // distributing any remaining max-content contributions.
    let separate = contributions.len() > 1 && tracks.iter().all(|t| *t == style::TrackSize::Auto);
    let mut bases = std::borrow::Cow::Borrowed(initial_min);
    for minimum_only in [true, false] {
        if minimum_only && !separate {
            continue;
        }
        for (&start, &(min, max)) in &contributions {
            let range = start..start + span;
            let mut planned_min = bases[range.clone()].to_vec();
            let mut planned_max = initial_max[range.clone()].to_vec();
            distribute_intrinsic_span(
                &tracks[range.clone()],
                occupied.get(range.clone()).unwrap_or_default(),
                &mut planned_min,
                &mut planned_max,
                basis,
                min,
                if minimum_only { min } else { max },
            );
            for (local, i) in range.enumerate() {
                minima[i] = minima[i].max(planned_min[local]);
                if !minimum_only {
                    maxima[i] = maxima[i].max(planned_max[local]);
                }
            }
        }
        if minimum_only {
            bases = std::borrow::Cow::Owned(minima.to_vec());
        }
    }
}

fn stretch_auto_rows(
    row_tmpl: &[style::TrackSize],
    row_heights: &mut [f32],
    total_h: f32,
    cs: &style::ComputedStyle,
) {
    // Under normal alignment, auto tracks share any remaining block space.
    if matches!(cs.align_content_css.as_str(), "normal" | "stretch") {
        let auto = row_tmpl
            .iter()
            .filter(|t| matches!(t, style::TrackSize::Auto | style::TrackSize::MinAuto(_)))
            .count();
        if auto > 0 {
            let spare = (total_h
                - row_heights.iter().sum::<f32>()
                - cs.row_gap * gap_count(row_tmpl) as f32)
                .max(0.);
            for (track, size) in row_tmpl.iter().zip(row_heights.iter_mut()) {
                if matches!(track, style::TrackSize::Auto | style::TrackSize::MinAuto(_)) {
                    *size += spare / auto as f32;
                }
            }
        }
    }
}

/// Text-only orthogonal items have independent inline contributions.
fn orthogonal_text_rows<'a>(
    tracks: &[style::TrackSize],
    height: f32,
    gap: f32,
    items: impl Iterator<Item = (usize, usize, &'a LayoutBox, f32)>,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> Option<Vec<f32>> {
    use style::TrackSize::*;
    if !tracks
        .iter()
        .any(|t| matches!(t, FitContent(_) | Auto | MinContent | MaxContent))
        || !tracks.iter().all(|t| {
            matches!(
                t,
                FitContent(_) | Px(_) | Pct(_) | FixedRange(..) | Auto | MinContent | MaxContent
            )
        })
    {
        return None;
    }
    let mut minima = vec![0f32; tracks.len()];
    let mut maxima = minima.clone();
    let mut spans = std::collections::BTreeMap::new();
    for (start, span, child, width) in items {
        let cs = style_of(child, styles)?;
        // Intrinsic and percentage inline sizes need their own width
        // resolution before a horizontal text probe can be trusted.
        if cs.writing_mode == style::WritingMode::HorizontalTb
            && (cs.width_fit_content
                || cs.width_min_content
                || cs.width_max_content
                || cs.width_pct.is_some())
        {
            return None;
        }
        if cs.height.is_some()
            || cs.height_pct.is_some()
            || cs.width.is_some()
            || child.children.is_empty()
            || !child
                .children
                .iter()
                .all(|c| matches!(c.content, BoxContent::Text(_)))
        {
            return None;
        }
        let d = child.dimensions;
        let inline = d.padding.top
            + d.padding.bottom
            + d.border.top
            + d.border.bottom
            + d.margin.top
            + d.margin.bottom;
        let block = d.padding.left + d.padding.right + d.border.left + d.border.right;
        let min = if cs.min_height.is_some() || scrollable_axis(cs, "overflow-y") {
            0.
        } else {
            (crate::table::cell_min_content_width(child, styles, measurer) - block).max(0.)
        };
        let max = crate::intrinsic::intrinsic_line_width(
            &child.children,
            child,
            styles,
            measurer,
            0.,
            false,
        )
        .max(min);
        let (min, max) = if cs.writing_mode == style::WritingMode::HorizontalTb {
            let mut probe = child.clone();
            probe.dimensions.content.width =
                (width - block - d.margin.left - d.margin.right).max(0.);
            let size = crate::flex::layout_item_contents_with_height(
                &mut probe, ctx, styles, measurer, None,
            );
            (size, size)
        } else {
            (min, max)
        };
        let extra = inline - (span - 1) as f32 * gap;
        let min = clamp_height(child, min, height, styles) + extra;
        let max = clamp_height(child, max, height, styles) + extra;
        if span == 1 {
            minima[start] = minima[start].max(min);
            maxima[start] = maxima[start].max(max);
        } else {
            let pair = spans
                .entry(span)
                .or_insert_with(std::collections::BTreeMap::new)
                .entry(start)
                .or_insert((min, max));
            pair.0 = pair.0.max(min);
            pair.1 = pair.1.max(max);
        }
    }
    if spans.is_empty() && tracks.len() < 2 {
        return None;
    }
    for (span, contributions) in spans {
        apply_span_group(
            tracks,
            &[],
            height,
            span,
            (&minima.clone(), &maxima.clone()),
            (&mut minima, &mut maxima),
            contributions,
        );
    }
    let measured: Vec<_> = tracks
        .iter()
        .enumerate()
        .map(|(i, &t)| match t {
            Auto => FixedRange(minima[i], maxima[i].max(minima[i])),
            _ => measured_track(t, minima[i], maxima[i]),
        })
        .collect();
    Some(resolve_tracks(&measured, height, gap, &minima))
}

/// Resolve intrinsic bounds before the free-space distribution step.
fn measured_track(track: style::TrackSize, min: f32, max: f32) -> style::TrackSize {
    use style::TrackSize::*;
    match track {
        FitContent(limit) => FixedRange(min, max.min(limit).max(min)),
        MinContent => Px(min),
        MaxContent => Px(max),
        MinIntrinsic(floor) => FixedRange(floor, min.max(floor)),
        MinAuto(floor) | MaxIntrinsic(floor) => FixedRange(floor, max.max(floor)),
        MinContentCapped(limit) => FixedRange(min, limit.max(min)),
        MaxContentCapped(limit) => FixedRange(max, limit.max(max)),
        MaxContentFr(f) => MinFr(max, f),
        other => other,
    }
}

/// Without a box tree, approximate intrinsic tracks as auto and use zero content minima.
pub fn resolve_unmeasured_grid_tracks(
    template: &[style::TrackSize],
    avail: f32,
    gap: f32,
    item_count: usize,
) -> Vec<f32> {
    let mut tracks = expand_auto_repeat_tracks(template, avail, gap);
    finish_repeats(&mut tracks, 0..0, std::iter::once((0, item_count)));
    for t in &mut tracks {
        *t = resolve_relative_track(*t, Some(avail));
        if let style::TrackSize::MaxContentFr(f) = *t {
            *t = style::TrackSize::Fr(f);
        }
        if matches!(
            t,
            style::TrackSize::FitContent(_)
                | style::TrackSize::MinContent
                | style::TrackSize::MaxContent
                | style::TrackSize::MinIntrinsic(_)
                | style::TrackSize::MaxIntrinsic(_)
                | style::TrackSize::MinContentCapped(_)
                | style::TrackSize::MaxContentCapped(_)
        ) {
            *t = style::TrackSize::Auto;
        }
    }
    let mut minima = vec![0.; tracks.len()];
    for (track, min) in tracks.iter_mut().zip(&mut minima) {
        if let style::TrackSize::MinAuto(floor) = track {
            *min = *floor;
            *track = style::TrackSize::Auto;
        }
    }
    resolve_tracks(&tracks, avail, gap, &minima)
}

/// Resolve a track list into pixel sizes within `avail`, accounting for `gap` between tracks.
fn resolve_tracks(tracks: &[style::TrackSize], avail: f32, gap: f32, minima: &[f32]) -> Vec<f32> {
    let total_gap = gap * gap_count(tracks) as f32;
    let space = (avail - total_gap).max(0.0);
    // Fixed (px + pct) consume space first; fr share the remainder; auto gets equal share of
    // whatever's left after fixed (treated like 1fr if any fr present, else equal split).
    let mut fixed = 0.0f32;
    let mut fr_total = 0.0f32;
    let mut auto_count = 0usize;
    let mut caps = Vec::new();
    let mut floors = Vec::new();
    for (i, t) in tracks.iter().enumerate() {
        match t {
            style::TrackSize::Px(v) => fixed += v,
            style::TrackSize::Pct(p) => fixed += avail * (p / 100.0),
            style::TrackSize::Fr(f) => fr_total += f,
            style::TrackSize::MinFr(min, f) => {
                fixed += min;
                if *f > 0. {
                    fr_total += f;
                    floors.push((*min, *f));
                }
            }
            style::TrackSize::Capped(limit) => caps.push(*limit),
            style::TrackSize::FixedRange(min, max) => {
                fixed += min;
                caps.push(max - min);
            }
            style::TrackSize::AutoCapped(limit) => {
                // Reserve the automatic minimum before distributing growth.
                let base = minima[i];
                fixed += base;
                caps.push((*limit - base).max(0.));
            }
            style::TrackSize::Ch { .. }
            | style::TrackSize::MinMax(..)
            | style::TrackSize::Calc { .. }
            | style::TrackSize::FitContentPct { .. }
            | style::TrackSize::FitContent(_)
            | style::TrackSize::MinContent
            | style::TrackSize::MaxContent
            | style::TrackSize::MinAuto(_)
            | style::TrackSize::MinIntrinsic(_)
            | style::TrackSize::MaxIntrinsic(_)
            | style::TrackSize::MinContentCapped(_)
            | style::TrackSize::MaxContentCapped(_)
            | style::TrackSize::MaxContentFr(_) => unreachable!("resolved during placement"),
            style::TrackSize::Auto => {
                fixed += minima[i];
                auto_count += 1;
            }
            style::TrackSize::AutoRepeatFill(_)
            | style::TrackSize::AutoRepeatFit(_)
            | style::TrackSize::AutoRepeatMinFr { .. }
            | style::TrackSize::Collapsed => {}
        }
    }
    let mut remaining = (space - fixed).max(0.0);
    // Maximize bounded tracks evenly. Freeze smaller limits first and
    // redistribute unused space before expanding fractional tracks.
    caps.sort_by(f32::total_cmp);
    let mut share = 0.;
    for (i, limit) in caps.iter().enumerate() {
        share = remaining / (caps.len() - i) as f32;
        remaining = (remaining - share.min(*limit)).max(0.);
    }
    // Stretch any remaining auto tracks only after flexible sizing.
    let auto_each = if fr_total == 0.0 && auto_count > 0 {
        remaining / auto_count as f32
    } else {
        0.0
    };
    // Add the reserved minima back for proportional distribution. Freeze
    // tracks whose share would be smaller than their floor, largest ratio first.
    let mut flexible = remaining + floors.iter().map(|(min, _)| min).sum::<f32>();
    floors.sort_by(|(a, x), (b, y)| (b / y).total_cmp(&(a / x)));
    for (min, factor) in floors {
        if flexible / fr_total.max(1.) * factor >= min {
            break;
        }
        flexible = (flexible - min).max(0.);
        fr_total -= factor;
    }
    let fr_unit = flexible / fr_total.max(1.);
    tracks
        .iter()
        .enumerate()
        .map(|(i, t)| match t {
            style::TrackSize::Px(v) => *v,
            style::TrackSize::AutoCapped(limit) => (minima[i] + share).min(limit.max(minima[i])),
            style::TrackSize::Pct(p) => avail * (p / 100.0),
            style::TrackSize::Fr(f) => fr_unit * f,
            style::TrackSize::MinFr(min, f) => min.max(fr_unit * f),
            style::TrackSize::Capped(limit) => share.min(*limit),
            style::TrackSize::FixedRange(min, max) => (min + share).min(*max),
            style::TrackSize::Ch { .. }
            | style::TrackSize::MinMax(..)
            | style::TrackSize::Calc { .. }
            | style::TrackSize::FitContentPct { .. }
            | style::TrackSize::FitContent(_)
            | style::TrackSize::MinContent
            | style::TrackSize::MaxContent
            | style::TrackSize::MinAuto(_)
            | style::TrackSize::MinIntrinsic(_)
            | style::TrackSize::MaxIntrinsic(_)
            | style::TrackSize::MinContentCapped(_)
            | style::TrackSize::MaxContentCapped(_)
            | style::TrackSize::MaxContentFr(_) => unreachable!("resolved during placement"),
            style::TrackSize::Auto => minima[i] + auto_each,
            style::TrackSize::AutoRepeatFill(_)
            | style::TrackSize::AutoRepeatFit(_)
            | style::TrackSize::AutoRepeatMinFr { .. }
            | style::TrackSize::Collapsed => 0.0,
        })
        .collect()
}

/// Resolve row heights. Px/Pct/Fr resolve against the container height if known; auto rows get a
/// content estimate (max intrinsic item height in the row) or an equal share.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_row_heights(
    tracks: &[style::TrackSize],
    container_h: Option<f32>,
    gap: f32,
    num: usize,
    placed: &[(usize, usize, usize)], // (row, span, child_index)
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    measured_h: &[f32], // per-child laid-out content height (0 if not measured)
    subgrid_heights: &HashMap<dom::NodeId, f32>,
    min_content_height: bool,
    row_names: impl Fn(&style::ComputedStyle, std::ops::Range<usize>) -> Vec<Vec<String>>,
) -> Vec<f32> {
    // Establish track sizes from single-row contributions first. Use the
    // greater of the single-line intrinsic estimate and the actually-laid-out height (which
    // accounts for wrapped text and nested flex/grid/block subtrees), plus the item's own vertical
    // box edges, so the row track is tall enough to contain its items.
    let lane_rows = style_of(boxx, styles).filter(|s| s.grid_lanes);
    let mut auto_lane_height = 0f32;
    let intrinsic_lanes = lane_rows.is_some() && tracks.contains(&style::TrackSize::MinContent);
    let mut orthogonal_lane_min = 0f32;
    let mut orthogonal_lane_max = 0f32;
    let mut auto_lane_limit = 0f32;
    let mut growth_limits = vec![0f32; num];
    let mut content_rows = vec![0.0f32; num];
    let mut spanning = Vec::new();
    let mut flex_spans = Vec::new();
    for &(r, span, idx) in placed {
        if r < num {
            let child = &boxx.children[idx];
            let m = child.dimensions.margin;
            let b = child.dimensions.border;
            let p = child.dimensions.padding;
            let v_edges = m.top + m.bottom + b.top + b.bottom + p.top + p.bottom;
            // Both height estimates are content-box sizes. Include the item's
            // outer edges even when a definite height exceeds its laid-out text.
            let measured = measured_h[idx];
            // The measurement pass resolves percentage-sized images against
            // their track. The unlaid bitmap still has its intrinsic height.
            let est = if matches!(child.content, BoxContent::Image(_)) {
                measured
            } else {
                intrinsic_cross_height(child, styles, measurer)
            };
            // Resolve absolute constraints before distributing the row across
            // fragments. A percentage has no definite row basis here.
            let span = span.min(num - r);
            // In an orthogonal subgrid the local columns are physical
            // rows. Place contributions in local order, then translate
            // each span and its outer decorations into the parent.
            if let Some(sub) = style_of(child, styles).filter(|s| {
                span > 1
                    && s.writing_mode != style::WritingMode::HorizontalTb
                    && shares_grid_axis(s, true)
            }) {
                let reverse = reversed_axis(sub, false);
                let half = if sub.column_gap_normal {
                    0.
                } else {
                    (sub.column_gap - gap) * 0.5
                };
                let top = m.top + b.top + p.top;
                let bottom = m.bottom + b.bottom + p.bottom;
                content_rows[r] = content_rows[r].max(top);
                content_rows[r + span - 1] = content_rows[r + span - 1].max(bottom);
                let mut cursor = 0;
                for item in child.children.iter().filter(|c| !is_out_of_flow(c, styles)) {
                    let placement = style_of(item, styles).and_then(|s| s.grid_column);
                    let (start, n) =
                        placement_to_cell(constrain_subgrid(placement, Some(span)), span);
                    let n = n.min(span);
                    let local = start
                        .unwrap_or_else(|| if cursor + n > span { 0 } else { cursor })
                        .min(span - n);
                    if start.is_none() {
                        cursor = local + n;
                    }
                    let i = if reverse { span - local - n } else { local };
                    let d = &item.dimensions;
                    if let Some(nested) = style_of(item, styles).filter(|s| {
                        s.writing_mode == style::WritingMode::HorizontalTb
                            && shares_grid_axis(s, false)
                    }) {
                        let edges =
                            subgrid_row_edges(item, nested, n, gap + 2. * half, true, styles);
                        for (index, edge) in edges.into_iter().enumerate() {
                            let row = i + index;
                            let extra = if row == 0 { top } else { half }
                                + if row + 1 == span { bottom } else { half };
                            content_rows[r + row] = content_rows[r + row].max(edge + extra);
                        }
                        // Fixed block sizes spanning nested rows participate
                        // in the same growth phase as direct spanning items.
                        for descendant in
                            item.children.iter().filter(|c| !is_out_of_flow(c, styles))
                        {
                            let Some(height) = explicit_height(descendant, styles) else {
                                continue;
                            };
                            let placement = style_of(descendant, styles).and_then(|s| s.grid_row);
                            let (Some(start), length) =
                                placement_to_cell(constrain_subgrid(placement, Some(n)), n)
                            else {
                                continue;
                            };
                            if length > 1 && start + length <= n {
                                let dim = &descendant.dimensions;
                                let outer = clamp_height(descendant, height, 0., styles)
                                    + dim.margin.top
                                    + dim.margin.bottom
                                    + dim.border.top
                                    + dim.border.bottom
                                    + dim.padding.top
                                    + dim.padding.bottom;
                                spanning.push((length, r + i + start, outer));
                            }
                        }
                        continue;
                    }
                    // An indefinite auto row accommodates an orthogonal
                    // item's max-content inline extent before it wraps.
                    let available = if container_h.is_none()
                        && matches!(tracks[r + i], style::TrackSize::Auto)
                        && item
                            .children
                            .iter()
                            .all(|c| matches!(c.content, BoxContent::Text(_)))
                    {
                        crate::intrinsic::intrinsic_line_width(
                            &item.children,
                            item,
                            styles,
                            measurer,
                            0.,
                            false,
                        )
                    } else {
                        0.
                    };
                    let size = clamp_height(
                        item,
                        fit_vertical_text(item, available, styles, measurer)
                            .unwrap_or_else(|| intrinsic_cross_height(item, styles, measurer)),
                        0.,
                        styles,
                    ) + d.margin.top
                        + d.margin.bottom
                        + d.padding.top
                        + d.padding.bottom
                        + d.border.top
                        + d.border.bottom
                        + if i == 0 { top } else { half }
                        + if i + n == span { bottom } else { half };
                    if n == 1 {
                        content_rows[r + i] = content_rows[r + i].max(size);
                    } else {
                        spanning.push((n, r + i, size));
                    }
                }
                continue;
            }
            // The height of an independently measured subgrid would
            // include implicit rows that cannot exist in the shared axis.
            // Instead, size those rows from the descendants' contributions.
            if let Some(sub) = style_of(child, styles).filter(|s| {
                span > 1
                    && s.writing_mode == style::WritingMode::HorizontalTb
                    && shares_grid_axis(s, false)
            }) {
                let half = if sub.row_gap_normal {
                    0.
                } else {
                    (sub.row_gap - gap) * 0.5
                };
                // An unplaced item can land in any lane. Its maximum
                // extra margin must include both sides at the same position.
                let edge_sizes = subgrid_row_edges(child, sub, span, gap, false, styles);
                let largest_extra = edge_sizes.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                // Item contributions already include their own descendants'
                // edge sizes. Add only this subgrid's extra margins.
                let outer_extra =
                    (m.top + b.top + p.top + half).max(m.bottom + b.bottom + p.bottom + half);
                let outer_extra = if span > 2 {
                    outer_extra.max(2. * half)
                } else {
                    outer_extra
                };
                let auto_subgrid = lane_rows.is_some_and(|grid| {
                    let placement = if grid.writing_mode == style::WritingMode::HorizontalTb {
                        sub.grid_row
                    } else {
                        sub.grid_column
                    };
                    placement_to_cell(placement, num).0.is_none()
                });
                if auto_subgrid {
                    auto_lane_height = auto_lane_height.max(largest_extra);
                } else {
                    for (height, edge) in content_rows[r..r + span].iter_mut().zip(edge_sizes) {
                        *height = height.max(edge);
                    }
                }
                let names = row_names(sub, r..r + span);
                let mut lane_minimum = 0f32;
                let mut cursor = 0;
                // Standalone columns grow to fit definite placements and
                // the widest automatic span before row auto-placement.
                let columns = child
                    .subgrid_columns
                    .as_ref()
                    .map_or_else(
                        || {
                            let explicit = sub.grid_template_columns.len();
                            child
                                .children
                                .iter()
                                .filter(|c| !is_out_of_flow(c, styles))
                                .fold(explicit, |count, item| {
                                    let (start, width) = placement_to_cell(
                                        style_of(item, styles).and_then(|s| s.grid_column),
                                        explicit,
                                    );
                                    count.max(start.unwrap_or(0) + width)
                                })
                        },
                        |axis| axis.sizes.len(),
                    )
                    .max(1);
                let mut flow = GridFlow {
                    minor_count: columns,
                    ..Default::default()
                };
                let auto_flow = sub
                    .extra_properties
                    .get("grid-auto-flow")
                    .map(String::as_str)
                    .unwrap_or("row");
                for item in child.children.iter().filter(|c| !is_out_of_flow(c, styles)) {
                    let placement = constrain_subgrid(
                        style_of(item, styles)
                            .and_then(|s| named_placement(s, false, &names, span + 1)),
                        Some(span),
                    );
                    let (start, n) = placement_to_cell(placement, span);
                    let n = n.min(span);
                    let local = if !sub.grid_lanes && !auto_flow.starts_with("column") {
                        let (col, w) = placement_to_cell(
                            style_of(item, styles).and_then(|s| s.grid_column),
                            columns,
                        );
                        flow.place(start, col, n, w.min(columns), auto_flow.contains("dense"))
                            .0
                            .min(span - 1)
                    } else {
                        let local = start
                            .unwrap_or_else(|| if cursor + n > span { 0 } else { cursor })
                            .min(span - n);
                        if start.is_none() {
                            cursor = local + n;
                        }
                        local
                    };
                    // Placement can extend past the last shared line. Clamp
                    // both edges just as in final subgrid layout.
                    let n = n.min(span - local);
                    let above = if local == 0 {
                        m.top + b.top + p.top
                    } else {
                        half
                    };
                    let below = if local + n == span {
                        m.bottom + b.bottom + p.bottom
                    } else {
                        half
                    };
                    let d = &item.dimensions;
                    let edges = d.margin.top
                        + d.margin.bottom
                        + d.border.top
                        + d.border.bottom
                        + d.padding.top
                        + d.padding.bottom;
                    let mut height = intrinsic_cross_height(item, styles, measurer);
                    // The measurement pass laid out each standalone column
                    // at its available width, including wrapping inside blocks.
                    if n == 1 && explicit_height(item, styles).is_none() && height == 0. {
                        if let Some(&measured) = item.node.and_then(|id| subgrid_heights.get(&id)) {
                            height = measured;
                        }
                    }
                    if explicit_height(item, styles).is_none() && height == 0. {
                        height = item
                            .children
                            .iter()
                            .filter(|c| !is_out_of_flow(c, styles))
                            .filter_map(|c| {
                                let d = &c.dimensions;
                                Some(
                                    explicit_height(c, styles)?
                                        + d.margin.top
                                        + d.margin.bottom
                                        + d.padding.top
                                        + d.padding.bottom
                                        + d.border.top
                                        + d.border.bottom,
                                )
                            })
                            .sum();
                    }
                    let mut outer = clamp_height(item, height, 0., styles) + edges;
                    if n == 1 && explicit_height(item, styles).is_none() {
                        if let Some(shared) = single_shared_row_height(item, styles, measurer) {
                            outer = outer.max(shared + d.margin.top + d.margin.bottom);
                        }
                    }
                    if sub.grid_lanes && start.is_none() && n == 1 {
                        let extra =
                            if style_of(item, styles).is_some_and(|s| shares_grid_axis(s, false)) {
                                outer_extra.max(v_edges)
                            } else {
                                outer_extra
                            };
                        lane_minimum = lane_minimum.max(outer + extra);
                        continue;
                    }
                    let h = outer + above + below;
                    if n > 1 {
                        spanning.push((n, r + local, h));
                    } else if auto_subgrid {
                        // A local line number does not assign the outer
                        // subgrid to a lane during intrinsic sizing.
                        auto_lane_height = auto_lane_height.max(h);
                    } else {
                        content_rows[r + local] = content_rows[r + local].max(h);
                    }
                }
                if lane_minimum > 0. {
                    for size in &mut content_rows[r..r + span] {
                        *size = size.max(lane_minimum);
                    }
                }
                spanning.push((span, r, v_edges));
                continue;
            }
            // A text field scrolls its value internally. Overflow on the
            // control does not remove its intrinsic minimum row size.
            let releases_minimum = |s: &style::ComputedStyle| {
                s.min_height.is_some()
                    || (matches!(child.content, BoxContent::Image(_))
                        && matches!(s.max_height, Some(style::SizeConstraint::Pct(_))))
                    || (child.input_size.is_none() && scrollable_axis(s, "overflow-y"))
            };
            // A zero flex factor receives no share of the content height.
            // Its automatic track minimum still includes the item's minimum
            // contribution and edges. Scrollable overflow removes the
            // content-based automatic minimum used by ordinary grid items.
            let orthogonal_min = (span == 1
                && (intrinsic_lanes
                    || matches!(tracks[r], style::TrackSize::MinContent)
                    || container_h.is_some() && matches!(tracks[r], style::TrackSize::Fr(_)))
                && style_of(child, styles).is_some_and(|s| {
                    s.writing_mode != style::WritingMode::HorizontalTb
                        && s.height.is_none()
                        && s.height_pct.is_none()
                })
                && !child.children.is_empty()
                && child
                    .children
                    .iter()
                    .all(|c| matches!(c.content, BoxContent::Text(_))))
            .then(|| {
                crate::table::cell_min_content_width(child, styles, measurer).min(est.max(measured))
            });
            let contribution = if span == 1
                && (matches!(tracks[r], style::TrackSize::Fr(0.))
                    || (container_h.is_some() && matches!(tracks[r], style::TrackSize::Fr(_))))
                && style_of(child, styles)
                    .is_some_and(|cs| cs.height.is_none() && releases_minimum(cs))
            {
                0.
            } else if matches!(tracks[r], style::TrackSize::MinContent)
                || container_h.is_some() && matches!(tracks[r], style::TrackSize::Fr(_))
            {
                orthogonal_min.unwrap_or(est.max(measured))
            } else {
                est.max(measured)
            };
            // The specified size replaces overflowing content. Convert
            // border-box dimensions before adding outer edges below.
            let specified = explicit_height(child, styles).map(|height| {
                if box_sizing_of(child, styles) == style::BoxSizing::BorderBox {
                    (height - b.top - b.bottom - p.top - p.bottom).max(0.)
                } else {
                    height
                }
            });
            let contribution = specified.unwrap_or_else(|| match tracks[r] {
                style::TrackSize::AutoCapped(limit) if span == 1 => {
                    contribution.min((limit - v_edges).max(0.))
                }
                _ => contribution,
            });
            let contribution = if span == 1
                && specified.is_none()
                && style_of(boxx, styles)
                    .is_some_and(|grid| grid.writing_mode == style::WritingMode::HorizontalTb)
            {
                text_wrap_limit(tracks[r], num, container_h)
                    .and_then(|limit| fit_vertical_text(child, limit, styles, measurer))
                    .map_or(contribution, |h| contribution.min(h))
            } else {
                contribution
            };
            if span > 1
                && tracks[r..r + span]
                    .iter()
                    .all(|t| matches!(t, style::TrackSize::AutoCapped(_)))
            {
                let minimum = clamp_height(child, specified.unwrap_or_default(), 0., styles)
                    + v_edges
                    - gap * (span - 1) as f32;
                distribute_capped_minimum(
                    &tracks[r..r + span],
                    &mut content_rows[r..r + span],
                    minimum,
                );
                continue;
            }
            // Fit-content caps max-content growth but leaves the automatic
            // minimum intact. A smaller explicit minimum permits clipping
            // the contribution to the sum of the track limits.
            let contribution =
                if specified.is_none() && style_of(child, styles).is_some_and(releases_minimum) {
                    let limit = tracks[r..r + span]
                        .iter()
                        .map(|t| match t {
                            style::TrackSize::FitContent(v) => Some(*v),
                            _ => None,
                        })
                        .sum::<Option<f32>>();
                    limit.map_or(contribution, |v| {
                        contribution.min((v + gap * (span - 1) as f32 - v_edges).max(0.))
                    })
                } else {
                    contribution
                };
            let h = if span == 1 {
                single_shared_row_height(child, styles, measurer).map(|height| {
                    let outer = height + m.top + m.bottom;
                    // Measurement includes wrapping in the standalone
                    // columns. An authored size on the shared axis is
                    // ignored and cannot supply this contribution.
                    if specified.is_none()
                        && style_of(child, styles).is_some_and(|s| {
                            child.children.len() <= s.grid_template_columns.len().max(1)
                        })
                    {
                        outer.max(measured + v_edges)
                    } else {
                        outer
                    }
                })
            } else {
                None
            }
            .unwrap_or_else(|| clamp_height(child, contribution, 0., styles) + v_edges);
            // An explicit minimum replaces the automatic minimum for
            // an auto or percentage-sized item. Keep its measured height
            // as a growth limit so free space can still expand the row.
            let limit = h;
            let rows = &tracks[r..r + span];
            let h = if container_h.is_some()
                && rows.contains(&style::TrackSize::Auto)
                && rows
                    .iter()
                    .all(|track| matches!(track, style::TrackSize::Auto | style::TrackSize::Px(_)))
                && specified.is_none()
                && style_of(child, styles)
                    .is_some_and(|s| releases_minimum(s) && !shares_grid_axis(s, false))
            {
                // Fixed rows and internal gutters already contribute to
                // the spanned area. Only auto rows share the remainder.
                let mut remainder = limit - gap * (span - 1) as f32;
                let mut count = 0;
                for row in rows {
                    if let style::TrackSize::Px(size) = row {
                        remainder -= size;
                    } else {
                        count += 1;
                    }
                }
                for (row, growth) in rows.iter().zip(&mut growth_limits[r..r + span]) {
                    if *row == style::TrackSize::Auto {
                        *growth = growth.max(remainder / count as f32);
                    }
                }
                clamp_height(child, 0., 0., styles) + v_edges
            } else {
                h
            };
            if span == 1
                && lane_rows.is_some_and(|grid| {
                    let placement = style_of(child, styles).and_then(|s| {
                        if grid.writing_mode == style::WritingMode::HorizontalTb {
                            s.grid_row
                        } else {
                            s.grid_column
                        }
                    });
                    placement_to_cell(placement, num).0.is_none()
                })
            {
                // An unplaced item contributes to every eligible lane.
                // Each lane uses its own intrinsic sizing function.
                if let Some(min) = orthogonal_min.filter(|_| intrinsic_lanes) {
                    orthogonal_lane_min =
                        orthogonal_lane_min.max(clamp_height(child, min, 0., styles) + v_edges);
                    orthogonal_lane_max = orthogonal_lane_max
                        .max(clamp_height(child, est.max(measured), 0., styles) + v_edges);
                } else {
                    auto_lane_height = auto_lane_height.max(h);
                }
                auto_lane_limit = auto_lane_limit.max(limit);
            }
            if span > 1
                && container_h.is_some()
                && tracks[r..r + span].iter().any(|t| {
                    matches!(
                        t,
                        style::TrackSize::Fr(_)
                            | style::TrackSize::MinFr(..)
                            | style::TrackSize::MaxContentFr(_)
                    )
                })
            {
                let minimum = clamp_height(
                    child,
                    explicit_height(child, styles).unwrap_or_default(),
                    0.,
                    styles,
                ) + v_edges
                    - gap * (span - 1) as f32;
                let any_lane = lane_rows.is_some_and(|grid| {
                    let placement = style_of(child, styles).and_then(|s| {
                        if grid.writing_mode == style::WritingMode::HorizontalTb {
                            s.grid_row
                        } else {
                            s.grid_column
                        }
                    });
                    placement_to_cell(placement, num).0.is_none()
                });
                if minimum > 0. {
                    let starts = if any_lane { 0..=num - span } else { r..=r };
                    for start in starts {
                        let range = start..start + span;
                        if !tracks[range.clone()].contains(&style::TrackSize::Collapsed) {
                            flex_spans.push((range, minimum));
                        }
                    }
                }
            } else if span > 1 {
                let automatic = lane_rows.is_some_and(|grid| {
                    let placement = style_of(child, styles).and_then(|s| {
                        if grid.writing_mode == style::WritingMode::HorizontalTb {
                            s.grid_row
                        } else {
                            s.grid_column
                        }
                    });
                    placement_to_cell(placement, num).0.is_none()
                });
                if automatic {
                    for start in 0..=num - span {
                        if !tracks[start..start + span].contains(&style::TrackSize::Collapsed) {
                            spanning.push((span, start, h));
                        }
                    }
                } else {
                    spanning.push((span, r, h));
                }
            } else {
                content_rows[r] = content_rows[r].max(h);
            }
        }
    }

    if auto_lane_height > 0. || orthogonal_lane_max > 0. {
        for (size, track) in content_rows.iter_mut().zip(tracks) {
            let orthogonal = if matches!(track, style::TrackSize::MinContent) {
                orthogonal_lane_min
            } else {
                orthogonal_lane_max
            };
            *size = size.max(auto_lane_height).max(orthogonal);
        }
    }

    // Only the deficit across a span contributes extra height. Fixed tracks
    // and gutters already take up space. Prefer growing flexible rows when
    // present so a sidebar cannot stretch a heading above a long article.
    for (size, track) in content_rows.iter_mut().zip(tracks) {
        if let style::TrackSize::MinAuto(min)
        | style::TrackSize::MinIntrinsic(min)
        | style::TrackSize::MaxIntrinsic(min) = track
        {
            *size = size.max(*min);
        }
    }
    spanning.sort_by_key(|&(span, _, _)| span);
    // Items of equal span plan their increases against the same bases.
    // Only the greatest requested increase per track carries forward.
    for group in spanning.chunk_by(|a, b| a.0 == b.0) {
        let mut planned = content_rows.clone();
        for &(span, start, height) in group {
            use style::TrackSize::*;
            let range = start..start + span;
            let rows = &tracks[range.clone()];
            let sizes = &content_rows[range.clone()];
            let flex = rows
                .iter()
                .any(|t| matches!(t, Fr(f) | MinFr(_, f) | MaxContentFr(f) if *f > 0.));
            if flex && container_h.is_some() {
                // The definite-size solver assigns the remaining space to fr rows.
                continue;
            }
            let mut deficit = height - gap * (span - 1) as f32;
            // First grow tracks with intrinsic minima. A fixed minimum
            // and intrinsic maximum only participates in the later phase.
            let intrinsic_min = rows.iter().any(|t| {
                matches!(
                    t,
                    Auto | MinAuto(_)
                        | MinContent
                        | MaxContent
                        | MinContentCapped(_)
                        | MaxContentCapped(_)
                )
            });
            let weight = |track: &style::TrackSize| match track {
                Fr(f) | MinFr(_, f) | MaxContentFr(f) if flex => f.max(0.),
                MinIntrinsic(_) | MaxIntrinsic(_) if !flex && !intrinsic_min => 1.,
                Auto | MinAuto(_) | MinContent | MaxContent | MinContentCapped(_)
                | MaxContentCapped(_) | FitContent(_)
                    if !flex =>
                {
                    1.
                }
                Pct(_) if !flex && container_h.is_none() => 1.,
                _ => 0.,
            };
            let mut total = 0.;
            for (track, size) in rows.iter().zip(sizes.iter()) {
                deficit -= match track {
                    Px(px) | Capped(px) | FixedRange(_, px) | AutoCapped(px) => *px,
                    Pct(p) => container_h.map_or(*size, |space| space * p / 100.),
                    _ => *size,
                };
                total += weight(track);
            }
            if deficit > 0. && total > 0. {
                // All shorter spans have established growth limits.
                // Rows untouched by earlier groups can still grow freely.
                let unbounded = !flex
                    && rows
                        .iter()
                        .zip(sizes)
                        .any(|(t, limit)| *limit == 0. && weight(t) > 0.);
                if unbounded {
                    total = rows
                        .iter()
                        .zip(sizes)
                        .filter(|(_, limit)| **limit == 0.)
                        .map(|(t, _)| weight(t))
                        .sum();
                }
                for ((track, size), target) in rows.iter().zip(sizes).zip(&mut planned[range]) {
                    if unbounded && *size > 0. {
                        continue;
                    }
                    *target = target.max(*size + deficit * weight(track) / total);
                }
            }
        }
        content_rows = planned;
    }
    apply_flex_spans(tracks, &mut content_rows, flex_spans);

    if let Some(ch) = container_h {
        let measured: Vec<_> = tracks
            .iter()
            .enumerate()
            .map(|(i, t)| match t {
                style::TrackSize::Auto
                    if growth_limits[i].max(auto_lane_limit) > content_rows[i] =>
                {
                    style::TrackSize::FixedRange(
                        content_rows[i],
                        growth_limits[i].max(auto_lane_limit),
                    )
                }
                style::TrackSize::Auto | style::TrackSize::Fr(0.) => {
                    style::TrackSize::Px(content_rows[i])
                }
                style::TrackSize::Fr(f) => style::TrackSize::MinFr(content_rows[i], *f),
                // Percentages use the full content box, before subtracting gaps.
                style::TrackSize::Pct(p) => style::TrackSize::Px(ch * p / 100.),
                other => measured_track(*other, content_rows[i], content_rows[i]),
            })
            .collect();
        resolve_tracks(&measured, ch, gap, &content_rows)
    } else {
        // No container height: px/pct(→0) fixed, fr→content estimate, auto→content estimate.
        tracks
            .iter()
            .enumerate()
            .map(|(i, t)| match t {
                style::TrackSize::Px(v) => *v,
                style::TrackSize::Ch { .. }
                | style::TrackSize::MinMax(..)
                | style::TrackSize::Calc { .. }
                | style::TrackSize::FitContentPct { .. }
                | style::TrackSize::Pct(_) => content_rows[i],
                style::TrackSize::Fr(_) | style::TrackSize::MaxContentFr(_) => content_rows[i],
                style::TrackSize::MinFr(min, 0.) => *min,
                style::TrackSize::MinFr(min, _) => min.max(content_rows[i]),
                style::TrackSize::Capped(limit) => *limit,
                // Automatic minima were clamped during measurement.
                // Explicit minima may still exceed a fixed maximum.
                style::TrackSize::AutoCapped(limit) => limit.max(content_rows[i]),
                style::TrackSize::FixedRange(min, limit) => {
                    if min_content_height {
                        *min
                    } else {
                        *limit
                    }
                }
                style::TrackSize::Auto
                | style::TrackSize::FitContent(_)
                | style::TrackSize::MinContent
                | style::TrackSize::MaxContent
                | style::TrackSize::MinAuto(_)
                | style::TrackSize::MinIntrinsic(_)
                | style::TrackSize::MaxIntrinsic(_) => content_rows[i],
                style::TrackSize::MinContentCapped(limit)
                | style::TrackSize::MaxContentCapped(limit) => limit.max(content_rows[i]),
                style::TrackSize::AutoRepeatFill(_)
                | style::TrackSize::AutoRepeatFit(_)
                | style::TrackSize::AutoRepeatMinFr { .. }
                | style::TrackSize::Collapsed => 0.0,
            })
            .collect()
    }
}

// Negative lines count from the explicit end. Extend the grid before
// line one and translate only positive references into the enlarged grid.
fn prepend_implicit_tracks(
    tracks: &mut Vec<style::TrackSize>,
    pattern: &[style::TrackSize],
    placements: impl Iterator<Item = style::GridPlacement>,
) -> usize {
    // A definite end without a start occupies the preceding track. A
    // backward span can therefore create tracks before a positive line.
    let absolute = |line: i32| {
        if line < 0 {
            tracks.len() as i64 + 2 + i64::from(line)
        } else {
            i64::from(line)
        }
    };
    let first = placements
        .filter_map(|p| {
            let start = p.start.map(absolute);
            match p.end {
                style::GridEnd::Line(end) => {
                    let end = absolute(end);
                    Some(start.map_or_else(
                        || end - i64::from(p.start_span.unwrap_or(1).max(1)),
                        |s| s.min(end),
                    ))
                }
                _ => start,
            }
        })
        .min()
        .unwrap_or(1);
    let count =
        ((1 - first).max(0) as usize).min(style::MAX_GRID_TRACKS.saturating_sub(tracks.len()));
    if count > 0 {
        tracks.splice(
            ..0,
            (0..count).rev().map(|i| {
                if pattern.is_empty() {
                    style::TrackSize::Auto
                } else {
                    pattern[pattern.len() - 1 - i % pattern.len()]
                }
            }),
        );
    }
    count
}

fn shift_positive(
    mut placement: Option<style::GridPlacement>,
    count: usize,
) -> Option<style::GridPlacement> {
    if let Some(p) = &mut placement {
        let shift = |line: &mut i32| {
            if *line > 0 {
                *line = line.saturating_add(count as i32);
            }
        };
        if let Some(line) = &mut p.start {
            shift(line);
        }
        if let style::GridEnd::Line(line) = &mut p.end {
            shift(line);
        }
    }
    placement
}

fn resolve_lines(mut placement: style::GridPlacement, tracks: usize) -> style::GridPlacement {
    let resolve = |line: i32| {
        if line < 0 {
            (tracks as i32 + 2 + line).max(1)
        } else {
            line
        }
    };
    placement.start = placement.start.map(resolve);
    if let style::GridEnd::Line(end) = placement.end {
        placement.end = style::GridEnd::Line(resolve(end));
    }
    placement
}

/// Convert numeric grid lines to an optional zero-based start and span.
/// Spans may create implicit tracks beyond the explicit grid.
pub(crate) fn placement_to_cell(
    p: Option<style::GridPlacement>,
    num: usize,
) -> (Option<usize>, usize) {
    let Some(pl) = p.map(|p| resolve_lines(p, num)) else {
        return (None, 1);
    };
    let (start, span) = match (pl.start, pl.end) {
        (Some(a), style::GridEnd::Line(b)) => (Some(a.min(b)), a.abs_diff(b).max(1) as usize),
        (None, style::GridEnd::Line(end)) => {
            let n = pl.start_span.unwrap_or(1).max(1);
            (Some(end.saturating_sub(n)), n as usize)
        }
        (start, style::GridEnd::Span(n)) => (start, pl.start_span.unwrap_or(n).max(1) as usize),
        (start, style::GridEnd::Auto) => (start, pl.start_span.unwrap_or(1).max(1) as usize),
    };
    // Positive lines have already been shifted past any leading
    // implicit tracks. Reserve a bounded range on each side of line one.
    let limit = 2 * style::MAX_GRID_TRACKS;
    let start = start.map(|line| (line.max(1) as usize - 1).min(limit - 1));
    (start, span.min(limit - start.unwrap_or_default()))
}

fn grid_axis_edges(
    placement: Option<style::GridPlacement>,
    geometry: &GridGeometry,
    horizontal: bool,
    start_edge: f32,
    end_edge: f32,
    start_sets_min: bool,
) -> (f32, f32) {
    let Some(pl) = placement else {
        return (start_edge.min(end_edge), start_edge.max(end_edge));
    };
    let vertical = geometry.writing_mode != style::WritingMode::HorizontalTb;
    let axis = usize::from(horizontal == vertical);
    let lines = if horizontal {
        &geometry.column_lines
    } else {
        &geometry.row_lines
    };
    let tracks = &geometry.tracks[axis];
    // Both forward and backward line indices refer to the explicit grid.
    // A positioned child cannot generate additional implicit tracks.
    let index = |line: i32| {
        let explicit = if line < 0 {
            geometry.explicit_tracks[axis] as i64 + 1 + line as i64
        } else {
            line as i64 - 1
        };
        explicit + geometry.implicit_before[axis] as i64
    };
    let mut a = pl.start.map(index);
    let mut b = match pl.end {
        style::GridEnd::Line(line) => Some(index(line)),
        style::GridEnd::Span(span) => a.map(|start| start + span.max(1) as i64),
        style::GridEnd::Auto => None,
    };
    if let (Some(span), Some(end)) = (pl.start_span, b) {
        a = Some(end - span.max(1) as i64);
    }
    if let (Some(start), Some(end)) = (a, b) {
        if start == end {
            b = Some(start + 1);
        } else if start > end {
            std::mem::swap(&mut a, &mut b);
        }
    }
    let valid = |line: i64| usize::try_from(line).ok().filter(|&i| i <= tracks.len());
    let start_line = a.and_then(valid).and_then(|i| lines.get(i)).copied();
    // A gutter has two edges. An end line sits before the gutter,
    // while a start line lies after it, including distributed alignment.
    let end_line = b.and_then(valid).and_then(|i| {
        // Neither outside line has a gutter. Use its actual position,
        // including overflow of subgrid padding beyond the last track.
        if i == 0 || i == tracks.len() {
            return lines.get(i).copied();
        }
        let start = lines.get(i - 1)?;
        let size = tracks.get(i - 1)?;
        Some(if start_sets_min {
            start + size
        } else {
            start - size
        })
    });
    let mut min_edge = start_edge.min(end_edge);
    let mut max_edge = start_edge.max(end_edge);
    if start_sets_min {
        if let Some(line) = start_line {
            min_edge = line;
        }
        if let Some(line) = end_line {
            max_edge = line;
        }
    } else {
        if let Some(line) = start_line {
            max_edge = line;
        }
        if let Some(line) = end_line {
            min_edge = line;
        }
    }
    (min_edge.min(max_edge), min_edge.max(max_edge))
}

pub(crate) fn abspos_grid_containing_block(
    geometry: &GridGeometry,
    pad: Rect,
    child: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Option<Rect> {
    let cs = style_of(child, styles)?;
    let vertical = geometry.writing_mode != style::WritingMode::HorizontalTb;
    let placement = |columns: bool| {
        let axis = usize::from(!columns);
        let keys = if columns {
            ["grid-column-start", "grid-column-end"]
        } else {
            ["grid-row-start", "grid-row-end"]
        };
        if !keys
            .iter()
            .any(|key| cs.extra_properties.contains_key(*key))
        {
            return if columns { cs.grid_column } else { cs.grid_row };
        }
        named_placement(
            cs,
            columns,
            &geometry.line_names[axis],
            geometry.explicit_tracks[axis] + 1,
        )
    };
    let (left, right) = grid_axis_edges(
        placement(!vertical),
        geometry,
        true,
        pad.x,
        pad.x + pad.width,
        if vertical {
            !geometry.writing_mode.block_reversed()
        } else {
            geometry.direction == style::Direction::Ltr
        },
    );
    let (top, bottom) = grid_axis_edges(
        placement(vertical),
        geometry,
        false,
        pad.y,
        pad.y + pad.height,
        !vertical || !geometry.writing_mode.inline_reversed(geometry.direction),
    );
    Some(Rect {
        x: left,
        y: top,
        width: (right - left).max(0.0),
        height: (bottom - top).max(0.0),
    })
}

/// Definite max-width constrains the intrinsic contribution before the
/// track grows. A percentage maximum needs the final grid area first.
fn item_max_width(child: &LayoutBox, styles: &HashMap<dom::NodeId, style::ComputedStyle>) -> f32 {
    let Some(cs) = style_of(child, styles) else {
        return f32::INFINITY;
    };
    let Some(style::SizeConstraint::Px(limit)) = child.max_width(cs) else {
        return f32::INFINITY;
    };
    let d = &child.dimensions;
    let edges = d.padding.left + d.padding.right + d.border.left + d.border.right;
    if cs.box_sizing == style::BoxSizing::BorderBox {
        limit.max(edges)
    } else {
        limit + edges
    }
}

/// Intrinsic grid and track measurements must use the same border-box floor.
pub(crate) fn item_min_width(
    child: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> f32 {
    match style_of(child, styles).and_then(|s| s.min_width) {
        Some(style::SizeConstraint::Px(_)) => {
            let d = &child.dimensions;
            clamp_width(child, 0., 0., styles)
                + d.padding.left
                + d.padding.right
                + d.border.left
                + d.border.right
        }
        _ => 0.,
    }
}

#[cfg(test)]
mod track_tests {
    use super::resolve_tracks;
    use style::TrackSize::{AutoCapped, Capped, Fr};

    #[test]
    fn zero_advance_dense_item_starts_in_the_first_free_interval() {
        let mut lanes = super::LaneOccupancy::default();
        lanes.reserve(0..1, 0.0..45.0);
        lanes.reserve(0..1, 90.0..150.0);
        assert_eq!(
            lanes.opening(0..1, &[80.], 0., 150., 0., false, true),
            Some((0, 45.))
        );
    }

    #[test]
    fn spanning_outer_size_uses_capacity_before_exceeding_caps() {
        let tracks = [AutoCapped(10.), AutoCapped(30.)];
        let mut bases = [0., 0.];
        super::distribute_capped_minimum(&tracks, &mut bases, 36.);
        assert_eq!(bases, [10., 26.]);
        super::distribute_capped_minimum(&tracks, &mut bases, 48.);
        assert_eq!(bases, [14., 34.]);
    }

    #[test]
    fn overlapping_flex_spans_plan_from_common_intrinsic_bases() {
        use style::TrackSize::{Auto, Fr};
        let mut bases = [0., 50., 0.];
        super::apply_flex_spans(
            &[Fr(1.), Auto, Fr(2.)],
            &mut bases,
            vec![(0..2, 80.), (0..3, 110.)],
        );
        assert_eq!(bases, [30., 50., 40.]);
        let mut bases = [60., 0., 0.];
        super::apply_flex_spans(&[Fr(1.); 3], &mut bases, vec![(0..3, 150.)]);
        assert_eq!(bases, [60., 50., 50.]);
    }

    #[test]
    fn spanning_flex_minimum_reserves_fixed_floors_and_shares_zero_factors() {
        use style::TrackSize::*;
        for (tracks, expected) in [
            ([Fr(1.), Fr(3.)], [25., 75.]),
            ([Fr(0.), Fr(0.)], [50., 50.]),
            ([Fr(0.), MinFr(25., 1.)], [75., 0.]),
            ([MinFr(0., 0.), Auto], [0., 0.]),
        ] {
            let mut bases = [0.; 2];
            super::distribute_flex_minimum(&tracks, &mut bases, 100.);
            assert_eq!(bases, expected);
        }
    }

    #[test]
    fn inherited_area_edges_clip_to_the_shared_range() {
        let mut areas = style::GridAreas::default();
        let columns = style::GridPlacement {
            start: Some(7),
            end: style::GridEnd::Line(10),
            ..Default::default()
        };
        areas
            .placements
            .insert("content".into(), (Default::default(), columns));
        let names = super::inherited_names(&[], Some(&areas), true, 0, 4..8, false);
        assert_eq!(names[2], ["content-start"]);
        assert_eq!(names[4], ["content-end"]);
        for (range, ambiguous) in [(0..4, false), (4..8, true)] {
            assert!(
                super::inherited_names(&[], Some(&areas), true, 0, range, ambiguous)
                    .iter()
                    .all(Vec::is_empty)
            );
        }
    }

    #[test]
    fn spanning_tracks_respect_existing_limits_and_max_content_minima() {
        use style::TrackSize::*;
        for (tracks, baseline, expected) in [
            ([Auto, Auto], [0., 30.], [10., 30.]),
            ([Auto, MaxContent], [0., 0.], [20., 70.]),
            ([MinContent, MaxContentCapped(30.)], [0., 0.], [60., 30.]),
        ] {
            let mut min = baseline;
            let mut max = baseline;
            super::distribute_intrinsic_span(&tracks, &[], &mut min, &mut max, 100., 40., 90.);
            assert_eq!(min, expected);
        }
    }

    #[test]
    fn percentage_bounds_use_the_content_box_before_gutters() {
        use style::{InsetValue::Percent, TrackBound::Length as B, TrackSize::*};
        let tracks = [Pct(50.), MinMax(B(Percent(5.)), B(Percent(10.))), Fr(1.)];
        assert_eq!(
            super::resolve_unmeasured_grid_tracks(&tracks, 200., 10., 3),
            [100., 20., 60.]
        );
        assert_eq!(
            super::resolve_relative_track(
                MinMax(B(style::InsetValue::Length(30.)), B(Percent(6.5))),
                Some(200.)
            ),
            FixedRange(30., 30.)
        );
    }

    #[test]
    fn fractional_minima_reserve_space_before_caps_and_freeze_when_needed() {
        use style::TrackSize::MinFr;
        let tracks = [MinFr(150., 1.), Capped(704.), MinFr(150., 1.)];
        assert_eq!(
            resolve_tracks(&tracks, 1214., 16., &[0.; 3]),
            [239., 704., 239.]
        );
        assert_eq!(
            resolve_tracks(&tracks, 900., 16., &[0.; 3]),
            [150., 568., 150.]
        );
        let tracks = [MinFr(125., 1.), Fr(2.), MinFr(40., 0.)];
        assert_eq!(
            resolve_tracks(&tracks, 310., 0., &[0.; 3]),
            [125., 145., 40.]
        );
        assert_eq!(resolve_tracks(&tracks, 80., 0., &[0.; 3]), [125., 0., 40.]);
    }

    #[test]
    fn fixed_ranges_reserve_their_minimum_before_growing() {
        use style::TrackSize::{FixedRange, Px};
        let tracks = [Fr(1.), Px(190.), FixedRange(500., 762.), Fr(1.)];
        for (available, side, article) in [(1280., 149., 762.), (900., 0., 680.), (600., 0., 500.)]
        {
            assert_eq!(
                resolve_tracks(&tracks, available, 10., &[0.; 4]),
                [side, 190., article, side]
            );
        }
    }

    #[test]
    fn capped_tracks_start_at_their_automatic_minimum() {
        let tracks = [AutoCapped(200.), Capped(200.), Fr(1.)];
        let minima = [80., 0., 0.];
        assert_eq!(resolve_tracks(&tracks, 120., 0., &minima), [100., 20., 0.]);
        assert_eq!(resolve_tracks(&tracks, 60., 0., &minima), [80., 0., 0.]);
    }

    #[test]
    fn smaller_caps_free_space_for_larger_tracks_before_fractional_growth() {
        let tracks = [Capped(300.), Capped(50.), Fr(1.)];
        assert_eq!(
            resolve_tracks(&tracks, 270., 10., &[0.; 3]),
            [200., 50., 0.]
        );
        assert_eq!(
            resolve_tracks(&tracks, 420., 10., &[0.; 3]),
            [300., 50., 50.]
        );
    }
}
