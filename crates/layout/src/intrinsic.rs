use crate::*;
use std::collections::HashMap;

// ---------------------------------------------------------------------------------------------
// Intrinsic sizing
// ---------------------------------------------------------------------------------------------

impl LayoutBox {
    /// Columns advance on the inline axis. Rows stack on the block axis.
    fn editor_size(&self, measurer: &dyn TextMeasurer, width: bool) -> Option<f32> {
        let s = &self.style;
        let (cols, rows) = self.textarea_grid.or_else(|| {
            self.input_size
                .filter(|_| s.vertical_flow)
                .map(|(cols, _)| (cols, 1))
        })?;
        if width == s.vertical_flow {
            let line = s
                .line_height
                .unwrap_or_else(|| measurer.line_height(s.font_size, s.font_family.as_deref()));
            return Some(f32::from(rows) * line);
        }
        if let Some(width) = self.input_inline_size(measurer) {
            return Some(width);
        }
        Some(f32::from(cols) * run_width(measurer, "0", s).max(0.))
    }

    fn input_inline_size(&self, measurer: &dyn TextMeasurer) -> Option<f32> {
        let (columns, search) = self.input_size?;
        let s = &self.style;
        let digit = run_width(measurer, "0", s);
        Some(
            f32::from(columns - 1) * digit
                + run_width(measurer, "W", s).max(digit)
                + if search { s.font_size } else { 0. },
        )
    }

    pub(crate) fn editor_width(&self, measurer: &dyn TextMeasurer) -> Option<f32> {
        self.editor_size(measurer, true)
    }

    pub(crate) fn editor_height(&self, measurer: &dyn TextMeasurer) -> Option<f32> {
        self.editor_size(measurer, false)
    }
}

pub(crate) fn limit_image_size(
    rect: &mut Rect,
    cs: &style::ComputedStyle,
    max_width: Option<style::SizeConstraint>,
    independent: bool,
    cb_width: f32,
    cb_height: f32,
) {
    let limit = |size: Option<style::SizeConstraint>, basis: f32| match size {
        Some(style::SizeConstraint::Px(px)) => px.max(0.),
        Some(limit) if basis > 0. => limit.resolve(basis),
        _ => f32::INFINITY,
    };
    let minimum = |size: Option<style::SizeConstraint>, basis: f32| {
        let value = limit(size, basis);
        if value.is_finite() {
            value
        } else {
            0.
        }
    };
    let min_w = minimum(cs.min_width, cb_width);
    let min_h = minimum(cs.min_height, cb_height);
    let max_w = limit(max_width, cb_width).max(min_w);
    let max_h = limit(cs.max_height, cb_height).max(min_h);
    let auto_w = cs.width.is_none() && cs.width_pct.is_none() && cs.width_ch.is_none();
    let auto_h = cs.height.is_none() && (cs.height_pct.is_none() || cb_height <= 0.);
    if !independent && rect.width > 0. && rect.height > 0. {
        // Transfer constraints across an auto axis. With both axes auto
        // prefer the tighter maximum or larger minimum scale, then clamp
        // each axis separately if the constraints conflict.
        let scale = match (auto_w, auto_h) {
            (true, true) => (max_w / rect.width)
                .min(max_h / rect.height)
                .min(1.)
                .max(min_w / rect.width)
                .max(min_h / rect.height),
            (true, false) => rect.height.clamp(min_h, max_h) / rect.height,
            (false, true) => rect.width.clamp(min_w, max_w) / rect.width,
            _ => 1.,
        };
        rect.width *= scale;
        rect.height *= scale;
    }
    rect.width = rect.width.clamp(min_w, max_w);
    rect.height = rect.height.clamp(min_h, max_h);
}

