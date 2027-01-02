use crate::*;
use std::collections::HashMap;

// ---------------------------------------------------------------------------------------------
// Flexbox layout
// ---------------------------------------------------------------------------------------------

/// One entry per nested flex container, scoped to this layout_document call.
/// The style map, viewport, and source tree are fixed during the call. Retain
/// only scalar measurements: final placement always lays out the real subtree.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ProbeConstraints {
    dimensions: Dimensions,
    positioned: Rect,
    query_height: f32,
    quirks_table_basis: Option<f32>,
    scrollport: Option<Rect>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct FlexProbe {
    constraints: ProbeConstraints,
    height: f32,
    outer_width: f32,
}

/// Transfer a definite percentage height through a replaced item's aspect
/// ratio before determining its flex base size. Return content-box dimensions.
pub(crate) fn flex_image_size(
    child: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    basis: Option<f32>,
) -> Option<(f32, f32)> {
    let ratio = child.style.auto_image_ratio?;
    let cs = style_of(child, styles)?;
    if cs.width_pct.is_some() || cs.width.is_some() {
        return None;
    }
    let basis = basis?;
    let d = child.dimensions;
    let edges = if cs.box_sizing == style::BoxSizing::BorderBox {
        d.padding.top + d.padding.bottom + d.border.top + d.border.bottom
    } else {
        0.
    };
    let h = clamp_height(
        child,
        (cs.height_pct? * basis + cs.height_pct_offset - edges).max(0.),
        basis,
        styles,
    );
    Some((h * ratio, h))
}