fn image_width_delta(
    child: &LayoutBox,
    height: f32,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> f32 {
    let mut rect = child.dimensions.content;
    if child.style.is_iframe {
        return 0.;
    }
    if let Some(cs) = style_of(child, styles) {
        // A definite block size can supply an intrinsic inline size
        // through a replaced element's natural aspect ratio.
        if height > 0. && cs.width.is_none() && cs.width_pct.is_none() {
            if let Some((pct, ratio)) = cs.height_pct.zip(child.style.auto_image_ratio) {
                rect.height = (pct * height + cs.height_pct_offset).max(0.);
                rect.width = rect.height * ratio;
            }
        }
        // Intrinsic sizing has no definite basis for percentage width maxima.
        limit_image_size(
            &mut rect,
            cs,
            child.max_width(cs),
            child.style.independent_image_axes,
            0.,
            height,
        );
    }
    rect.width - child.dimensions.content.width
}

/// Estimate the intrinsic content width of a box: explicit width if set, else the widest line
/// of text it would produce laid out unconstrained (max-content), plus its descendants' needs.
/// Used by inline-block (to size atomically) and flex (content base size).
pub(crate) fn intrinsic_width(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> f32 {
    intrinsic_width_for(boxx, styles, measurer, false)
}

/// Only row flex containers have separate min/max contributions here.
pub(crate) fn is_flex_row(cs: &style::ComputedStyle) -> bool {
    matches!(
        cs.display,
        style::Display::Flex | style::Display::InlineFlex
    ) && matches!(
        cs.flex_direction,
        style::FlexDirection::Row | style::FlexDirection::RowReverse
    ) && cs.writing_mode == style::WritingMode::HorizontalTb
}

/// Determine a row item's border-box contribution before distributing free
/// space. The flex basis bounds the size only along an inflexible direction.
fn row_contribution(
    item: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    preferred: f32,
    minimum: bool,
) -> f32 {
    let Some(cs) = style_of(item, styles) else {
        return preferred;
    };
    if matches!(item.content, BoxContent::Text(_)) {
        return preferred;
    }
    let d = item.dimensions;
    let edges = d.padding.left + d.padding.right + d.border.left + d.border.right;
    let outer = |size: f32| {
        if cs.box_sizing == style::BoxSizing::BorderBox {
            size.max(edges)
        } else {
            size + edges
        }
    };
    let specified = explicit_width(item, styles).map(outer);
    let preferred = specified.unwrap_or(preferred);
    let basis = cs.flex_basis.map(outer).unwrap_or(preferred);
    let min_content =
        if minimum || (cs.flex_basis.is_some() && cs.min_width.is_none() && cs.flex_grow == 0.) {
            if matches!(item.content, BoxContent::Image(_) | BoxContent::Widget(_))
                || item.style.white_space == style::WhiteSpace::Nowrap
            {
                preferred
            } else {
                crate::table::cell_min_content_width(item, styles, measurer)
            }
        } else {
            edges
        };
    let mut contribution = if minimum {
        min_content.max(specified.unwrap_or(0.))
    } else {
        preferred
    };
    if cs.flex_grow == 0. {
        contribution = contribution.min(basis);
    }
    if cs.flex_shrink == 0. {
        contribution = contribution.max(basis);
    }
    if cs.min_width.is_none() && !cs.overflow_scrollport {
        contribution = contribution.max(min_content.min(specified.unwrap_or(f32::INFINITY)));
    }
    if let Some(style::SizeConstraint::Px(max)) = item.max_width(cs) {
        contribution = contribution.min(outer(max));
    }
    if let Some(style::SizeConstraint::Px(min)) = cs.min_width {
        contribution = contribution.max(outer(min));
    }
    contribution
}

pub(crate) fn definite_min_border_width(
    child: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> f32 {
    let Some(cs) = style_of(child, styles) else {
        return 0.;
    };
    let Some(style::SizeConstraint::Px(min)) = cs.min_width else {
        return 0.;
    };
    let d = child.dimensions;
    let edges = d.padding.left + d.padding.right + d.border.left + d.border.right;
    if cs.box_sizing == style::BoxSizing::BorderBox {
        min.max(edges)
    } else {
        min + edges
    }
}

pub(crate) fn intrinsic_width_for(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    minimum: bool,
) -> f32 {
    if let Some(cs) = style_of(boxx, styles) {
        if cs.contain_width && explicit_width(boxx, styles).is_none() {
            let p = boxx.dimensions.padding;
            let b = boxx.dimensions.border;
            return cs.contain_intrinsic_width.unwrap_or(0.0) + p.left + p.right + b.left + b.right;
        }
    }
    if matches!(boxx.content, BoxContent::Image(_)) {
        return boxx.dimensions.border_box().width + image_width_delta(boxx, 0., styles);
    }
    if matches!(boxx.content, BoxContent::Widget(_)) {
        return boxx.dimensions.border_box().width;
    }
    // Sum of own horizontal padding/border, plus the max child requirement.
    let p = boxx.dimensions.padding;
    let b = boxx.dimensions.border;
    let edges = p.left + p.right + b.left + b.right;

    if let Some(w) = explicit_width(boxx, styles) {
        return if style_of(boxx, styles)
            .is_some_and(|cs| cs.box_sizing == style::BoxSizing::BorderBox)
        {
            w.max(edges)
        } else {
            w + edges
        };
    }
    // Intrinsic widths include reserved scrollbar space. A definite
    // width above already includes it within the specified box.
    let edges = if boxx.style.clips_overflow {
        style_of(boxx, styles).map_or(edges, |s| {
            let gutters = s.scrollbar_gutters(false, boxx.style.auto_scrollbar);
            edges + gutters.left + gutters.right
        })
    } else {
        edges
    };
    // A fixed count with automatic column widths reserves the
    // intrinsic size of one column per track plus intervening gutters.
    if let Some((cs, count)) = style_of(boxx, styles)
        .filter(|cs| {
            (!minimum || cs.column_width.is_none())
                && !matches!(
                    cs.display,
                    style::Display::Grid
                        | style::Display::InlineGrid
                        | style::Display::Flex
                        | style::Display::InlineFlex
                )
        })
        .and_then(|cs| Some((cs, cs.column_count?)))
        .filter(|(cs, _)| {
            cs.column_width.is_some() || cs.writing_mode == style::WritingMode::HorizontalTb
        })
    {
        let count = count.max(1) as f32;
        // A preferred column width cannot shrink an unbreakable
        // contribution when computing the multicol max-content width.
        let measure_min = minimum || cs.column_width.is_some();
        let width = boxx
            .children
            .iter()
            .filter(|child| {
                !is_out_of_flow(child, styles)
                    && !style_of(child, styles).is_some_and(|s| s.column_span_all)
            })
            .map(|child| {
                let m = child.dimensions.margin;
                intrinsic_width_for(child, styles, measurer, measure_min) + m.left + m.right
            })
            .fold(cs.column_width.unwrap_or_default(), f32::max);
        let gap = if cs.column_gap_normal {
            cs.font_size
        } else {
            cs.column_gap
        };
        let preferred = width * count + (count - 1.) * gap;
        let spanner = boxx
            .children
            .iter()
            .filter(|c| {
                !is_out_of_flow(c, styles) && style_of(c, styles).is_some_and(|s| s.column_span_all)
            })
            .map(|child| intrinsic_width(child, styles, measurer))
            .fold(0., f32::max);
        return edges + preferred.max(spanner);
    }
    if let Some(w) = boxx.editor_width(measurer) {
        return w + edges;
    }
    if let Some(width) = boxx.select_width.filter(|_| !boxx.style.vertical_flow) {
        return edges + width;
    }

    // A text input's preferred width is stable across placeholder, value
    // and focus changes. Reserve a wide final glyph and the search clear button.
    if let Some(size) = boxx.input_inline_size(measurer) {
        return edges + size;
    }

    // Fixed tracks contribute their own breadth even when their items are
    // empty or overflow. In a vertical grid the rows run along physical x.
    if let Some(cs) = style_of(boxx, styles)
        .filter(|s| matches!(s.display, style::Display::Grid | style::Display::InlineGrid))
    {
        if cs.grid_lanes
            && cs.writing_mode != style::WritingMode::HorizontalTb
            && !cs.grid_template_columns.is_empty()
            && cs.grid_template_rows.is_empty()
            && !cs
                .extra_properties
                .get("grid-lanes-direction")
                .is_some_and(|v| v.starts_with("row"))
        {
            // In vertical column lanes the packing axis is physical x.
            if let Some(width) = crate::grid::intrinsic_row_lane_width(
                boxx,
                cs,
                cs.grid_template_columns.len(),
                styles,
                measurer,
                minimum,
            ) {
                return edges + width;
            }
        }
        // A vertical row-flow grid fills its inherited columns before
        // adding implicit rows along the physical width.
        if !cs.grid_lanes
            && cs.writing_mode != style::WritingMode::HorizontalTb
            && cs
                .grid_template_rows
                .iter()
                .all(|t| matches!(t, style::TrackSize::Auto))
            && cs
                .extra_properties
                .get("grid-template-columns")
                .is_some_and(|v| v.starts_with("subgrid"))
            && !cs
                .extra_properties
                .get("grid-auto-flow")
                .is_some_and(|v| v.starts_with("column"))
        {
            let rows = crate::grid::placement_to_cell(cs.grid_row, style::MAX_GRID_TRACKS).1;
            let mut items = boxx
                .children
                .iter()
                .filter(|c| !is_out_of_flow(c, styles))
                .collect::<Vec<_>>();
            items.sort_by_key(|c| style_of(c, styles).map_or(0, |s| s.order));
            return edges
                + crate::grid::intrinsic_flow_columns(&items, cs, rows, minimum, styles, measurer);
        }
        let (tracks, gap) = if cs.writing_mode == style::WritingMode::HorizontalTb {
            (&cs.grid_template_columns, cs.column_gap)
        } else {
            (&cs.grid_template_rows, cs.row_gap)
        };
        if !tracks.is_empty() {
            // In vertical writing modes logical row contributions
            // determine the physical intrinsic width. Row flow fills
            // the available columns before advancing to another row.
            let column_flow = cs
                .extra_properties
                .get("grid-auto-flow")
                .is_some_and(|v| v.starts_with("column"));
            let columns = cs.grid_template_columns.len();
            if cs.writing_mode != style::WritingMode::HorizontalTb
                && !cs.grid_lanes
                && (column_flow || columns > 0 && boxx.children.len() <= tracks.len() * columns)
                && tracks.iter().all(|t| {
                    matches!(
                        t,
                        style::TrackSize::MinContent
                            | style::TrackSize::MaxContent
                            | style::TrackSize::Auto
                    )
                })
                && boxx.children.iter().all(|child| {
                    style_of(child, styles)
                        .is_none_or(|s| s.grid_column.is_none() && s.grid_row.is_none())
                })
            {
                let mut widths = vec![0f32; tracks.len()];
                for (i, child) in boxx
                    .children
                    .iter()
                    .filter(|c| !is_out_of_flow(c, styles))
                    .enumerate()
                {
                    let row = if column_flow {
                        i % tracks.len()
                    } else {
                        i / columns
                    };
                    let m = child.dimensions.margin;
                    let min = tracks[row] == style::TrackSize::MinContent
                        || minimum && tracks[row] == style::TrackSize::Auto;
                    let width = intrinsic_width_for(child, styles, measurer, min);
                    widths[row] = widths[row].max(width + m.left + m.right);
                }
                return edges + widths.iter().sum::<f32>() + gap * (tracks.len() - 1) as f32;
            }
            // The fixed list alone can omit implicit columns created by
            // items placed beyond an intrinsic auto-repeat.
            if cs.width_fit_content
                && cs.writing_mode == style::WritingMode::HorizontalTb
                && cs.grid_patterns[0]
                    .as_ref()
                    .is_some_and(|p| p.repeat.is_some())
            {
                if let Some(width) =
                    crate::grid::intrinsic_columns(boxx, cs, styles, measurer, minimum)
                {
                    return edges + width;
                }
            }
            // With indefinite available space, the largest base size
            // divided by its flex factor sets the common flex fraction.
            // A factor below one is treated as one for this calculation.
            if tracks
                .iter()
                .any(|t| matches!(t,style::TrackSize::MinFr(min,_) if *min>0.))
                && tracks
                    .iter()
                    .all(|t| matches!(t, style::TrackSize::MinFr(..) | style::TrackSize::Px(_)))
                && cs.grid_patterns[0]
                    .as_ref()
                    .is_none_or(|p| p.repeat.is_none())
            {
                let fraction = if minimum {
                    0.
                } else {
                    tracks
                        .iter()
                        .map(|t| match t {
                            style::TrackSize::MinFr(min, f) => min / f.max(1.),
                            _ => 0.,
                        })
                        .fold(0f32, f32::max)
                };
                let width = tracks
                    .iter()
                    .map(|t| match t {
                        style::TrackSize::MinFr(min, f) => min.max(fraction * f),
                        style::TrackSize::Px(v) => *v,
                        _ => unreachable!(),
                    })
                    .sum::<f32>();
                return edges + width + gap * (tracks.len() - 1) as f32;
            }
            if let Some(width) = tracks
                .iter()
                .map(|t| match &crate::grid::font_track(*t, cs, measurer) {
                    style::TrackSize::Px(w) => Some(*w),
                    // Under a min-content constraint a fixed track minimum
                    // does not grow to accommodate a spanning item.
                    style::TrackSize::MinAuto(min) if minimum => Some(*min),
                    style::TrackSize::FixedRange(min, max) => Some(
                        if minimum && cs.writing_mode == style::WritingMode::HorizontalTb {
                            *min
                        } else {
                            max.max(*min)
                        },
                    ),
                    _ => None,
                })
                .sum::<Option<f32>>()
            {
                return edges + width + gap * (tracks.len() - 1) as f32;
            }
        }
    }

    if let Some(cs) = style_of(boxx, styles).filter(|cs| {
        cs.grid_lanes
            || (matches!(
                cs.display,
                style::Display::Grid | style::Display::InlineGrid
            ) && (cs.grid_template_columns == [style::TrackSize::Auto]
                || cs
                    .grid_template_columns
                    .iter()
                    .any(|t| matches!(t, style::TrackSize::Pct(_)))))
            || (cs.display == style::Display::InlineGrid
                && cs.grid_template_columns.iter().any(|t| {
                    matches!(
                        t,
                        style::TrackSize::Fr(_)
                            | style::TrackSize::AutoCapped(_)
                            | style::TrackSize::MinContent
                            | style::TrackSize::MaxContent
                    )
                })
                && !cs
                    .extra_properties
                    .get("grid-auto-flow")
                    .is_some_and(|v| v.starts_with("column")))
            || ((cs.display == style::Display::InlineGrid
                || (cs.display == style::Display::Grid && cs.width_fit_content))
                && boxx
                    .children
                    .iter()
                    .any(|item| style_of(item, styles).is_some_and(|s| s.grid_column.is_some())))
    }) {
        if let Some(width) = crate::grid::intrinsic_columns(boxx, cs, styles, measurer, minimum) {
            return edges + width;
        }
    }

    // Anonymous flex and grid text items inherit their writing mode
    // from the container and have no computed style of their own.
    if matches!(boxx.content, BoxContent::Anonymous) && boxx.style.vertical_flow {
        return vertical_block_size(boxx, styles, measurer) + edges;
    }

    // Vertical writing mode: the physical width is the BLOCK size — the sum of the (unwrapped) line
    // heights — not the inline text width. Mirror the vertical branch of `layout_inline_children` so
    // the flex cross size and the laid-out box agree.
    if matches!(
        style_of(boxx, styles).map(|cs| cs.writing_mode),
        Some(mode) if mode != style::WritingMode::HorizontalTb
    ) {
        // Flex, grid, table and multicol containers arrange their
        // children independently of ordinary block stacking.
        if style_of(boxx, styles).is_some_and(|s| {
            matches!(
                s.display,
                style::Display::Block | style::Display::InlineBlock
            ) && s.column_count.is_none_or(|n| n <= 1)
        }) && boxx.children.iter().all(|child| {
            is_out_of_flow(child, styles)
                || (matches!(child.content, BoxContent::Block)
                    && !child_is_inline_level(child, styles))
        }) {
            // Block siblings stack horizontally. Sum their physical widths
            // including borders, while collapsing adjoining block margins.
            let mut pending = CollapsingMargin::default();
            let mut size = 0.;
            let rl = style_of(boxx, styles)
                .unwrap()
                .writing_mode
                .block_reversed();
            for child in boxx
                .children
                .iter()
                .filter(|child| !is_out_of_flow(child, styles))
            {
                let m = child.dimensions.margin;
                let (start, end) = if rl {
                    (m.right, m.left)
                } else {
                    (m.left, m.right)
                };
                pending.add(start);
                size += pending.value() + intrinsic_width_for(child, styles, measurer, minimum);
                pending.replace(end);
            }
            return edges + (size + pending.value()).max(0.);
        }
        return edges + vertical_block_size(boxx, styles, measurer);
    }

    // An auto-sized grid contributes the widest item
    // in each column, not just the largest child across the whole grid.
    if let Some(cs) = style_of(boxx, styles).filter(|cs| {
        matches!(
            cs.display,
            style::Display::Grid | style::Display::InlineGrid
        ) && (cs.grid_template_columns.len() > 1
            || cs
                .extra_properties
                .get("grid-auto-flow")
                .is_some_and(|v| v.starts_with("column")))
            && cs
                .grid_template_columns
                .iter()
                .all(|t| *t == style::TrackSize::Auto)
            && !cs.grid_lanes
            && cs.grid_areas.is_none()
    }) {
        let mut items = boxx
            .children
            .iter()
            .filter(|c| !is_out_of_flow(c, styles))
            .collect::<Vec<_>>();
        let column_flow = cs
            .extra_properties
            .get("grid-auto-flow")
            .is_some_and(|v| v.starts_with("column"));
        if items.iter().all(|item| {
            matches!(
                item.content,
                BoxContent::Block | BoxContent::Image(_) | BoxContent::Widget(_)
            ) && style_of(item, styles).is_some_and(|s| {
                if column_flow {
                    cs.grid_auto_columns
                        .iter()
                        .all(|t| *t == style::TrackSize::Auto)
                        || crate::grid::placement_to_cell(
                            s.grid_column,
                            cs.grid_template_columns.len(),
                        )
                        .1 == 1
                } else {
                    s.grid_column.is_none() && s.grid_row.is_none()
                }
            })
        }) {
            items.sort_by_key(|item| style_of(item, styles).map_or(0, |s| s.order));
            let rows = if cs
                .extra_properties
                .get("grid-template-rows")
                .is_some_and(|v| v.starts_with("subgrid"))
            {
                crate::grid::placement_to_cell(cs.grid_row, style::MAX_GRID_TRACKS).1
            } else {
                cs.grid_template_rows.len().max(1)
            };
            if column_flow {
                return edges
                    + crate::grid::intrinsic_flow_columns(
                        &items, cs, rows, minimum, styles, measurer,
                    );
            }
            let count = cs.grid_template_columns.len();
            let mut widths = vec![0f32; count];
            for (i, item) in items.into_iter().enumerate() {
                let m = item.dimensions.margin;
                let size = if minimum {
                    crate::table::cell_min_content_width(item, styles, measurer)
                } else {
                    intrinsic_width(item, styles, measurer)
                };
                let size = size.max(crate::grid::item_min_width(item, styles));
                let col = i % count;
                widths[col] = widths[col].max(size + m.left + m.right);
            }
            return edges + widths.iter().sum::<f32>() + cs.column_gap * (widths.len() - 1) as f32;
        }
    }

    // Flex items contribute separately, even when their original display
    // was inline. A column stacks them instead of concatenating their text.
    if let Some(cs) = style_of(boxx, styles) {
        if matches!(
            cs.display,
            style::Display::Flex | style::Display::InlineFlex
        ) {
            let row = matches!(
                cs.flex_direction,
                style::FlexDirection::Row | style::FlexDirection::RowReverse
            );
            let height = cs.height.filter(|_| row).map(|h| {
                let d = boxx.dimensions;
                if cs.box_sizing == style::BoxSizing::BorderBox {
                    (h - d.padding.top - d.padding.bottom - d.border.top - d.border.bottom).max(0.)
                } else {
                    h
                }
            });
            let mut width = edges;
            let mut first = true;
            for item in &boxx.children {
                if is_out_of_flow(item, styles) {
                    continue;
                }
                let contribution = match &item.content {
                    BoxContent::Text(text) => {
                        let text = text.trim_matches(|c: char| c.is_ascii_whitespace());
                        if text.is_empty() {
                            continue;
                        }
                        let s = &item.style;
                        run_width(measurer, text, s)
                    }
                    _ => {
                        if let Some((width, _)) = crate::flex::flex_image_size(item, styles, height)
                        {
                            let d = item.dimensions;
                            width
                                + d.padding.left
                                + d.padding.right
                                + d.border.left
                                + d.border.right
                        } else {
                            intrinsic_width(item, styles, measurer)
                        }
                    }
                };
                let margin = item.dimensions.margin;
                let outer = contribution + margin.left + margin.right;
                if !row {
                    width = width.max(edges + outer);
                    continue;
                }
                let outer = row_contribution(item, styles, measurer, contribution, minimum)
                    + margin.left
                    + margin.right;
                if minimum && cs.flex_wrap != style::FlexWrap::NoWrap {
                    width = width.max(edges + outer);
                    continue;
                }
                if !first {
                    width += cs.column_gap;
                }
                first = false;
                width += outer;
            }
            return width;
        }
    }

    // A shrink-to-fit ancestor needs the sum of column contributions,
    // even when the rows sit inside separate row groups.
    if style_of(boxx, styles).is_some_and(|s| {
        s.display == style::Display::Table || s.display_detail == Some("inline-table")
    }) || crate::table::wraps_rows(boxx, styles)
    {
        return edges + crate::table::intrinsic_grid_width(boxx, styles, measurer, minimum);
    }

    // Percentages have an indefinite basis for intrinsic sizing. An absolute
    // indent contributes only to the first formatted line.
    let indent = style_of(boxx, styles)
        .filter(|_| matches!(boxx.content, BoxContent::Block))
        .and_then(|cs| cs.text_indent.resolve_px(0.))
        .unwrap_or(0.);
    edges
        + boxx
            .children
            .split(|child| {
                matches!(child.content, BoxContent::LineBreak)
                    || matches!(&child.content, BoxContent::Text(t) if t == "\u{2028}")
            })
            .enumerate()
            .map(|(index, line)| {
                intrinsic_line_width(
                    line,
                    boxx,
                    styles,
                    measurer,
                    if index == 0 { indent } else { 0. },
                    minimum,
                )
            })
            .fold(0., f32::max)
}

pub(crate) fn intrinsic_line_width(
    children: &[LayoutBox],
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    indent: f32,
    minimum: bool,
) -> f32 {
    // Walk in source order so a pending space can cross an inline wrapper
    // and be consumed by either a word or an atomic inline, just as in line filling.
    // Indentation belongs to the first formatted line. Floats and positioned
    // children alone do not create one.
    let parent = &boxx.style;
    let height = explicit_height(boxx, styles).unwrap_or(0.);
    let rtl_override = crate::bidi::rtl_override(style_of(boxx, styles));
    let mut pending_indent = indent;
    let mut max_inline = 0.0f32;
    let wrap = minimum
        && !matches!(
            parent.white_space,
            style::WhiteSpace::Pre | style::WhiteSpace::Nowrap
        );
    let mut max_block = 0.0f32;
    let mut words = Vec::new();
    let mut pending = vec![(children.iter(), 0.)];
    let mut opening_edge = 0.;
    let mut previous = None;
    let mut separator: Option<&PaintStyle> = None;
    let mut has_item = false;
    let mut after_atomic = false;
    let measure = |text: &str, s: &PaintStyle| run_width(measurer, text, s);
    // A child contributes its constrained border box to its parent's
    // preferred width. Percentage limits still have an indefinite basis.
    let contribution = |child: &LayoutBox| {
        let mut width = style_of(child, styles)
            .filter(|cs| {
                matches!(
                    cs.display,
                    style::Display::Grid | style::Display::InlineGrid
                ) && explicit_width(child, styles).is_none()
                    && !cs.contain_width
            })
            .and_then(|cs| crate::grid::fixed_implicit_width(child, cs, height, styles, measurer))
            .map(|width| {
                let d = child.dimensions;
                width + d.padding.left + d.padding.right + d.border.left + d.border.right
            })
            .unwrap_or_else(|| intrinsic_width(child, styles, measurer));
        if let Some(cs) = style_of(child, styles) {
            if let Some(style::SizeConstraint::Px(max)) = child.max_width(cs) {
                let d = child.dimensions;
                let edges = d.padding.left + d.padding.right + d.border.left + d.border.right;
                let limit = if cs.box_sizing == style::BoxSizing::BorderBox {
                    max.max(edges)
                } else {
                    max + edges
                };
                width = width.min(limit);
            }
        }
        width.max(definite_min_border_width(child, styles))
    };
    let (mut left, mut right) = (0.0f32, 0.0f32);
    // Only floats on the first band compete with the unwrapped line.
    // A clearing float starts a later band even if the text follows it.
    let mut first_band = None;
    while let Some((iter, closing_edge)) = pending.last_mut() {
        let Some(child) = iter.next() else {
            max_inline += *closing_edge;
            pending.pop();
            continue;
        };
        // A generated label can share its control's node for hit testing.
        // Measure the text run before consulting the element's float or position.
        if matches!(child.content, BoxContent::Text(_)) {
            words.clear();
            collect_inline_words(std::slice::from_ref(child), &mut words, &|_| false);
            // A whitespace-only inline still separates the preceding and
            // following words, including preserved runs in adjacent spans.
            if words.is_empty()
                && has_item
                && matches!(&child.content,
                BoxContent::Text(text) if text.starts_with([' ', '\t', '\n', '\r']))
            {
                separator.get_or_insert(&child.style);
            }
            for word in &words {
                let text = crate::bidi::measurement_text(&word.text, rtl_override);
                if text.is_empty() {
                    if has_item && (word.leads_space || word.ends_space) {
                        separator.get_or_insert(&child.style);
                    }
                    continue;
                }
                max_inline += std::mem::take(&mut pending_indent);
                // Hyphens and ideographs can provide a break within a
                // source word or across a nested inline boundary.
                let soft_break =
                    wrap && !matches!(
                        word.style.white_space,
                        style::WhiteSpace::Pre | style::WhiteSpace::Nowrap
                    ) && previous.is_some_and(|(before, last)| {
                        text.chars().next().is_some_and(|next| {
                            crate::linebreak::can_break_between(
                                before,
                                last,
                                next,
                                word.style.word_break,
                            )
                        })
                    });
                if wrap
                    && has_item
                    && (after_atomic || word.leads_space || separator.is_some() || soft_break)
                {
                    max_block = max_block.max(max_inline);
                    max_inline = 0.;
                } else if has_item && (word.leads_space || separator.is_some()) {
                    max_inline += measure(" ", separator.unwrap_or(&word.style));
                }
                max_inline += std::mem::take(&mut opening_edge);
                if wrap {
                    let mut end = text.chars().rev();
                    previous = end.next().map(|last| (end.next(), last));
                }
                if text.contains('\t') && word.style.white_space.preserves_spaces() {
                    for part in text.split_inclusive('\t') {
                        max_inline += measure(part.trim_end_matches('\t'), &word.style);
                        if part.ends_with('\t') {
                            max_inline +=
                                crate::inline::tab_advance(boxx, styles, measurer, max_inline);
                        }
                    }
                } else {
                    max_inline += measure(&text, &word.style);
                }
                has_item = true;
                after_atomic = false;
                separator = word.ends_space.then_some(&child.style);
            }
            continue;
        }
        if is_out_of_flow(child, styles) {
            continue;
        }
        // A forced break inside a nested inline ends the current line just
        // like a direct child break. Keep walking the enclosing wrappers.
        if matches!(child.content, BoxContent::LineBreak) {
            max_block = max_block.max(max_inline);
            max_inline = 0.;
            separator = None;
            has_item = false;
            after_atomic = false;
            (left, right) = (0., 0.);
            continue;
        }
        let side = float_of(child, styles);
        if side != style::Float::None {
            let clear = clear_of(child, styles);
            if (left > 0. && matches!(clear, style::Clear::Left | style::Clear::Both))
                || (right > 0. && matches!(clear, style::Clear::Right | style::Clear::Both))
            {
                first_band.get_or_insert(left + right);
            }
            match clear {
                style::Clear::Left => left = 0.,
                style::Clear::Right => right = 0.,
                style::Clear::Both => (left, right) = (0., 0.),
                style::Clear::None => {}
            }
            let margin = child.dimensions.margin;
            let width = contribution(child) + margin.left + margin.right;
            // An empty zero-height float does not exclude later floats
            // from this band. It still contributes its own width.
            if child.children.is_empty()
                && matches!(child.content, BoxContent::Block)
                && child.dimensions.margin_box().height == 0.
                && style_of(child, styles).is_some_and(|cs| {
                    cs.height.unwrap_or(0.) == 0.
                        && cs.height_pct.is_none()
                        && cs.min_height.is_none()
                        && cs.aspect_ratio.is_none()
                })
            {
                max_block = max_block.max(left + right + width);
                continue;
            }
            if side == style::Float::Left {
                left += width;
            } else {
                right += width;
            }
            max_block = max_block.max(left + right);
            continue;
        }
        let atomic = matches!(
            display_of(child, styles),
            style::Display::InlineBlock | style::Display::InlineFlex | style::Display::InlineGrid
        ) || matches!(child.content, BoxContent::Caret)
            || (matches!(child.content, BoxContent::Image(_)) && !image_is_block(child, styles));
        if atomic || matches!(child.content, BoxContent::Anonymous) {
            max_inline += std::mem::take(&mut pending_indent);
        }
        if atomic {
            if wrap && has_item {
                max_block = max_block.max(max_inline);
                max_inline = 0.;
            } else if let Some(font) = separator {
                max_inline += measure(" ", font);
            }
            max_inline += std::mem::take(&mut opening_edge);
            previous = None;
            separator = child.trailing_space.then_some(parent);
            has_item = true;
            after_atomic = true;
        }
        match child.content {
            BoxContent::Image(_) => {
                let width =
                    child.dimensions.margin_box().width + image_width_delta(child, height, styles);
                if image_is_block(child, styles) {
                    max_block = max_block.max(width);
                } else {
                    max_inline += width;
                }
            }
            BoxContent::Caret => max_inline += child.dimensions.margin_box().width,
            _ if matches!(
                display_of(child, styles),
                style::Display::InlineBlock
                    | style::Display::InlineFlex
                    | style::Display::InlineGrid
            ) =>
            {
                let width = contribution(child);
                // Atomic inlines occupy their margin box on the line.
                let margin = child.dimensions.margin;
                max_inline += width + margin.left + margin.right;
            }
            BoxContent::Inline => {
                // The line builder attaches wrapper spacing to the first and last
                // fragments. Reserve both edges once in the unwrapped width.
                let padding = child.dimensions.padding;
                let margin = child.dimensions.margin;
                let border = child.dimensions.border;
                let start = padding.left + margin.left + border.left;
                let end = padding.right + margin.right + border.right;
                if wrap && !child.children.is_empty() {
                    // The opening edge joins the first fragment after a
                    // potential break. The closing edge joins the last one.
                    opening_edge += start;
                    pending.push((child.children.iter(), end));
                } else {
                    max_inline += start + end;
                    pending.push((child.children.iter(), 0.));
                }
            }
            BoxContent::Anonymous => {
                // An anonymous line wrapper does not replace the containing
                // block for the percentage height of an inline image.
                max_inline += if height > 0. {
                    intrinsic_line_width(&child.children, boxx, styles, measurer, 0., minimum)
                } else {
                    contribution(child)
                };
                has_item = true;
            }
            BoxContent::Block => {
                max_block = max_block.max(max_inline + first_band.take().unwrap_or(left + right));
                max_inline = 0.;
                (left, right) = (0., 0.);
                // Use specified margins here so a previous layout's resolved auto
                // margins do not feed back into the next intrinsic measurement.
                let margins =
                    style_of(child, styles).map_or(0.0, |s| s.margin.left + s.margin.right);
                let width = contribution(child);
                max_block = max_block.max(width + margins);
            }
            _ => {}
        }
    }

    (max_inline + first_band.unwrap_or(left + right)).max(max_block)
}

/// Intrinsic physical width and first/last baseline distances from the
/// respective block edges of a vertical run of atomic inline boxes.
pub(crate) fn vertical_atomic_metrics(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> Option<(f32, f32, f32)> {
    let cs = style_of(boxx, styles)?;
    if cs.writing_mode == style::WritingMode::HorizontalTb {
        return None;
    }
    if cs.display == style::Display::Table {
        return crate::table::vertical_table_metrics(boxx, cs, styles, measurer);
    }
    // Forced column breaks put independent line stacks side by side.
    // A spanner ends the column set and starts its own block-level row.
    if cs.column_count.is_some_and(|n| n > 1) {
        let mut first = None;
        let mut last = 0f32;
        let mut offset = 0f32;
        let mut extent = 0f32;
        let mut previous_break = false;
        for item in boxx.children.iter().filter(|c| !is_out_of_flow(c, styles)) {
            let s = style_of(item, styles)?;
            if !s.column_span_all && extent > 0. && !previous_break && !s.break_before_column {
                return None;
            }
            let (width, start, end) = vertical_atomic_metrics(item, styles, measurer)?;
            if s.column_span_all {
                offset += extent;
                extent = 0.;
            }
            first.get_or_insert(offset + start);
            last = last.max(offset + width - end);
            if s.column_span_all {
                offset += width;
            } else {
                extent = extent.max(width);
            }
            previous_break = s.break_after_column;
        }
        let total = offset + extent;
        return Some((total, first?, total - last));
    }
    // An inline replaced element contributes its margin box to the
    // vertical line. A leading forced break adds a separate line strut.
    let (leading, image) = match boxx.children.as_slice() {
        [img] => (false, Some(img)),
        [br, img] if matches!(br.content, BoxContent::LineBreak) => (true, Some(img)),
        _ => (false, None),
    };
    if let Some(img) = image
        .filter(|img| matches!(img.content, BoxContent::Image(_)) && !image_is_block(img, styles))
    {
        let m = img.dimensions.margin;
        let width = intrinsic_width(img, styles, measurer) + m.left + m.right;
        let family = cs.font_family.as_deref();
        let line = cs
            .line_height
            .unwrap_or_else(|| measurer.line_height(cs.font_size, family));
        let sideways = cs.text_orientation == style::TextOrientation::Sideways;
        let under = if sideways {
            (line - cs.font_size) * 0.5 + cs.font_size * 0.2
        } else {
            line * 0.5
        };
        let distance = if img.style.vertical_align == style::VerticalAlign::Middle {
            (width - measurer.x_height(cs.font_size, cs.font_weight, family)) * 0.5
        } else if sideways {
            under
        } else {
            width * 0.5
        };
        let extent = width.max(line);
        let from_left = |x, w| {
            if cs.writing_mode.block_reversed() {
                w - x
            } else {
                x
            }
        };
        let start = from_left(distance.max(under), extent);
        let (size, first) = if leading {
            (line + extent, from_left(under, line))
        } else {
            (extent, start)
        };
        return Some((size, first, extent - start));
    }
    let atomic = |child: &LayoutBox| {
        if display_of(child, styles) != style::Display::InlineBlock {
            return None;
        }
        explicit_width(child, styles)?;
        let m = child.dimensions.margin;
        Some(intrinsic_width(child, styles, measurer) + m.left + m.right)
    };
    if let [child] = boxx.children.as_slice() {
        if let Some(w) = atomic(child) {
            return Some((w, w / 2., w / 2.));
        }
        // A scroll container exports its descendant's line baseline,
        // clamped to its own border box even for negative margins.
        if boxx.style.clips_overflow
            && cs.display == style::Display::Block
            && display_of(child, styles) == style::Display::Block
        {
            let d = &boxx.dimensions;
            let left = d.border.left + d.padding.left;
            let right = d.border.right + d.padding.right;
            let width = explicit_width(boxx, styles)?
                - if cs.box_sizing == style::BoxSizing::BorderBox {
                    left + right
                } else {
                    0.
                };
            let (extent, first, last) = vertical_atomic_metrics(child, styles, measurer)?;
            let inner = &child.dimensions;
            let (start, end, offset) = if cs.writing_mode.block_reversed() {
                (
                    right,
                    left,
                    inner.margin.right + inner.border.right + inner.padding.right,
                )
            } else {
                (
                    left,
                    right,
                    inner.margin.left + inner.border.left + inner.padding.left,
                )
            };
            let first = (offset + first).clamp(-start, width.max(0.) + end);
            let last = (width - offset - extent + last).clamp(-end, width.max(0.) + start);
            return Some((width.max(0.), first, last));
        }
    }
    if !matches!(
        cs.display,
        style::Display::Flex | style::Display::InlineFlex
    ) {
        // Forced line breaks start new vertical lines. Each line's
        // largest atomic margin box determines its block extent.
        let mut first = None;
        // The legend occupies the block-start border. Only its excess
        // shifts the first line, and it never supplies a line baseline.
        let mut legend_offset = 0f32;
        let mut content = boxx.children.as_slice();
        if boxx.is_fieldset {
            if let Some(legend) = content
                .iter()
                .find(|c| c.style.is_legend && !is_out_of_flow(c, styles))
            {
                let border = if cs.writing_mode.block_reversed() {
                    boxx.dimensions.border.right
                } else {
                    boxx.dimensions.border.left
                };
                let m = legend.dimensions.margin;
                legend_offset =
                    (intrinsic_width(legend, styles, measurer) + m.left + m.right - border).max(0.);
                // A block-level legend causes the remaining inline run to
                // be wrapped in an anonymous block during tree construction.
                let mut rest = content
                    .iter()
                    .filter(|c| !c.style.is_legend && !is_out_of_flow(c, styles));
                if let Some(wrapper) = rest
                    .next()
                    .filter(|c| matches!(c.content, BoxContent::Anonymous))
                {
                    if rest.next().is_some() {
                        return None;
                    }
                    content = &wrapper.children;
                }
            }
        }
        let mut last = 0f32;
        let mut width = 0f32;
        for line in content.split(|c| matches!(c.content, BoxContent::LineBreak)) {
            let mut extent = 0f32;
            for child in line.iter().filter(|c| !c.style.is_legend) {
                extent = extent.max(atomic(child)?);
            }
            if extent == 0. {
                return None;
            }
            first.get_or_insert(extent / 2.);
            last = extent / 2.;
            width += extent;
        }
        return Some((width + legend_offset, first? + legend_offset, last));
    }
    use style::FlexDirection::*;
    let row = matches!(cs.flex_direction, Row | RowReverse);
    let reverse = matches!(cs.flex_direction, RowReverse | ColumnReverse);
    let limit = if cs.flex_wrap == style::FlexWrap::NoWrap {
        None
    } else if row {
        cs.height
    } else {
        cs.width
    };
    let mut lines = Vec::new();
    let mut used = 0.;
    let mut shared = None;
    let main_gap = if row { cs.column_gap } else { cs.row_gap };
    let mut cross = 0f32;
    let mut first = None;
    let mut last = 0.;
    for item in boxx.children.iter().filter(|c| !is_out_of_flow(c, styles)) {
        let [child] = item.children.as_slice() else {
            return None;
        };
        let w = atomic(child)?;
        let main = if row {
            explicit_height(child, styles)?
        } else {
            w
        };
        if let Some(start) = first {
            if limit.is_some_and(|size| used + main_gap + main > size) {
                lines.push((used, cross, start, last, shared.take()));
                used = 0.;
                cross = 0.;
                first = None;
            } else {
                used += main_gap;
            }
        }
        first.get_or_insert(w);
        last = w;
        used += main;
        let margin = item.dimensions.margin;
        let outer = w + margin.left + margin.right;
        cross = cross.max(outer);
        let s = style_of(item, styles)?;
        let align = if s.align_self == style::AlignSelf::Auto {
            crate::flex::align_items_to_self(cs.align_items)
        } else {
            s.align_self
        };
        if row
            && matches!(
                align,
                style::AlignSelf::Baseline | style::AlignSelf::LastBaseline
            )
            && !s.margin_auto[1]
            && !s.margin_auto[3]
        {
            let start = if cs.writing_mode.block_reversed() {
                margin.right
            } else {
                margin.left
            };
            shared = Some(start + w / 2.);
        }
    }
    lines.push((used, cross, first?, last, shared));
    if cs.flex_wrap == style::FlexWrap::WrapReverse {
        lines.reverse();
    }
    let (used, _first_line, start, end, first_shared) = lines[0];
    let (last_used, last_line, last_start, last_end, last_shared) = *lines.last()?;
    let a = if reverse { end } else { start };
    let b = if reverse { last_start } else { last_end };
    if row {
        let width = lines.iter().map(|l| l.1).sum::<f32>() + cs.row_gap * (lines.len() - 1) as f32;
        Some((
            width,
            first_shared.unwrap_or(a / 2.),
            last_line - last_shared.unwrap_or(b / 2.),
        ))
    } else {
        let width = cs
            .width
            .unwrap_or_else(|| lines.iter().map(|l| l.0).fold(0., f32::max));
        let start_gap = if reverse { (width - used).max(0.) } else { 0. };
        let end_gap = if reverse {
            0.
        } else {
            (width - last_used).max(0.)
        };
        Some((width, start_gap + a / 2., end_gap + b / 2.))
    }
}

/// The block size (sum of per-line line-heights) of a vertical-writing-mode element's inline content,
/// lines split only by forced breaks (max-content, no wrapping). Mirrors the per-line `line.height`
/// summed by the vertical branch of [`inline::layout_inline_children`], so intrinsic sizing and the
/// laid-out box agree on a vertical box's physical width.
fn vertical_block_size(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> f32 {
    if let Some((width, _, _)) = vertical_atomic_metrics(boxx, styles, measurer) {
        return width;
    }
    fn lh_of(b: &LayoutBox, measurer: &dyn TextMeasurer) -> f32 {
        b.style.line_height.unwrap_or_else(|| {
            measurer.line_height(b.style.font_size, b.style.font_family.as_deref())
        })
    }
    fn walk(
        children: &[LayoutBox],
        styles: &HashMap<dom::NodeId, style::ComputedStyle>,
        lines: &mut Vec<f32>,
        measurer: &dyn TextMeasurer,
    ) {
        for c in children {
            if is_out_of_flow(c, styles) {
                continue;
            }
            match &c.content {
                // Block children stack along physical x. Their width is
                // independent of whether they contain any text runs.
                BoxContent::Block => {
                    let m = c.dimensions.margin;
                    lines.push(intrinsic_width(c, styles, measurer) + m.left + m.right);
                    lines.push(0.);
                }
                BoxContent::LineBreak => {
                    let cur = lines.last_mut().expect("at least one line");
                    *cur = cur.max(lh_of(c, measurer));
                    lines.push(0.0);
                }
                BoxContent::Text(_) | BoxContent::Marker(_) => {
                    let cur = lines.last_mut().expect("at least one line");
                    *cur = cur.max(lh_of(c, measurer));
                }
                // Recurse through inline wrappers (spans) so their text contributes to the line.
                _ => walk(&c.children, styles, lines, measurer),
            }
        }
    }
    let mut lines = vec![0.0f32];
    walk(&boxx.children, styles, &mut lines, measurer);
    lines.iter().filter(|&&h| h > 0.0).sum()
}

/// Alphabetic baseline of sideways text in an em-sized line box.
/// Use the same font metrics in inline and grid baseline groups.
pub(crate) fn sideways_ascent(size: f32, family: Option<&str>, measurer: &dyn TextMeasurer) -> f32 {
    if let Some((ascent, descent)) = measurer.font_extents(size, family) {
        ascent + (size - ascent - descent) * 0.5
    } else {
        measurer.line_baseline(size, family, Some(size))
    }
}