/// A non-wrapping row needs room for all its items on the same line.
/// Block wrappers pass that requirement up to their flex item's auto minimum.
fn row_minimum(
    node: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> f32 {
    let Some(style) = style_of(node, styles) else {
        return 0.;
    };
    if style.contain_width || style.overflow_scrollport {
        return 0.;
    }
    let row = matches!(
        style.display,
        style::Display::Flex | style::Display::InlineFlex
    ) && matches!(
        style.flex_direction,
        style::FlexDirection::Row | style::FlexDirection::RowReverse
    ) && style.flex_wrap == style::FlexWrap::NoWrap;
    let mut width = 0f32;
    let mut count = 0;
    for child in &node.children {
        if is_out_of_flow(child, styles) {
            continue;
        }
        let m = child.dimensions.margin;
        if row {
            if matches!(&child.content, BoxContent::Text(t) if t.trim().is_empty()) {
                continue;
            }
            let contribution = if explicit_width(child, styles).is_some()
                || child.style.white_space == style::WhiteSpace::Nowrap
            {
                intrinsic_width(child, styles, measurer)
            } else {
                // Out-of-flow siblings can leave an atomic inline in an anonymous
                // line box. Its unbreakable width includes padding and icons.
                let mut min = crate::table::cell_min_content_width(child, styles, measurer);
                let d = child.dimensions;
                let edges = d.padding.left + d.padding.right + d.border.left + d.border.right;
                for line in &child.children {
                    let inlines = if matches!(line.content, BoxContent::Anonymous) {
                        line.children.as_slice()
                    } else {
                        std::slice::from_ref(line)
                    };
                    for inline in inlines {
                        if inline.style.white_space == style::WhiteSpace::Nowrap
                            && !is_out_of_flow(inline, styles)
                        {
                            min = min.max(intrinsic_width(inline, styles, measurer) + edges);
                        }
                    }
                }
                min
            };
            if count > 0 {
                width += style.column_gap;
            }
            width += contribution + m.left + m.right;
            count += 1;
        } else if display_of(child, styles) == style::Display::InlineFlex
            && (child.style.white_space == style::WhiteSpace::Nowrap
                || style_of(child, styles)
                    .is_some_and(|cs| cs.get_property("white-space") == "nowrap"))
        {
            // An atomic inline contributes its outer width even when it clips its label.
            width = width.max(intrinsic_width(child, styles, measurer) + m.left + m.right);
        } else if matches!(child.content, BoxContent::Block) {
            // A definite-width block contributes its outer width even when
            // its flex-item wrapper has an automatic width and flex basis.
            if let Some(w) = explicit_width(child, styles) {
                let d = child.dimensions;
                let edges = d.padding.left + d.padding.right + d.border.left + d.border.right;
                let outer = if box_sizing_of(child, styles) == style::BoxSizing::BorderBox {
                    w.max(edges)
                } else {
                    w + edges
                };
                width = width.max(outer + m.left + m.right);
                continue;
            }
            // A nonwrapping block label cannot shrink below its text and
            // horizontal padding, even inside an auto-sized flex item.
            if child.style.white_space == style::WhiteSpace::Nowrap
                && style_of(child, styles).is_some_and(|cs| {
                    !cs.contain_width && !cs.overflow_scrollport && cs.width_pct.is_none()
                })
            {
                width = width.max(intrinsic_width(child, styles, measurer) + m.left + m.right);
                continue;
            }
            let nested = row_minimum(child, styles, measurer);
            if nested > 0. {
                let d = child.dimensions;
                width = width.max(
                    nested
                        + d.padding.left
                        + d.padding.right
                        + d.border.left
                        + d.border.right
                        + m.left
                        + m.right,
                );
            }
        }
    }
    width
}

/// Lay out the flex items of `boxx` (a flex container whose content rect is already positioned
/// and width-sized). Returns the container's content height. Supports row/column (+ reverse),
/// wrap, gap, flex-grow/shrink/basis, justify-content, align-items/align-self.
pub(crate) fn layout_flex(
    boxx: &mut LayoutBox,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> f32 {
    let height = explicit_height(boxx, styles).map(|h| {
        if box_sizing_of(boxx, styles) == style::BoxSizing::BorderBox {
            let d = &boxx.dimensions;
            (h - d.padding.top - d.padding.bottom - d.border.top - d.border.bottom).max(0.0)
        } else {
            h
        }
    });
    layout_flex_with_height(boxx, ctx, styles, measurer, height)
}

pub(crate) fn layout_flex_with_height(
    boxx: &mut LayoutBox,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    definite_height: Option<f32>,
) -> f32 {
    let cs = style_of(boxx, styles).cloned().unwrap_or_default();
    let content = boxx.dimensions.content;
    let is_row = matches!(
        cs.flex_direction,
        style::FlexDirection::Row | style::FlexDirection::RowReverse
    );
    let reverse = matches!(
        cs.flex_direction,
        style::FlexDirection::RowReverse | style::FlexDirection::ColumnReverse
    );
    // The flex main axis is physically horizontal only when the container's writing mode agrees with
    // the flex-direction: a `row` in horizontal-tb, or a `column` in a vertical writing mode. So in a
    // vertical writing mode the axes swap. (`^` since exactly one of the two flips the axis.)
    let vertical_wm = cs.writing_mode != style::WritingMode::HorizontalTb;
    let main_horizontal = is_row ^ vertical_wm;
    let inline_reverse = cs.writing_mode.inline_reversed(cs.used_direction());
    let block_reverse = cs.writing_mode.block_reversed();
    let (start_at_end, cross_reverse) = if is_row {
        (inline_reverse, block_reverse)
    } else {
        (block_reverse, inline_reverse)
    };
    let reverse = reverse ^ start_at_end;
    let (inline_size, block_size) = if vertical_wm {
        (definite_height.unwrap_or_default(), content.width)
    } else {
        (content.width, definite_height.unwrap_or_default())
    };
    let column_gap = cs.column_gap + cs.gap_fractions[1].unwrap_or_default() * inline_size;
    let row_gap = cs.row_gap + cs.gap_fractions[0].unwrap_or_default() * block_size;
    let (main_gap, cross_gap) = if is_row {
        (column_gap, row_gap)
    } else {
        (row_gap, column_gap)
    };

    // The main-axis available size. For row this is content width; for column we use explicit
    // height if set, else a large value (single line) — content drives the height.
    let main_avail = if main_horizontal {
        content.width
    } else {
        definite_height.unwrap_or(f32::INFINITY)
    };
    let cross_container = if main_horizontal {
        definite_height // None → derived from lines
    } else {
        Some(content.width)
    };

    // Collect in-flow item indices (skip out-of-flow), ordered by `order` then source order.
    let mut items: Vec<usize> = boxx
        .children
        .iter()
        .enumerate()
        .filter(|(_, c)| !is_out_of_flow(c, styles))
        .map(|(i, _)| i)
        .collect();
    items.sort_by_key(|&i| order_of(&boxx.children[i], styles));

    // Compute each item's base main size + cross size + flex factors.
    struct Item {
        idx: usize,
        base_main: f32,
        auto_min: f32,
        hyp_main: f32, // outer size after applying min/max constraints
        grow: f32,
        shrink: f32,
        cross: f32,
        // box-edge sums along each axis (margin+border+padding)
        main_edges: f32,
        cross_edges: f32,
        align: style::AlignSelf,
    }
    let mut metas: Vec<Item> = Vec::new();
    for &i in &items {
        if boxx.children[i].style.is_svg {
            let containing = Rect {
                height: definite_height.unwrap_or(0.),
                ..content
            };
            size_replaced_viewport(&mut boxx.children[i], containing, styles);
        }
        let child = &mut boxx.children[i];
        let ccs = style_of(child, styles).cloned().unwrap_or_default();
        resolve_padding(child, &ccs, content.width);
        crate::block::resolve_margin_percentages(child, &ccs, content.width, measurer);
        // Each measurement starts with zero auto margins, even on relayout.
        let mut m = child.dimensions.margin;
        if ccs.margin_auto[3] {
            m.left = 0.;
        }
        if ccs.margin_auto[1] {
            m.right = 0.;
        }
        if ccs.margin_auto[0] {
            m.top = 0.;
        }
        if ccs.margin_auto[2] {
            m.bottom = 0.;
        }
        child.dimensions.margin = m;
        let b = child.dimensions.border;
        let p = child.dimensions.padding;
        let (main_edges, cross_edges) = if main_horizontal {
            (
                m.left + m.right + b.left + b.right + p.left + p.right,
                m.top + m.bottom + b.top + b.bottom + p.top + p.bottom,
            )
        } else {
            (
                m.top + m.bottom + b.top + b.bottom + p.top + p.bottom,
                m.left + m.right + b.left + b.right + p.left + p.right,
            )
        };
        // Both axes resolve an item's width against the flex container's content box.
        // Defer intrinsic measurement when a definite flex basis already supplies the width.
        let image_size = if main_horizontal {
            flex_image_size(child, styles, definite_height)
        } else {
            None
        };
        // The wrapped block extent of an orthogonal grid item contributes
        // to both the flex basis and the automatic main-axis minimum.
        let grid_min = if main_horizontal
            && matches!(
                ccs.display,
                style::Display::Grid | style::Display::InlineGrid
            ) {
            crate::grid::orthogonal_grid_minimum(child, &ccs, ctx, styles, measurer)
        } else {
            None
        };
        let content_width = || {
            if let Some((w, _)) = image_size {
                return w;
            }
            let edges = p.left + p.right + b.left + b.right;
            match resolved_width(child, styles, content.width) {
                Some(w) if ccs.box_sizing == style::BoxSizing::BorderBox => (w - edges).max(0.0),
                Some(w) => w,
                None if !main_horizontal && ccs.width_min_content => {
                    (crate::table::cell_min_content_width(child, styles, measurer) - edges).max(0.)
                }
                None => {
                    let preferred = (intrinsic_width(child, styles, measurer) - edges)
                        .max(grid_min.unwrap_or(0.));
                    let available = (content.width - cross_edges).max(0.);
                    if !main_horizontal && !ccs.width_max_content && preferred > available {
                        // Non-stretched column items with auto width use fit-content.
                        // Leave room for the margins and preserve unbreakable text.
                        let min = crate::table::cell_min_content_width(child, styles, measurer);
                        available.max(min - edges).min(preferred)
                    } else {
                        preferred
                    }
                }
            }
        };
        // Base main size (content-box): flex-basis (px, then percentage of the container main size),
        // else explicit main size, else intrinsic.
        let basis = ccs.flex_basis.or_else(|| {
            if main_avail.is_finite()
                && (style::math::has_exponential(&ccs.flex_basis_css)
                    || style::math::has_inverse_trig(&ccs.flex_basis_css))
            {
                style::math::Metrics::current(ccs.font_size)
                    .length(&ccs.flex_basis_css, Some(main_avail))
                    .map(|v| v.max(0.))
            } else {
                None
            }
        });
        let base_content = if let Some(fb) = basis {
            fb
        } else if let Some(pct) = ccs.flex_basis_pct.filter(|_| main_avail.is_finite()) {
            (main_avail * pct - main_edges).max(0.0)
        } else if main_horizontal {
            if let Some((ratio, height)) = ccs
                .aspect_ratio
                .zip(ccs.height)
                .filter(|_| resolved_width(child, styles, content.width).is_none())
            {
                let edges = if ccs.box_sizing == style::BoxSizing::BorderBox {
                    main_edges
                } else {
                    0.
                };
                (height * ratio - edges).max(0.)
            } else {
                content_width()
            }
        } else {
            ccs.height
                .or_else(|| {
                    ccs.height_pct
                        .zip(definite_height)
                        .map(|(pct, h)| (pct * h + ccs.height_pct_offset).max(0.))
                })
                .unwrap_or_else(|| intrinsic_cross_height(child, styles, measurer))
        };
        // Cross base size (content-box) for the item.
        let cross_content = if let Some((_, h)) = image_size {
            h
        } else if main_horizontal {
            ccs.height
                .unwrap_or_else(|| intrinsic_cross_height(child, styles, measurer))
        } else if matches!(cs.flex_wrap, style::FlexWrap::NoWrap)
            && matches!(
                match ccs.align_self {
                    style::AlignSelf::Auto => align_items_to_self(cs.align_items),
                    other => other,
                },
                style::AlignSelf::Stretch
            )
            && !ccs.margin_auto[1]
            && !ccs.margin_auto[3]
            && !ccs.width_min_content
            && resolved_width(child, styles, content.width).is_none()
        {
            // A single column stretches auto-width items to the container.
            // Measure wrapping at that width so the next item clears the text.
            (content.width - cross_edges).max(0.)
        } else {
            content_width()
        };
        // Transfer a definite column item width to its auto flex basis
        // before measuring descendants (which may themselves be 100% tall).
        let ratio_height = if !main_horizontal
            && ccs.aspect_ratio.is_some()
            && ccs.height.is_none()
            && ccs.height_pct.zip(definite_height).is_none()
            && basis.is_none()
            && ccs
                .flex_basis_pct
                .filter(|_| main_avail.is_finite())
                .is_none()
            && resolved_width(child, styles, content.width).is_some()
        {
            ratio_content_height(
                &ccs,
                clamp_width(child, cross_content, content.width, styles),
                p.left + p.right + b.left + b.right,
                p.top + p.bottom + b.top + b.bottom,
            )
        } else {
            None
        };
        // A scrollable column item is constrained to its allocated height
        // in the final pass. For an auto basis measure the content first,
        // so shrink distributes the overflow instead of sizing it to padding.
        let base_content = if let Some(height) = ratio_height {
            height
        } else if !main_horizontal
            && main_avail.is_finite()
            && ccs.overflow_scrollport
            && basis.is_none()
            && ccs.flex_basis_pct.is_none()
            && ccs.height.is_none()
            && ccs.height_pct.is_none()
            && matches!(child.content, BoxContent::Block)
        {
            let mut probe = child.clone();
            probe.dimensions.content.width = cross_content;
            probe.dimensions.content.height = 0.;
            let probe_ctx = Ctx {
                measuring_flex: true,
                ..ctx
            };
            grow_stack(|| layout_flex_item_contents(&mut probe, probe_ctx, styles, measurer))
        } else {
            base_content
        };
        let base_main = if !main_horizontal && basis.is_none() && ccs.flex_basis_pct.is_none() {
            flex_outer_height(
                child,
                styles,
                base_content + main_edges,
                definite_height,
                true,
            )
        } else {
            base_content + main_edges
        };
        let auto_min = if main_horizontal
            && ccs.min_width.is_none()
            && ccs.width_pct.is_none()
            && !ccs.contain_width
            && !ccs.overflow_scrollport
            && ((matches!(child.content, BoxContent::Image(_)) && ccs.width.is_some())
                || (child.style.white_space == style::WhiteSpace::Nowrap
                    && ccs.width.is_none()
                    && (crate::intrinsic::is_flex_row(&ccs)
                        && ccs.flex_wrap == style::FlexWrap::NoWrap
                        || (base_content == 0.
                            && child
                                .children
                                .iter()
                                .all(|c| matches!(c.content, BoxContent::Text(_)))))))
        {
            // In a single unbreakable run, even a zero flex basis leaves the
            // text's automatic minimum intact. Clipping with overflow:hidden
            // or opting into min-width:0 still permits a label to shrink.
            content_width()
        } else if main_horizontal
            && ccs.min_width.is_none()
            && ccs.width.is_some()
            && (basis.is_some()
                || ccs.flex_basis_pct.is_some()
                || (matches!(
                    ccs.display,
                    style::Display::Flex | style::Display::InlineFlex
                ) && matches!(
                    ccs.flex_direction,
                    style::FlexDirection::Row | style::FlexDirection::RowReverse
                ) && ccs.flex_wrap == style::FlexWrap::NoWrap))
        {
            // A definite flex basis can be smaller than an in-flow child's
            // outer width. The specified width caps the automatic minimum.
            row_minimum(child, styles, measurer).min(content_width())
        } else if main_horizontal
            && ccs.min_width.is_none()
            && (ccs.display == style::Display::Block
                || basis.is_some()
                || ccs.flex_basis_pct.is_some()
                || (matches!(
                    ccs.display,
                    style::Display::Flex | style::Display::InlineFlex
                ) && matches!(
                    ccs.flex_direction,
                    style::FlexDirection::Column | style::FlexDirection::ColumnReverse
                )))
            && ccs.width.is_none()
            && ccs.width_pct.is_none()
        {
            let minimum = row_minimum(child, styles, measurer);
            if ((cs.flex_wrap != style::FlexWrap::NoWrap && base_content == 0.)
                || (child.input_size.is_none()
                    && !child.children.is_empty()
                    && child
                        .children
                        .iter()
                        .all(|c| matches!(c.content, BoxContent::Text(_)))
                    && ccs.writing_mode == style::WritingMode::HorizontalTb))
                && !ccs.contain_width
                && !ccs.overflow_scrollport
            {
                // The longest unbreakable run supplies the automatic
                // minimum even on a single flex line. An explicit zero
                // minimum or scrollable overflow still permits shrinking.
                let edges = p.left + p.right + b.left + b.right;
                minimum.max(crate::table::cell_min_content_width(child, styles, measurer) - edges)
            } else {
                minimum
            }
        } else {
            0.
        };
        let auto_min = if ccs.min_width.is_none() && !ccs.overflow_scrollport {
            auto_min.max(grid_min.unwrap_or_default())
        } else {
            auto_min
        };
        metas.push(Item {
            auto_min,
            idx: i,
            base_main,
            hyp_main: if main_horizontal {
                clamp_width(child, base_content.max(auto_min), content.width, styles) + main_edges
            } else {
                base_main
            },
            grow: ccs.flex_grow,
            // A replaced column item with an auto basis transferred from its
            // definite width is already at its automatic minimum. Freeze it
            // before sharing the deficit. An explicit minimum or scrollable
            // overflow releases that intrinsic floor.
            shrink: if ratio_height.is_some()
                && matches!(child.content, BoxContent::Image(_))
                && ccs.min_height.is_none()
                && !ccs.overflow_scrollport
            {
                0.
            } else {
                ccs.flex_shrink
            },
            // Measure descendants at the width they will have after alignment.
            cross: if main_horizontal {
                cross_content
            } else {
                clamp_width(child, cross_content, content.width, styles)
            } + cross_edges,
            main_edges,
            cross_edges,
            align: ccs.align_self,
        });
    }

    // Break into flex lines (wrap if enabled and overflow).
    let wrap = !matches!(cs.flex_wrap, style::FlexWrap::NoWrap);
    let mut lines: Vec<Vec<usize>> = Vec::new(); // indices into `metas`
    if wrap && main_avail.is_finite() {
        let mut line: Vec<usize> = Vec::new();
        let mut used = 0.0f32;
        // Complementary percentages can round up by one f32 step when summed.
        let tolerance = main_avail.abs() * f32::EPSILON;
        for (mi, m) in metas.iter().enumerate() {
            let add = if line.is_empty() {
                m.hyp_main
            } else {
                main_gap + m.hyp_main
            };
            if !line.is_empty() && used + add - main_avail > tolerance {
                lines.push(std::mem::take(&mut line));
                used = m.hyp_main;
                line.push(mi);
            } else {
                used += add;
                line.push(mi);
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
    } else {
        lines.push((0..metas.len()).collect());
    }

    // Resolve each line: distribute free space, position along main & cross axes.
    let mut cross_cursor = if main_horizontal {
        content.y
    } else {
        content.x
    };
    // Reverse cross-start after line breaking, preserving the main-axis
    // order within each line. Auto-height rows have no known bottom yet,
    // so place their last line first from the physical top instead.
    let wrap_reverse = (cs.flex_wrap == style::FlexWrap::WrapReverse) ^ cross_reverse;
    let from_end = wrap_reverse && cross_container.is_some();
    if wrap_reverse {
        if let Some(extent) = cross_container {
            cross_cursor += extent;
        } else {
            lines.reverse();
        }
    }
    let mut line_cross_sizes: Vec<f32> = Vec::new();
    // First pass to know total cross used (for container sizing); we position as we go.
    let main_start = if main_horizontal {
        content.x
    } else {
        content.y
    };

    // Determine final main container size for positioning.
    let main_box = if main_avail.is_finite() {
        main_avail
    } else {
        // single line, shrink-to-fit: sum of bases + gaps
        let sum: f32 = metas.iter().map(|m| m.hyp_main).sum::<f32>()
            + main_gap * (metas.len().saturating_sub(1) as f32);
        sum
    };

    for line in &lines {
        // Total base main size on this line.
        let n = line.len();
        let total_base: f32 = line.iter().map(|&mi| metas[mi].hyp_main).sum();
        let total_gap = main_gap * (n.saturating_sub(1) as f32);
        let free = main_box - total_base - total_gap;

        // Distribute free space: grow if positive, shrink if negative.
        let mut sizes: Vec<f32> = line.iter().map(|&mi| metas[mi].hyp_main).collect();
        if main_horizontal {
            // CSS Flexbox §9.7: determine the direction from hypothetical
            // widths, but distribute from the unclamped flex bases. Freeze
            // only the items responsible for the net min/max violation.
            let growing = free > 0.;
            let mut active = Vec::new();
            for (k, &mi) in line.iter().enumerate() {
                let item = &metas[mi];
                let factor = if growing { item.grow } else { item.shrink };
                if factor <= 0.
                    || (growing && item.base_main > item.hyp_main)
                    || (!growing && item.base_main < item.hyp_main)
                {
                    continue;
                }
                let weight = if growing {
                    factor
                } else {
                    factor * (item.base_main - item.main_edges).max(0.)
                };
                sizes[k] = item.base_main;
                active.push((k, weight, 0f32));
            }
            let initial_free = main_box - total_gap - sizes.iter().sum::<f32>();
            while !active.is_empty() {
                let mut available = main_box - total_gap - sizes.iter().sum::<f32>();
                // Partial flex factors distribute at most that fraction of the
                // original free space, before weighting shrink by the bases.
                let sum = active
                    .iter()
                    .map(|&(k, _, _)| {
                        let item = &metas[line[k]];
                        if growing {
                            item.grow
                        } else {
                            item.shrink
                        }
                    })
                    .sum::<f32>();
                if sum < 1. && (initial_free * sum).abs() < available.abs() {
                    available = initial_free * sum;
                }
                let total = active.iter().map(|x| x.1).sum::<f32>();
                let mut violation = 0.;
                for (k, weight, delta) in &mut active {
                    let item = &metas[line[*k]];
                    let share = if total > 0. {
                        available * (*weight / total)
                    } else {
                        0.
                    };
                    let target = item.base_main + share;
                    let bounded = clamp_width(
                        &boxx.children[item.idx],
                        (target - item.main_edges).max(item.auto_min),
                        content.width,
                        styles,
                    ) + item.main_edges;
                    *delta = bounded - target;
                    violation += *delta;
                    sizes[*k] = bounded;
                }
                if violation.abs() < 0.0001 {
                    break;
                }
                let previous = active.len();
                active.retain(|&(_, _, delta)| {
                    if violation > 0. {
                        delta <= 0.
                    } else {
                        delta >= 0.
                    }
                });
                if active.len() == previous {
                    break;
                }
                for &(k, _, _) in &active {
                    sizes[k] = metas[line[k]].base_main;
                }
            }
        } else if free < 0.0 {
            // Shrink is weighted by each item's *scaled* shrink factor (flex-shrink × base size), per
            // CSS Flexbox §9.7: a larger item gives up proportionally more space. Distributing the
            // deficit by raw flex-shrink alone over-shrinks small items to zero and leaves large ones
            // overflowing (e.g. Wikipedia's 55%/45% columns).
            let free = free * line.iter().map(|&mi| metas[mi].shrink).sum::<f32>().min(1.);
            let total_scaled: f32 = line
                .iter()
                .map(|&mi| metas[mi].shrink * metas[mi].hyp_main)
                .sum();
            if total_scaled > 0.0 {
                for (k, &mi) in line.iter().enumerate() {
                    let scaled = metas[mi].shrink * metas[mi].hyp_main;
                    sizes[k] += free * (scaled / total_scaled);
                    if sizes[k] < 0.0 {
                        sizes[k] = 0.0;
                    }
                }
            }
        }

        // Order items along main axis (reverse handled by iterating in reverse).
        let order_iter: Vec<usize> = if reverse {
            line.iter().rev().cloned().collect()
        } else {
            line.to_vec()
        };
        // sizes are indexed by position in `line`; build a lookup.
        let size_of = |mi: usize| -> f32 {
            let k = line.iter().position(|&x| x == mi).unwrap();
            sizes[k]
        };

        // ---- Pass A: lay out each item's contents at its constrained main size so we learn the
        // height (row) / extent each item actually occupies. The intrinsic estimate in `metas`
        // is only a single line of text; wrapped content can be taller, and a nested
        // flex/grid/block child can be much taller. We use the real laid-out height to size the
        // line cross extent (row) and so the next item / line clears it. Without this, a flex
        // item that reported one line but wrapped to three would let the following sibling sit on
        // top of it (the observed vertical overlap).
        let mut actual_cross: Vec<f32> = vec![0.0; metas.len()]; // per-meta, item margin-box cross
        let mut extents: Vec<f32> = vec![0.0; metas.len()]; // per-meta, used main extent
                                                            // For `align-*: [first|last] baseline`: each participating item's baseline as an offset from
                                                            // its cross-start margin edge. Only well-defined for a (horizontal) row container — see below.
        let mut item_baseline: Vec<Option<f32>> = vec![None; metas.len()];
        for &mi in line {
            let item_main = size_of(mi);
            let meta = &metas[mi];
            let child = &boxx.children[meta.idx];
            let resolved = match meta.align {
                style::AlignSelf::Auto => align_items_to_self(cs.align_items),
                other => other,
            };
            let baseline = main_horizontal
                && matches!(
                    resolved,
                    style::AlignSelf::Baseline | style::AlignSelf::LastBaseline
                );
            // The final pass lays out the real children. Do not clone and
            // lay out an entire subtree here if neither axis needs its
            // intrinsic size. Baselines still need actual line fragments.
            let fixed_main = main_horizontal
                || explicit_height(child, styles).is_some()
                || style_of(child, styles).is_some_and(|s| {
                    (definite_height.is_some() && s.height_pct.is_some())
                        || ((main_avail.is_finite() || s.flex_basis.is_some())
                            && scrollable_axis(s, "overflow-y"))
                });
            let has_explicit_cross = if main_horizontal {
                explicit_height(child, styles).is_some()
                    || flex_image_size(child, styles, definite_height).is_some()
            } else {
                resolved_width(child, styles, content.width).is_some()
                    || style_of(child, styles).is_some_and(|s| s.width_min_content)
            };
            let stretches_to_line = !wrap
                && cross_container.is_some()
                && resolved == style::AlignSelf::Stretch
                && !style_of(child, styles).is_some_and(|s| {
                    if main_horizontal {
                        s.margin_auto[0] || s.margin_auto[2]
                    } else {
                        s.margin_auto[1] || s.margin_auto[3]
                    }
                });
            let measured = (baseline || !fixed_main || !(has_explicit_cross || stretches_to_line))
                .then(|| {
                    let mut dimensions = child.dimensions;
                    let main = (item_main - meta.main_edges).max(0.);
                    let cross = (meta.cross - meta.cross_edges).max(0.);
                    // An estimated line height is not a definite percentage basis. Let
                    // auto-height row items measure their in-flow children before stretch.
                    let cross = if main_horizontal
                        && explicit_height(child, styles).is_none()
                        && matches!(child.content, BoxContent::Block)
                    {
                        0.
                    } else {
                        cross
                    };
                    (dimensions.content.width, dimensions.content.height) = if main_horizontal {
                        (main, cross)
                    } else {
                        (cross, main)
                    };
                    // A row item’s estimated line height is not a definite percentage basis.
                    // Measure auto-height blocks from their contents before stretching them
                    // to the final line height, when percentage descendants can resolve.
                    if main_horizontal
                        && matches!(child.content, BoxContent::Block)
                        && explicit_height(child, styles).is_none()
                    {
                        dimensions.content.height = 0.;
                    }
                    // A baseline needs the actual fragments. Anonymous boxes and
                    // generated inline content do not have a unique element key.
                    let key = child.node.filter(|_| {
                        !baseline
                            && matches!(child.content, BoxContent::Block)
                            && matches!(
                                display_of(child, styles),
                                style::Display::Flex | style::Display::InlineFlex
                            )
                    });
                    let constraints = ProbeConstraints {
                        dimensions,
                        positioned: ctx.positioned,
                        query_height: ctx.query_height,
                        quirks_table_basis: ctx.quirks_table_basis,
                        scrollport: ctx.scrollport,
                    };
                    let cached = key
                        .and_then(|id| ctx.flex_probes.borrow().get(&id).copied())
                        .filter(|entry| entry.constraints == constraints);
                    cached.unwrap_or_else(|| {
                        let mut probe = child.clone();
                        probe.dimensions = dimensions;
                        // Baseline probes walk laid-out descendants, even inside another measurement.
                        let probe_ctx = Ctx {
                            measuring_flex: !baseline,
                            ..ctx
                        };
                        let height =
                            layout_flex_item_contents(&mut probe, probe_ctx, styles, measurer);
                        if baseline {
                            let last = resolved == style::AlignSelf::LastBaseline;
                            item_baseline[mi] = Some(flex_item_baseline(
                                &probe,
                                last,
                                vertical_wm,
                                styles,
                                &text_baseline,
                            ));
                        }
                        let result = FlexProbe {
                            constraints,
                            height,
                            outer_width: probe.dimensions.margin_box().width,
                        };
                        if let Some(id) = key {
                            ctx.flex_probes.borrow_mut().insert(id, result);
                        }
                        result
                    })
                });
            extents[mi] = if main_horizontal {
                item_main
            } else {
                let outer = if fixed_main {
                    item_main
                } else {
                    let laid_main = measured.unwrap().height + meta.main_edges;
                    laid_main.max(item_main)
                };
                flex_outer_height(child, styles, outer, definite_height, false)
            };

            // The item's cross-axis margin-box extent: explicit cross size if set, else the
            // greater of the single-line estimate and what the contents actually needed.
            // An indefinite percentage height behaves as auto. Transfer the
            // final flexed width, not the source bitmap's pixel dimensions.
            let image_ratio = child.style.auto_image_ratio.filter(|_| {
                main_horizontal
                    && style_of(child, styles).is_some_and(|s| {
                        s.width_pct.is_some()
                            && s.height.is_none()
                            && (s.height_pct.is_none() || definite_height.is_none())
                    })
            });
            // A row item's preferred aspect ratio transfers its final flexed
            // width to the automatic cross size, before alignment and stretch.
            let ratio_height = if main_horizontal
                && !has_explicit_cross
                && !stretches_to_line
                && matches!(child.content, BoxContent::Block)
            {
                style_of(child, styles).and_then(|cs| {
                    let d = child.dimensions;
                    ratio_content_height(
                        cs,
                        (item_main - meta.main_edges).max(0.),
                        d.padding.left + d.padding.right + d.border.left + d.border.right,
                        d.padding.top + d.padding.bottom + d.border.top + d.border.bottom,
                    )
                })
            } else {
                None
            };
            let cross_extent = if let Some(ratio) = image_ratio {
                (item_main - meta.main_edges).max(0.) / ratio + meta.cross_edges
            } else if let Some(height) = ratio_height {
                height.max(measured.unwrap().height) + meta.cross_edges
            } else if has_explicit_cross || stretches_to_line {
                meta.cross
            } else if main_horizontal {
                (measured.unwrap().height + meta.cross_edges).max(meta.cross)
            } else {
                // Vertical container: cross is the width. The intrinsic estimate (`meta.cross`) misses
                // inline-block / atomic content (`intrinsic_width` only counts text + block children),
                // so fall back to the actually laid-out margin-box width.
                measured.unwrap().outer_width.max(meta.cross)
            };
            actual_cross[mi] = if main_horizontal {
                row_cross_size(child, styles, cross_extent, definite_height)
            } else {
                clamp_width(
                    child,
                    (cross_extent - meta.cross_edges).max(0.),
                    content.width,
                    styles,
                ) + meta.cross_edges
            };
        }

        // The line's reference baseline = the largest item baseline; baseline-aligned items then
        // shift so their baselines coincide there.
        let ref_baseline: Option<f32> = item_baseline
            .iter()
            .filter_map(|b| *b)
            .fold(None, |acc, b| Some(acc.map_or(b, |a: f32| a.max(b))));

        // Cross size of this line = max actual item cross size, but if the container has an
        // explicit cross size and this is a single line, the line fills the container's cross
        // extent (so alignment / stretch are measured against the container box).
        // The item with the deepest baseline need not have the largest
        // descent. Reserve room for both sides of the shared baseline.
        let content_cross = line
            .iter()
            .map(|&mi| {
                let shift = match (ref_baseline, item_baseline[mi]) {
                    (Some(reference), Some(offset)) => reference - offset,
                    _ => 0.,
                };
                actual_cross[mi] + shift
            })
            .fold(0.0, f32::max);
        let line_cross: f32 = match cross_container {
            Some(c) if !wrap => c,
            Some(c) if lines.len() == 1 => c.max(content_cross),
            // A single auto-height row still obeys its container's cross-size
            // limits before aligning children. Its height remains indefinite for
            // percentage sizing. The flex helper operates on margin boxes.
            None if !wrap && (cs.min_height.is_some() || cs.max_height.is_some()) => {
                let d = &boxx.dimensions;
                let edges = d.margin.top
                    + d.margin.bottom
                    + d.padding.top
                    + d.padding.bottom
                    + d.border.top
                    + d.border.bottom;
                flex_outer_height(boxx, styles, content_cross + edges, None, false) - edges
            }
            _ => content_cross,
        };

        if from_end {
            cross_cursor -= line_cross;
        }

        // Column bases only estimate wrapped content. Distribute the remaining
        // height after measuring it, or a spacer can push the footer offscreen.
        if !main_horizontal && (main_avail.is_finite() || cs.min_height.is_some()) {
            let total_grow: f32 = line.iter().map(|&mi| metas[mi].grow).sum();
            let used = total_gap + line.iter().map(|&mi| extents[mi]).sum::<f32>();
            // An auto column can grow its children into a minimum without
            // treating the minimum as a cap on intrinsic content.
            let remaining = if main_avail.is_finite() {
                main_box - used
            } else {
                (clamp_height(boxx, used, 0., styles) - used).max(0.)
            };
            if remaining < 0. {
                // An auto-sized sibling may have grown to its content minimum
                // during measurement. Scrollports can absorb the extra deficit.
                // Freeze each at its minimum before sharing the rest.
                let mut candidates = Vec::new();
                for &mi in line {
                    let meta = &metas[mi];
                    let child = &boxx.children[meta.idx];
                    let weight = meta.shrink * (meta.base_main - meta.main_edges).max(0.);
                    if weight > 0. && child.style.clips_overflow {
                        let min = flex_outer_height(
                            child,
                            styles,
                            meta.main_edges,
                            definite_height,
                            false,
                        );
                        if extents[mi] > min {
                            candidates.push((mi, weight, min));
                        }
                    }
                }
                let mut deficit = -remaining;
                while !candidates.is_empty() && deficit > 0. {
                    let total: f32 = candidates.iter().map(|&(_, weight, _)| weight).sum();
                    let share = deficit / total;
                    let count = candidates.len();
                    candidates.retain(|&(mi, weight, min)| {
                        let target = extents[mi] - share * weight;
                        if target <= min {
                            deficit -= extents[mi] - min;
                            extents[mi] = min;
                            false
                        } else {
                            true
                        }
                    });
                    if count == candidates.len() {
                        for &(mi, weight, _) in &candidates {
                            extents[mi] -= share * weight;
                        }
                        break;
                    }
                }
            } else if (free > 0. || !main_avail.is_finite()) && total_grow > 0. && remaining > 0. {
                for &mi in line {
                    let meta = &metas[mi];
                    let grown = extents[mi] + remaining * meta.grow / total_grow.max(1.);
                    extents[mi] = flex_outer_height(
                        &boxx.children[meta.idx],
                        styles,
                        grown,
                        definite_height,
                        false,
                    );
                }
            }
        }

        let used_main: f32 = line.iter().map(|&mi| extents[mi]).sum::<f32>() + total_gap;
        // Positional alignment can shift overflowing content before the start edge.
        // Distributed alignment must not turn a deficit into negative gaps.
        // An auto-height column grows with its contents. Its minimum may
        // still leave space to align the measured items, without becoming
        // a definite height for percentage-sized descendants.
        let free_space = if main_avail.is_finite() {
            main_box - used_main
        } else if cs.min_height.is_some() {
            (clamp_height(boxx, used_main, 0., styles) - used_main).max(0.)
        } else {
            0.
        };
        // Positive main-axis space goes to auto margins before justify-content.
        // Distribute per line, after flex growth and shrinkage have settled.
        let (start, end) = if main_horizontal { (3, 1) } else { (0, 2) };
        let auto_count = line
            .iter()
            .filter_map(|&mi| style_of(&boxx.children[metas[mi].idx], styles))
            .map(|s| usize::from(s.margin_auto[start]) + usize::from(s.margin_auto[end]))
            .sum::<usize>();
        let (free_space, share) = if auto_count > 0 && free_space > 0. {
            (0., free_space / auto_count as f32)
        } else {
            (free_space, 0.)
        };
        let leftover = free_space.max(0.0);

        // justify-content: leading offset + spacing between items.
        let (mut pos, between_extra) = match cs.justify_content {
            style::JustifyContent::FlexStart => (0.0, 0.0),
            style::JustifyContent::FlexEnd => (free_space, 0.0),
            style::JustifyContent::Center => (free_space / 2.0, 0.0),
            style::JustifyContent::SpaceBetween => {
                if n > 1 {
                    (0.0, leftover / (n - 1) as f32)
                } else {
                    (0.0, 0.0)
                }
            }
            style::JustifyContent::SpaceAround => {
                let each = if n > 0 { leftover / n as f32 } else { 0.0 };
                (each / 2.0, each)
            }
            style::JustifyContent::SpaceEvenly => {
                let each = leftover / (n + 1) as f32;
                (each, each)
            }
        };

        // Items are traversed in physical order. Resolve the leading space
        // from the same edge, including the fallback for distributed alignment.
        let keyword = cs.justify_content_css.split_ascii_whitespace().next_back();
        let at_end = match keyword {
            Some("start") => start_at_end,
            Some("end") => !start_at_end,
            Some("left") if main_horizontal => false,
            Some("right") if main_horizontal => true,
            _ => match cs.justify_content {
                style::JustifyContent::FlexStart => reverse,
                style::JustifyContent::FlexEnd => !reverse,
                style::JustifyContent::SpaceBetween if n <= 1 || free_space < 0. => reverse,
                _ => false,
            },
        };
        if free_space < 0. && cs.justify_content_css.starts_with("safe ") {
            pos = if start_at_end { free_space } else { 0. };
        } else if at_end {
            pos = free_space;
        } else if matches!(cs.justify_content, style::JustifyContent::FlexEnd)
            || matches!(keyword, Some("start" | "end" | "left" | "right"))
        {
            pos = 0.;
        }

        // ---- Pass B: position each item now that the line cross size is known. For column flex
        // the per-item main extent grows to the laid-out height too, so items stack without
        // overlap; track the running main `pos` from the actual sizes.
        let mut col_pos = pos; // running main position for column (uses actual main extents)
        for &mi in &order_iter {
            let item_main = size_of(mi);
            let meta = &metas[mi];
            // Cross placement within the line.
            let align = match meta.align {
                style::AlignSelf::Auto => align_items_to_self(cs.align_items),
                other => other,
            };
            // Cross-axis auto margins absorb free space before alignment. A
            // definite width also prevents stretching in a column.
            let child = &boxx.children[meta.idx];
            let auto_inline = !main_horizontal
                && style_of(child, styles).is_some_and(|s| s.margin_auto[1] || s.margin_auto[3]);
            let auto_vertical = main_horizontal
                && style_of(child, styles).is_some_and(|s| s.margin_auto[0] || s.margin_auto[2]);
            let align = if auto_inline
                || auto_vertical
                || (!main_horizontal
                    && align == style::AlignSelf::Stretch
                    && (resolved_width(child, styles, content.width).is_some()
                        || style_of(child, styles).is_some_and(|s| s.width_min_content)))
            {
                style::AlignSelf::FlexStart
            } else {
                align
            };
            let this_cross = actual_cross[mi];
            let item_cross_outer = match align {
                style::AlignSelf::Stretch
                    if main_horizontal
                        && flex_image_size(child, styles, definite_height).is_some() =>
                {
                    this_cross
                }
                style::AlignSelf::Stretch if main_horizontal => row_cross_size(
                    &boxx.children[meta.idx],
                    styles,
                    line_cross,
                    definite_height,
                ),
                style::AlignSelf::Stretch => {
                    clamp_width(
                        child,
                        (line_cross - meta.cross_edges).max(0.),
                        content.width,
                        styles,
                    ) + meta.cross_edges
                }
                _ => this_cross,
            };
            let cross_off = match align {
                style::AlignSelf::FlexStart
                | style::AlignSelf::Stretch
                | style::AlignSelf::Auto => 0.0,
                style::AlignSelf::FlexEnd => line_cross - this_cross,
                style::AlignSelf::Center => (line_cross - this_cross) / 2.0,
                // Baseline: shift the item down so its baseline meets the line's reference baseline.
                // Falls back to start when this item has no cross-axis baseline (e.g. a column
                // container — see Pass A, where `item_baseline` stays `None`).
                style::AlignSelf::Baseline | style::AlignSelf::LastBaseline => {
                    match (ref_baseline, item_baseline[mi]) {
                        (Some(r), Some(b)) => (r - b).max(0.0),
                        _ => 0.0,
                    }
                }
            };
            let cross_off = if !auto_inline
                && !auto_vertical
                && wrap_reverse
                && matches!(
                    align,
                    style::AlignSelf::FlexStart
                        | style::AlignSelf::FlexEnd
                        | style::AlignSelf::Auto
                ) {
                line_cross - this_cross - cross_off
            } else {
                cross_off
            };

            let main_extent = extents[mi];
            // Compute the child's margin-box origin in (main, cross) then map to (x, y).
            let cur_main = if main_horizontal { pos } else { col_pos };
            let main_origin = main_start + cur_main;
            let cross_origin = cross_cursor + cross_off;

            // Place the child. content size along main = item_main - main_edges; along cross =
            // item_cross_outer - cross_edges.
            let child = &mut boxx.children[meta.idx];
            if auto_inline {
                resolve_block_margins(
                    child,
                    styles,
                    line_cross,
                    (item_cross_outer - meta.cross_edges).max(0.0),
                    true,
                );
            }
            if auto_vertical {
                let auto = style_of(child, styles).unwrap().margin_auto;
                let share = (line_cross - item_cross_outer).max(0.)
                    / (usize::from(auto[0]) + usize::from(auto[2])) as f32;
                let m = &mut child.dimensions.margin;
                if auto[0] {
                    m.top = share;
                }
                if auto[2] {
                    m.bottom = share;
                }
                child.used_margins = Some([m.top, m.right, m.bottom, m.left]);
            }
            let mut auto_space = 0.;
            if auto_count > 0 {
                if let Some(s) = style_of(child, styles) {
                    let m = &mut child.dimensions.margin;
                    let (before, after) = if main_horizontal {
                        (&mut m.left, &mut m.right)
                    } else {
                        (&mut m.top, &mut m.bottom)
                    };
                    if s.margin_auto[start] {
                        *before = share;
                        auto_space += share;
                    }
                    if s.margin_auto[end] {
                        *after = share;
                        auto_space += share;
                    }
                    if s.margin_auto[start] || s.margin_auto[end] {
                        child.used_margins = Some([m.top, m.right, m.bottom, m.left]);
                    }
                }
            }
            let m = child.dimensions.margin;
            let b = child.dimensions.border;
            let p = child.dimensions.padding;
            let content_main = (item_main - meta.main_edges).max(0.0);
            let content_cross = (item_cross_outer - meta.cross_edges).max(0.0);

            let (cx, cy, cw, ch) = if main_horizontal {
                (
                    main_origin + m.left + b.left + p.left,
                    cross_origin + m.top + b.top + p.top,
                    content_main,
                    content_cross,
                )
            } else {
                (
                    cross_origin + m.left + b.left + p.left,
                    main_origin + m.top + b.top + p.top,
                    content_cross,
                    (main_extent - meta.main_edges).max(0.0),
                )
            };
            child.dimensions.content = Rect {
                x: cx,
                y: cy,
                width: cw,
                height: ch,
            };

            // Re-lay out contents at the final position so descendant boxes are correctly placed.
            // A definite flex main size, or stretch into a definite cross size, becomes the
            // nested flex container's available height. Do not replace it with intrinsic content.
            let child_height = if (main_horizontal
                && (explicit_height(child, styles).is_some()
                    || (definite_height.is_some()
                        && style_of(child, styles).is_some_and(|s| s.height_pct.is_some()))))
                || (!main_horizontal
                    && (main_avail.is_finite()
                        || (meta.grow > 0. && cs.min_height.is_some())
                        || style_of(child, styles).is_some_and(|s| {
                            s.flex_basis.is_some() && scrollable_axis(s, "overflow-y")
                        })))
                || (main_horizontal
                    && matches!(align, style::AlignSelf::Stretch)
                    && cross_container.is_some())
            {
                Some(ch)
            } else {
                None
            };
            // A stretched row item uses the final line height for its own
            // alignment even when the outer row was intrinsically sized.
            let final_height = if main_horizontal
                && (align == style::AlignSelf::Stretch
                    || style_of(child, styles).is_some_and(|s| s.min_height.is_some()))
            {
                Some(ch)
            } else {
                child_height
            };
            if !ctx.measuring_flex {
                layout_item_contents_with_height(child, ctx, styles, measurer, final_height);
                if let Some(item) = style_of(child, styles).filter(|s| {
                    !main_horizontal
                        && align == style::AlignSelf::Stretch
                        && s.writing_mode != style::WritingMode::HorizontalTb
                }) {
                    restore_vertical_width(child, cw, item.writing_mode, styles);
                }
                // Offsets move the finished item without changing the flex
                // line's main advances or the alignment of its siblings.
                apply_relative_offset(child, content, &ctx, styles, definite_height.is_some());
            }

            if main_horizontal {
                pos += item_main + auto_space + main_gap + between_extra;
            } else {
                col_pos += main_extent + auto_space + main_gap + between_extra;
            }
        }
        if !main_horizontal {
            pos = col_pos;
        }
        let _ = pos;

        line_cross_sizes.push(line_cross);
        if from_end {
            cross_cursor -= cross_gap;
        } else {
            cross_cursor += line_cross + cross_gap;
        }
    }

    // Container cross size = explicit, else sum of line cross sizes + gaps.
    let total_cross: f32 = line_cross_sizes.iter().sum::<f32>()
        + cross_gap * (line_cross_sizes.len().saturating_sub(1) as f32);
    if main_horizontal {
        definite_height.unwrap_or(total_cross)
    } else {
        // column: height is the main size used.
        let used = line_cross_sizes; // not used here
        let _ = used;
        // main extent = bottom-most item; recompute from positions:
        let mut max_bottom = content.y;
        for c in &boxx.children {
            if !is_out_of_flow(c, styles) {
                max_bottom =
                    max_bottom.max(c.dimensions.margin_box().y + c.dimensions.margin_box().height);
            }
        }
        definite_height.unwrap_or((max_bottom - content.y).max(0.0))
    }
}

/// The `order` of a flex item.
pub(crate) fn order_of(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> i32 {
    style_of(boxx, styles).map(|cs| cs.order).unwrap_or(0)
}

/// The first (or `last`) baseline of a laid-out flex item, as an offset DOWN from the item's
/// margin-box top edge (for a row container). Per CSS Flexbox §8.3 the baseline propagates from the
/// item's startmost/endmost in-flow descendant: we descend the first (or last) in-flow child until a
/// leaf, then take a text leaf's alphabetic baseline (≈ 0.8·font-size below its top, matching the
/// painter) or, for an atomic leaf (inline-block / replaced / empty box), its bottom margin edge —
/// which is the synthesized baseline of a box with no in-flow line. This yields the exact values the
/// flex-baseline reftests expect (e.g. an `inline-block; height:1em` span contributes a `1em`
/// baseline, and a nested flex container contributes its first/last item's baseline).
pub(crate) fn flex_item_baseline(
    item: &LayoutBox,
    last: bool,
    container_vertical: bool,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    line_baseline: &dyn Fn(&LayoutBox) -> f32,
) -> f32 {
    fn leaf_baseline_abs(
        b: &LayoutBox,
        last: bool,
        styles: &HashMap<dom::NodeId, style::ComputedStyle>,
        line_baseline: &dyn Fn(&LayoutBox) -> f32,
    ) -> f32 {
        if let BoxContent::Text(_) | BoxContent::Marker(_) = &b.content {
            // Match the line box's half-leading when aligning text with
            // an atomic sibling, including generated flex items.
            return b.dimensions.content.y + line_baseline(b);
        }
        // A fieldset `<legend>` is laid out in the border, and a table `<caption>` is outside the
        // table grid — neither contributes to the box's baseline (a table's baseline is its rows').
        let skip = |c: &&LayoutBox| -> bool {
            is_out_of_flow(c, styles)
                || c.style.is_legend
                || matches!(
                    style_of(c, styles).map(|s| s.display),
                    Some(style::Display::TableCaption)
                )
        };
        let bcs = style_of(b, styles);
        // Layout containment prevents exporting a descendant baseline.
        // Synthesize one at the contained box's block-end border edge.
        if bcs.is_some_and(|s| {
            s.extra_properties.get("contain").is_some_and(|v| {
                v.split_ascii_whitespace()
                    .any(|token| matches!(token, "layout" | "content" | "strict"))
            }) || s
                .extra_properties
                .get("content-visibility")
                .is_some_and(|v| matches!(v.as_str(), "auto" | "hidden"))
        }) {
            let border = b.dimensions.border_box();
            return border.y + border.height;
        }
        if b.grid_geometry.is_some() && bcs.is_some_and(|s| s.display == style::Display::Grid) {
            if let Some(y) = grid_baseline(b, last, styles, line_baseline) {
                return y;
            }
        }
        let dir = bcs.map(|cs| cs.flex_direction);
        let is_flex = matches!(
            bcs.map(|cs| cs.display),
            Some(style::Display::Flex | style::Display::InlineFlex)
        );
        let main_rev = matches!(
            dir,
            Some(style::FlexDirection::RowReverse | style::FlexDirection::ColumnReverse)
        );
        // A childless in-flow block has no line to export. Continue
        // through the sibling blocks before synthesizing a baseline
        // from the container. Atomic inlines still supply their edge.
        let block_flow = bcs.is_some_and(|s| {
            matches!(
                s.display,
                style::Display::Block | style::Display::InlineBlock
            )
        });
        let kids: Vec<&LayoutBox> = b
            .children
            .iter()
            .filter(|c| {
                !skip(c)
                    && !(block_flow
                        && c.children.is_empty()
                        && matches!(c.content, BoxContent::Block)
                        && display_of(c, styles) == style::Display::Block)
            })
            .collect();
        let next: Option<&LayoutBox> = if is_flex && !kids.is_empty() {
            // The first (last) baseline comes from the item in the cross-start (cross-end) flex line,
            // main-start (main-end) within it. Items are in main order per line in source order, so we
            // split into lines at each main-position reset, then pick the right line/item — making
            // wrap, wrap-reverse and *-reverse fall out from the laid-out positions.
            let is_row = matches!(
                dir,
                Some(style::FlexDirection::Row | style::FlexDirection::RowReverse)
            );
            let main_key = |c: &LayoutBox| -> f32 {
                let m = if is_row {
                    c.dimensions.content.x
                } else {
                    c.dimensions.content.y
                };
                if main_rev {
                    -m
                } else {
                    m
                }
            };
            let mut lines: Vec<Vec<&LayoutBox>> = vec![Vec::new()];
            let mut prev = f32::MIN;
            for &c in &kids {
                let k = main_key(c);
                if k < prev - 0.01 {
                    lines.push(Vec::new());
                }
                lines.last_mut().expect("a line").push(c);
                prev = k;
            }
            let wrap_rev = matches!(
                bcs.map(|cs| cs.flex_wrap),
                Some(style::FlexWrap::WrapReverse)
            );
            // Cross-start line for first baseline (cross-end for last); `wrap-reverse` stacks lines in
            // reverse cross order, so the cross-start line is then the last source line.
            let li = if last ^ wrap_rev { lines.len() - 1 } else { 0 };
            let line = &lines[li];
            // Within the line, the main-start (main-end) item — `*-reverse` lays items against source
            // order, so flip there, exactly as the single-line baseline did.
            // A row flex container exports the shared baseline of the
            // participating items on the selected line when one exists.
            let participant = |want_last| {
                line.iter().copied().find(|child| {
                    is_row
                        && style_of(child, styles).is_some_and(|s| {
                            let align = if s.align_self == style::AlignSelf::Auto {
                                bcs.map_or(style::AlignSelf::Auto, |parent| {
                                    align_items_to_self(parent.align_items)
                                })
                            } else {
                                s.align_self
                            };
                            !s.margin_auto[0]
                                && !s.margin_auto[2]
                                && align
                                    == if want_last {
                                        style::AlignSelf::LastBaseline
                                    } else {
                                        style::AlignSelf::Baseline
                                    }
                        })
                })
            };
            // If only the opposite sharing group participates, its
            // aligned item still supplies the line's baseline.
            let participant = participant(last).or_else(|| participant(!last));
            if participant.is_some() {
                participant
            } else if last ^ main_rev {
                line.last().copied()
            } else {
                line.first().copied()
            }
        } else if last {
            kids.into_iter().next_back()
        } else {
            kids.into_iter().next()
        };
        match next {
            // A childless box is the leaf (atomic / empty), whose synthesized baseline is its bottom
            // margin edge.
            Some(c) => leaf_baseline_abs(c, last, styles, line_baseline),
            None => b.dimensions.margin_box().y + b.dimensions.margin_box().height,
        }
    }
    // A vertical-writing-mode item's alphabetic baseline runs horizontally (perpendicular to a
    // vertical cross axis), so it can't be propagated as-is. Two cases:
    //   * orthogonal to the container (horizontal-tb container): synthesize from the margin box — the
    //     alphabetic baseline sits at the margin-box end (bottom) edge.
    //   * parallel to the container (vertical container, so the cross axis is the item's own inline
    //     axis): use the central baseline — the middle of the margin box.
    if matches!(
        style_of(item, styles).map(|cs| cs.writing_mode),
        Some(mode) if mode != style::WritingMode::HorizontalTb
    ) {
        let h = item.dimensions.margin_box().height;
        return if container_vertical { h / 2.0 } else { h };
    }
    let top = item.dimensions.margin_box().y;
    // A table's baseline is its first (or last) row's baseline: among the cells of that row (grouped
    // by their top edge), the deepest first-line baseline. Captions are excluded.
    if matches!(
        style_of(item, styles).map(|cs| cs.display),
        Some(style::Display::Table)
    ) {
        if let Some(b) = table_baseline(item, last, styles) {
            return b - top;
        }
    }
    // A stacking-axis baseline is exported to the parent even though
    // lane items do not form a shared baseline alignment group.
    // Resolve the edge items with the same text metrics as their
    // siblings in the receiving formatting context.
    if let Some(edge) = item
        .grid_geometry
        .as_ref()
        .map(|g| &g.lane_edges[usize::from(last)])
        .filter(|edge| !edge.is_empty())
    {
        let mut natural = None;
        let mut fallback = None;
        for child in edge.iter().filter_map(|&i| item.children.get(i)) {
            let border = child.dimensions.border_box();
            let empty = child.children.is_empty() && matches!(child.content, BoxContent::Block);
            let line = if empty
                || style_of(child, styles)
                    .is_some_and(|s| s.writing_mode != style::WritingMode::HorizontalTb)
            {
                None
            } else {
                measured_line_baseline(
                    child,
                    if last { u32::MAX } else { 1 },
                    styles,
                    line_baseline,
                )
            };
            let y = line.unwrap_or(border.y + border.height);
            let target = if line.is_some() {
                &mut natural
            } else {
                &mut fallback
            };
            *target =
                Some(target.map_or(y, |prev: f32| if last { prev.max(y) } else { prev.min(y) }));
        }
        if let Some(y) = natural.or(fallback) {
            return y - top;
        }
    }
    // Each column contributes its first or last baseline. Select the
    // highest first baseline or the lowest last baseline across columns.
    if style_of(item, styles)
        .is_some_and(|cs| cs.column_count.is_some() || cs.column_width.is_some())
    {
        let mut visited = std::collections::HashSet::new();
        let mut extreme: Option<f32> = None;
        let mut fallback: Option<f32> = None;
        for index in 0..item.children.len() {
            let child = &item.children[if last {
                item.children.len() - 1 - index
            } else {
                index
            }];
            if is_out_of_flow(child, styles)
                || !visited.insert(child.dimensions.margin_box().x.to_bits())
            {
                continue;
            }
            // Prefer a column that exports a natural baseline. Only
            // synthesize one when all the edge boxes are empty.
            let empty = child.children.is_empty() && matches!(child.content, BoxContent::Block);
            let baseline = if empty {
                let border = child.dimensions.border_box();
                border.y + border.height
            } else {
                leaf_baseline_abs(child, last, styles, line_baseline)
            };
            let target = if empty { &mut fallback } else { &mut extreme };
            *target = Some(target.map_or(baseline, |old| {
                if last {
                    old.max(baseline)
                } else {
                    old.min(baseline)
                }
            }));
        }
        if let Some(baseline) = extreme.or(fallback) {
            return baseline - top;
        }
    }
    // A grid's baseline is its first (or last) grid row's shared baseline: among the items in that row
    // that participate in baseline alignment, the deepest first-line baseline.
    if matches!(
        style_of(item, styles).map(|cs| cs.display),
        Some(style::Display::Grid | style::Display::InlineGrid)
    ) {
        if let Some(b) = grid_baseline(item, last, styles, line_baseline) {
            return b - top;
        }
    }
    // `-webkit-line-clamp: N` truncates the box to N lines, so its *last* baseline is the Nth line's
    // baseline, not its true final line's.
    if last {
        if let Some(n) = style_of(item, styles).and_then(|cs| cs.line_clamp) {
            if let Some(b) = nth_line_baseline(item, n, styles) {
                return b - top;
            }
        }
    }
    let mut abs = leaf_baseline_abs(item, last, styles, line_baseline);
    // A scroll container (overflow != visible) clamps its propagated baseline to its own border box:
    // content scrolled or pushed (e.g. a negative margin) out of the scrollport doesn't drag the
    // baseline outside the box — it pins to the near border edge instead (CSS scroll-container
    // baselines).
    // Only when the height is constrained (explicit height/block-size) — otherwise the box grows to
    // fit its content, so the baseline is already inside it and the border box can't be trusted (e.g.
    // a `-webkit-line-clamp` box, whose used height the engine doesn't compute).
    if item.style.clips_overflow && style_of(item, styles).is_some_and(|cs| cs.height.is_some()) {
        let bb = item.dimensions.border_box();
        abs = abs.clamp(bb.y, bb.y + bb.height);
    }
    abs - top
}

/// The absolute (document-space) baseline of the Nth line of `item` (1-indexed, clamped to the line
/// count) — used for a `-webkit-line-clamp` box's last baseline. Lines are split by forced breaks;
/// each line's baseline is the lowest of its leaves' baselines (text alphabetic, else the leaf's
/// bottom margin edge). `None` if the box has no leaves.
/// The absolute baseline of a table's first (or `last`) row: the cells are grouped into rows by their
/// top edge, and the chosen row's baseline is the deepest first-line baseline among its cells (cells
/// with `vertical-align: baseline` share that line). Captions are excluded. `None` if no cells.
/// The absolute baseline of a grid's first (or `last`) row: among the in-flow items in that row
/// (grouped by border-box top) that participate in baseline alignment — i.e. whose resolved
/// `align-self` is `[first|last] baseline`, not start/center/end/stretch — the deepest first-line
/// baseline. `None` if no such item.
fn grid_baseline(
    item: &LayoutBox,
    last: bool,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    line_baseline: &dyn Fn(&LayoutBox) -> f32,
) -> Option<f32> {
    // Grid placement identifies the first or last occupied track and
    // gives matching baseline participants priority within that track.
    if let Some(index) = item
        .grid_geometry
        .as_ref()
        .and_then(|g| g.baseline_items[usize::from(last)])
    {
        let child = item.children.get(index)?;
        let border = child.dimensions.border_box();
        // Empty and orthogonal boxes synthesize the baseline at the
        // border edge. Margins move the box but are outside its baseline.
        if child.children.is_empty() && matches!(child.content, BoxContent::Block)
            || style_of(child, styles)
                .is_some_and(|s| s.writing_mode != style::WritingMode::HorizontalTb)
        {
            return Some(border.y + border.height);
        }
        return Some(
            measured_line_baseline(
                child,
                if last { u32::MAX } else { 1 },
                styles,
                line_baseline,
            )
            .unwrap_or(border.y + border.height),
        );
    }
    shared_grid_baseline(item, last, styles)
}

pub(crate) fn shared_grid_baseline(
    item: &LayoutBox,
    last: bool,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Option<f32> {
    let parent_align = style_of(item, styles)
        .map(|cs| cs.align_items)
        .unwrap_or(style::AlignItems::Stretch);
    let mut rows: Vec<(f32, f32)> = Vec::new();
    for c in &item.children {
        if is_out_of_flow(c, styles) {
            continue;
        }
        let self_align = style_of(c, styles)
            .map(|cs| cs.align_self)
            .unwrap_or(style::AlignSelf::Auto);
        let resolved = match self_align {
            style::AlignSelf::Auto => align_items_to_self(parent_align),
            other => other,
        };
        if !matches!(
            resolved,
            style::AlignSelf::Baseline | style::AlignSelf::LastBaseline
        ) {
            continue;
        }
        let border = c.dimensions.border_box();
        let baseline = if style_of(c, styles)
            .is_some_and(|s| s.writing_mode != style::WritingMode::HorizontalTb)
        {
            None
        } else {
            nth_line_baseline(c, if last { u32::MAX } else { 1 }, styles)
        };
        rows.push((border.y, baseline.unwrap_or(border.y + border.height)));
    }
    let row_top = if last {
        rows.iter().map(|r| r.0).fold(f32::MIN, f32::max)
    } else {
        rows.iter().map(|r| r.0).fold(f32::MAX, f32::min)
    };
    rows.iter()
        .filter(|r| (r.0 - row_top).abs() < 0.5)
        .map(|r| r.1)
        .fold(None, |acc, b| Some(acc.map_or(b, |a: f32| a.max(b))))
}

fn table_baseline(
    item: &LayoutBox,
    last: bool,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Option<f32> {
    fn collect(
        b: &LayoutBox,
        styles: &HashMap<dom::NodeId, style::ComputedStyle>,
        out: &mut Vec<(f32, f32)>,
    ) {
        match style_of(b, styles).map(|cs| cs.display) {
            Some(style::Display::TableCaption) => {}
            Some(style::Display::TableCell) => {
                // First-line baseline if the cell has content; otherwise the content-box bottom (the
                // synthesized baseline of an empty cell).
                let cbottom = b.dimensions.content.y + b.dimensions.content.height;
                let bl = if b.children.is_empty() {
                    cbottom
                } else {
                    nth_line_baseline(b, 1, styles).unwrap_or(cbottom)
                };
                // Key on the cell's border-box top (the row position) — cells in one row share it even
                // when their differing borders give their content boxes different tops.
                out.push((b.dimensions.border_box().y, bl));
            }
            _ => {
                for c in &b.children {
                    collect(c, styles, out);
                }
            }
        }
    }
    let mut cells: Vec<(f32, f32)> = Vec::new();
    collect(item, styles, &mut cells);
    let row_top = if last {
        cells.iter().map(|c| c.0).fold(f32::MIN, f32::max)
    } else {
        cells.iter().map(|c| c.0).fold(f32::MAX, f32::min)
    };
    cells
        .iter()
        .filter(|c| (c.0 - row_top).abs() < 0.5)
        .map(|c| c.1)
        .fold(None, |acc, b| Some(acc.map_or(b, |a: f32| a.max(b))))
}

/// Match the painter by centering the em box in the computed line height.
pub(crate) fn text_baseline(b: &LayoutBox) -> f32 {
    let size = b.style.font_size;
    let half_leading = b
        .style
        .line_height
        .map_or(0., |height| (height - size) * 0.5);
    half_leading + size * 0.8
}

pub(crate) fn nth_line_baseline(
    item: &LayoutBox,
    n: u32,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Option<f32> {
    measured_line_baseline(item, n, styles, &text_baseline)
}

pub(crate) fn measured_line_baseline(
    item: &LayoutBox,
    n: u32,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    line_baseline: &dyn Fn(&LayoutBox) -> f32,
) -> Option<f32> {
    // A first baseline exported through a wrapper follows grid or flex order.
    // Sorting its text by physical top would depend on item padding.
    if n == 1
        && matches!(
            display_of(item, styles),
            style::Display::InlineBlock | style::Display::TableCell
        )
    {
        if let [child] = item.children.as_slice() {
            if child.grid_geometry.is_some() {
                if let Some(y) = grid_baseline(child, false, styles, line_baseline) {
                    return Some(y);
                }
            } else if matches!(
                display_of(child, styles),
                style::Display::Flex | style::Display::InlineFlex
            ) && !is_out_of_flow(child, styles)
            {
                return Some(
                    child.dimensions.margin_box().y
                        + flex_item_baseline(child, false, false, styles, line_baseline),
                );
            }
        }
    }
    // Collect each leaf as `(top, baseline)`. A `-webkit-box` line-clamp box stacks its lines as flex
    // items / block children (distinct `y`), while a plain block stacks them as inline lines — both
    // give one leaf-group per visual line when grouped by top edge, so we don't rely on line breaks.
    // `<caption>` subtrees are skipped (they're outside a table's grid / baseline).
    fn walk(
        b: &LayoutBox,
        styles: &HashMap<dom::NodeId, style::ComputedStyle>,
        inline_baseline: bool,
        line_baseline: &dyn Fn(&LayoutBox) -> f32,
        out: &mut Vec<(f32, f32)>,
    ) {
        // Absolutely positioned descendants do not participate in line boxes.
        if is_out_of_flow(b, styles) {
            return;
        }
        if matches!(
            style_of(b, styles).map(|cs| cs.display),
            Some(style::Display::TableCaption)
        ) {
            return;
        }
        match &b.content {
            BoxContent::LineBreak => {}
            // CSSOM retains the insertion point of an empty inline, but
            // it does not create a line box or export a baseline.
            BoxContent::Inline
                if b.children.is_empty()
                    && display_of(b, styles) == style::Display::Inline
                    && b.dimensions.margin_box().width == 0.
                    && b.dimensions.border_box().width == 0. => {}
            BoxContent::Text(_) | BoxContent::Marker(_) => {
                out.push((
                    b.dimensions.content.y,
                    b.dimensions.content.y + line_baseline(b),
                ));
            }
            // A clipped block contributes its bottom edge to the enclosing
            // inline-block baseline, even when it contains text.
            _ if inline_baseline && b.style.clips_overflow => {
                let border = b.dimensions.border_box();
                out.push((border.y, border.y + border.height));
            }
            // An anonymous inline formatting context already aligned its
            // middle-aligned children. Its last line exports that baseline.
            BoxContent::Anonymous if inline_baseline && b.middle_baseline.is_some() => {
                let y = b.dimensions.content.y;
                out.push((y, y + b.middle_baseline.unwrap()));
            }
            // A preserved line break creates a real line even when it
            // is the only item and generated no positioned text leaves.
            _ if inline_baseline && b.ends_with_break && b.children.is_empty() => {
                let y = b.dimensions.content.y;
                out.push((y, y + text_baseline(b)));
            }
            // An empty block establishes no line box. The inline block
            // then uses its own bottom margin edge as the fallback.
            BoxContent::Block | BoxContent::Anonymous
                if inline_baseline
                    && b.children.is_empty()
                    && display_of(b, styles) != style::Display::InlineBlock => {}
            _ if b.children.is_empty() => {
                let mb = b.dimensions.margin_box();
                out.push((mb.y, mb.y + mb.height));
            }
            _ => {
                for c in &b.children {
                    walk(c, styles, inline_baseline, line_baseline, out);
                }
            }
        }
    }
    let mut leaves: Vec<(f32, f32)> = Vec::new();
    walk(
        item,
        styles,
        n == u32::MAX && display_of(item, styles) == style::Display::InlineBlock,
        line_baseline,
        &mut leaves,
    );
    if leaves.is_empty() {
        return None;
    }
    // Group leaves into visual lines by top edge (sorted top-to-bottom); each line's baseline is the
    // lowest of its leaves'.
    leaves.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut lines: Vec<f32> = Vec::new();
    let mut cur_top = f32::MIN;
    for (top, bl) in leaves {
        if lines.is_empty() || (top - cur_top).abs() > 0.5 {
            lines.push(bl);
            cur_top = top;
        } else {
            let last = lines.last_mut().expect("a line");
            *last = last.max(bl);
        }
    }
    let idx = (n as usize).min(lines.len()).saturating_sub(1);
    Some(lines[idx])
}

/// Map a container's `align-items` to the equivalent per-item `align-self`.
pub(crate) fn align_items_to_self(a: style::AlignItems) -> style::AlignSelf {
    match a {
        style::AlignItems::Stretch => style::AlignSelf::Stretch,
        style::AlignItems::FlexStart => style::AlignSelf::FlexStart,
        style::AlignItems::FlexEnd => style::AlignSelf::FlexEnd,
        style::AlignItems::Center => style::AlignSelf::Center,
        style::AlignItems::Baseline => style::AlignSelf::Baseline,
        style::AlignItems::LastBaseline => style::AlignSelf::LastBaseline,
    }
}

/// Clamp a row item's outer height in its specified box-sizing coordinate system.
fn row_cross_size(
    child: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    outer: f32,
    basis: Option<f32>,
) -> f32 {
    flex_outer_height(child, styles, outer, basis, true)
}

// Re-clamp after flexing without restoring a specified height that flex-shrink reduced.
fn flex_outer_height(
    child: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    outer: f32,
    basis: Option<f32>,
    use_specified: bool,
) -> f32 {
    let Some(cs) = style_of(child, styles) else {
        return outer;
    };
    let d = &child.dimensions;
    let margins = d.margin.top + d.margin.bottom;
    let edges = d.padding.top + d.padding.bottom + d.border.top + d.border.bottom;
    let outside = if cs.box_sizing == style::BoxSizing::BorderBox {
        margins
    } else {
        margins + edges
    };
    let mut height = if use_specified {
        cs.height
            .or_else(|| {
                cs.height_pct
                    .zip(basis)
                    .map(|(pct, h)| (pct * h + cs.height_pct_offset).max(0.))
            })
            .unwrap_or(outer - outside)
    } else {
        outer - outside
    };
    let resolve = |limit: style::SizeConstraint| match limit {
        style::SizeConstraint::Px(px) => Some(px),
        other => basis.map(|h| other.resolve(h)),
    };
    if let Some(max) = cs.max_height.and_then(resolve) {
        height = height.min(max);
    }
    if let Some(min) = cs.min_height.and_then(resolve) {
        height = height.max(min);
    }
    (height + outside).max(margins + edges)
}

/// An intrinsic cross-axis height estimate for a flex item (single line of text or explicit).
pub(crate) fn intrinsic_cross_height(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> f32 {
    if matches!(boxx.content, BoxContent::Image(_) | BoxContent::Widget(_)) {
        return boxx.dimensions.content.height;
    }
    if let Some(h) = explicit_height(boxx, styles).or_else(|| boxx.editor_height(measurer)) {
        return h;
    }
    if let Some(cs) = style_of(boxx, styles).filter(|cs| cs.contain_height) {
        return cs.contain_intrinsic_height.unwrap_or(0.);
    }
    // Vertical writing mode: the physical height (a row flex item's cross extent) is the INLINE size
    // — the longest line's inline extent (inline-block / replaced heights summed per line, lines split
    // by forced breaks) — not a single horizontal line-height.
    if matches!(
        style_of(boxx, styles).map(|cs| cs.writing_mode),
        Some(mode) if mode != style::WritingMode::HorizontalTb
    ) {
        return vertical_inline_extent(boxx, styles);
    }
    // A preformatted flex basis must include forced lines before shrink
    // distributes space. Scrollable items keep that result even when their
    // laid-out text is taller. A trailing break ends the last line.
    let lines = if boxx.style.white_space.preserves_spaces() {
        let mut breaks = 0;
        let mut pending = false;
        fn count_runs(items: &[LayoutBox], breaks: &mut usize, pending: &mut bool) {
            for item in items {
                match &item.content {
                    BoxContent::LineBreak => {
                        *breaks += 1;
                        *pending = false;
                    }
                    BoxContent::Text(_) | BoxContent::Image(_) | BoxContent::Widget(_) => {
                        *pending = true
                    }
                    BoxContent::Inline => count_runs(&item.children, breaks, pending),
                    _ => {}
                }
            }
        }
        count_runs(&boxx.children, &mut breaks, &mut pending);
        breaks + usize::from(pending)
    } else {
        0
    };

    let fs = boxx.style.font_size;
    let line_h = if lines > 0 || has_inline_text(boxx) {
        // A specified `line-height` *is* the line box's height, so it has to win over the font's
        // natural metric here as it does everywhere else the two are combined. Grid takes the greater
        // of this estimate and the item's laid-out height, so a too-tall estimate is not a harmless
        // over-guess — it becomes the row's height.
        boxx.style.line_height.unwrap_or_else(|| {
            measurer.line_height(
                if fs > 0.0 { fs } else { 16.0 },
                boxx.style.font_family.as_deref(),
            )
        })
    } else {
        0.0
    };
    // … but an inline-block / atomic child still establishes a line box as tall as the tallest of
    // them, so a box whose only content is an inline-block (no text) isn't measured as 0 tall.
    let mut atomic_h = 0.0f32;
    for c in &boxx.children {
        if matches!(
            style_of(c, styles).map(|s| s.display),
            Some(
                style::Display::InlineBlock
                    | style::Display::InlineFlex
                    | style::Display::InlineGrid
            )
        ) {
            let ch = explicit_height(c, styles)
                .unwrap_or_else(|| intrinsic_cross_height(c, styles, measurer));
            let m = c.dimensions.margin;
            let b = c.dimensions.border;
            let p = c.dimensions.padding;
            atomic_h = atomic_h.max(ch + m.top + m.bottom + b.top + b.bottom + p.top + p.bottom);
        }
    }
    (line_h * lines.max(1) as f32).max(atomic_h)
}

/// The inline size (physical height) of a vertical-writing-mode box: the longest line's inline
/// extent, where each line (split by forced break) sums the inline-axis extent of its atomic
/// inline-level boxes (inline-block / replaced → their margin-box height). Mirror of
/// `intrinsic::vertical_block_size` for the perpendicular (inline) axis.
fn vertical_inline_extent(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> f32 {
    fn walk(
        children: &[LayoutBox],
        styles: &HashMap<dom::NodeId, style::ComputedStyle>,
        lines: &mut Vec<f32>,
    ) {
        for c in children {
            match &c.content {
                BoxContent::LineBreak => lines.push(0.0),
                BoxContent::Image(_) | BoxContent::Widget(_) => {
                    *lines.last_mut().expect("a line") += c.dimensions.margin_box().height;
                }
                _ => {
                    if let Some(h) = explicit_height(c, styles) {
                        let m = c.dimensions.margin;
                        let b = c.dimensions.border;
                        let p = c.dimensions.padding;
                        *lines.last_mut().expect("a line") +=
                            h + m.top + m.bottom + b.top + b.bottom + p.top + p.bottom;
                    } else {
                        walk(&c.children, styles, lines);
                    }
                }
            }
        }
    }
    let mut lines = vec![0.0f32];
    walk(&boxx.children, styles, &mut lines);
    lines.into_iter().fold(0.0, f32::max)
}

// Block descendants establish their own lines. Applying the wrapper's
// font metrics to their text creates a spurious minimum cross size.
fn has_inline_text(boxx: &LayoutBox) -> bool {
    if matches!(&boxx.content, BoxContent::Text(_)) {
        return true;
    }
    boxx.children.iter().any(|child| {
        matches!(child.content, BoxContent::Text(_) | BoxContent::Inline) && has_inline_text(child)
    })
}

/// Lay out a flex item's own contents now that its content rect is fixed. The item itself acts
/// like a block container for its children. Returns the height the item's content actually
/// occupied once laid out at its constrained width (the intrinsic estimate used to size the
/// flex line is only an approximation; text can wrap to more lines than estimated). Callers use
/// this to grow the item / container so following items and siblings don't overlap.
pub(crate) fn layout_flex_item_contents(
    boxx: &mut LayoutBox,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> f32 {
    layout_item_contents_with_height(boxx, ctx, styles, measurer, None)
}

pub(crate) fn layout_item_contents_with_height(
    boxx: &mut LayoutBox,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    definite_height: Option<f32>,
) -> f32 {
    // Skipped contents have no fragments. A definite cross size still
    // wins over the intrinsic placeholder in the outer sizing algorithm.
    if let Some(cs) = style_of(boxx, styles).filter(|cs| {
        cs.extra_properties
            .get("content-visibility")
            .is_some_and(|v| v == "hidden")
    }) {
        return cs.contain_intrinsic_height.unwrap_or(0.);
    }
    let outer = boxx.dimensions.content;
    let gutter = style_of(boxx, styles)
        .filter(|_| boxx.style.clips_overflow)
        .map(|cs| cs.scrollbar_gutters(false, boxx.style.auto_scrollbar))
        .unwrap_or_default();
    crate::block::inset_scrollport(&mut boxx.dimensions.content, gutter);
    let mut ctx = ctx.for_children(boxx, styles);
    // A positioned child can split a flex item's text into anonymous
    // blocks. Give those runs the same shared budget as ordinary blocks.
    if let Some((owner, cs)) = boxx
        .node
        .zip(style_of(boxx, styles))
        .filter(|(_, cs)| cs.line_clamp.is_some() || cs.auto_line_clamp())
    {
        boxx.clamp_lines = 0;
        boxx.was_clamped = false;
        let end = if cs.auto_line_clamp() {
            let height = clamp_height(boxx, definite_height.unwrap_or(f32::INFINITY), 0., styles);
            height
                .is_finite()
                .then_some(boxx.dimensions.content.y + height)
        } else {
            None
        };
        ctx.clamp = Some(crate::sizing::LineClamp {
            owner,
            remaining: cs.line_clamp.unwrap_or(u32::MAX),
            end,
            more: false,
        });
    }
    let child_ctx = if !matches!(position_of(boxx, styles), style::Position::Static) {
        Ctx {
            positioned: boxx.dimensions.padding_box(),
            defer_stretch: false,
            ..ctx
        }
    } else {
        ctx
    };
    let display = display_of(boxx, styles);
    let laid_out = match display {
        style::Display::Flex | style::Display::InlineFlex => {
            if let Some(height) = definite_height {
                layout_flex_with_height(boxx, child_ctx, styles, measurer, Some(height))
            } else {
                layout_flex(boxx, child_ctx, styles, measurer)
            }
        }
        style::Display::Grid | style::Display::InlineGrid => layout_grid(
            boxx,
            child_ctx,
            styles,
            measurer,
            GridSpace {
                assigned_width: true,
                assigned_height: definite_height,
                ..Default::default()
            },
        ),
        _ if display == style::Display::Table || crate::table::wraps_rows(boxx, styles) => {
            crate::table::layout_table(boxx, child_ctx, styles, measurer, None)
        }
        _ if style_of(boxx, styles)
            .is_some_and(|cs| cs.column_count.is_some() || cs.column_width.is_some()) =>
        {
            crate::block::layout_multicol(boxx, child_ctx, styles, measurer)
        }
        _ => {
            let any_block = boxx.children.iter().any(|c| {
                matches!(c.content, BoxContent::Block | BoxContent::Anonymous)
                    || (matches!(c.content, BoxContent::Image(_) | BoxContent::Widget(_))
                        && image_is_block(c, styles))
            });
            if any_block {
                layout_block_children(boxx, child_ctx, styles, measurer)
            } else if !boxx.children.is_empty() {
                let align = text_align_of(boxx.node, styles);
                let indent = text_indent_of(boxx, styles);
                layout_inline_children(boxx, align, indent, child_ctx, styles, measurer, None)
            } else {
                0.0
            }
        }
    };
    resolve_out_of_flow(boxx, child_ctx, styles, measurer);
    if gutter != style::Edges::default() {
        boxx.dimensions.content = outer;
    }
    let laid_out = laid_out + gutter.top + gutter.bottom;
    // Wrapped text scrolls inside the editor rather than enlarging the flex line.
    boxx.editor_height(measurer).unwrap_or(laid_out)
}

/// Preserve the assigned physical width after vertical inline layout
/// measures the intrinsic block size of a flex or grid item.
pub(crate) fn restore_vertical_width(
    child: &mut LayoutBox,
    cw: f32,
    writing_mode: style::WritingMode,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) {
    // Vertical-rl lines start against the right content edge.
    // The inline formatter measured them against its intrinsic
    // block size, so restore that origin along with the width.
    let delta = cw - child.dimensions.content.width;
    if delta != 0. && writing_mode.block_reversed() {
        for fragment in &mut child.children {
            if !is_out_of_flow(fragment, styles) {
                translate_layout_subtree(fragment, delta, 0.);
            }
        }
    }
    child.dimensions.content.width = cw;
}
