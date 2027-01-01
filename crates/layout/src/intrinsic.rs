use crate::*;
use std::collections::HashMap;

// ---------------------------------------------------------------------------------------------
// Intrinsic sizing
// ---------------------------------------------------------------------------------------------

impl LayoutBox {
    /// Size the editing viewport independently of the value, placeholder and caret.
    pub(crate) fn textarea_width(&self, measurer: &dyn TextMeasurer) -> Option<f32> {
        let (cols, _) = self.textarea_grid?;
        let s = &self.style;
        let advance = run_width(
            measurer,
            "0",
            s.font_size,
            s.font_weight,
            s.letter_spacing,
            s.font_family.as_deref(),
        );
        Some(f32::from(cols) * advance.max(0.0))
    }

    pub(crate) fn textarea_height(&self, measurer: &dyn TextMeasurer) -> Option<f32> {
        let (_, rows) = self.textarea_grid?;
        let s = &self.style;
        let line = s
            .line_height
            .unwrap_or_else(|| measurer.line_height(s.font_size, s.font_family.as_deref()));
        Some(f32::from(rows) * line)
    }
}

pub(crate) fn limit_image_size(
    rect: &mut Rect,
    cs: &style::ComputedStyle,
    max_width: Option<style::SizeConstraint>,
    cb_width: f32,
    cb_height: f32,
) {
    let limit = |size: Option<style::SizeConstraint>, basis: f32| match size {
        Some(style::SizeConstraint::Px(px)) => px.max(0.),
        Some(limit) if basis > 0. => limit.resolve(basis),
        _ => f32::INFINITY,
    };
    let w = limit(max_width, cb_width);
    let h = limit(cs.max_height, cb_height);
    if cs.width.is_none() && cs.height.is_none() && rect.width > 0. && rect.height > 0. {
        let scale = (w / rect.width).min(h / rect.height).min(1.);
        rect.width *= scale;
        rect.height *= scale;
    } else {
        // A specified width can still be reduced by max-width. Resolve
        // auto height from that used width before applying max-height.
        if cs.height.is_none() && (cs.height_pct.is_none() || cb_height <= 0.) && rect.width > w {
            rect.height *= w / rect.width;
        }
        rect.width = rect.width.min(w);
        rect.height = rect.height.min(h);
    }
}

fn image_width_delta(
    child: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> f32 {
    let mut rect = child.dimensions.content;
    if child.style.is_iframe {
        return 0.;
    }
    if let Some(cs) = style_of(child, styles) {
        // Intrinsic sizing has no definite basis for percentage maxima.
        limit_image_size(&mut rect, cs, child.max_width(cs), 0., 0.);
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
        if cs.contain_width {
            let p = boxx.dimensions.padding;
            let b = boxx.dimensions.border;
            return cs.contain_intrinsic_width.unwrap_or(0.0) + p.left + p.right + b.left + b.right;
        }
    }
    if matches!(boxx.content, BoxContent::Image(_)) {
        return boxx.dimensions.border_box().width + image_width_delta(boxx, styles);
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
    // With both a preferred column width and count, max-content must
    // accommodate all the columns and their intervening gutters.
    if let Some((cs, width, count)) = style_of(boxx, styles)
        .filter(|cs| {
            !minimum
                && !matches!(
                    cs.display,
                    style::Display::Grid
                        | style::Display::InlineGrid
                        | style::Display::Flex
                        | style::Display::InlineFlex
                )
        })
        .and_then(|cs| Some((cs, cs.column_width?, cs.column_count?)))
    {
        let count = count.max(1) as f32;
        let preferred = width * count + (count - 1.) * cs.column_gap;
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
    if let Some(w) = boxx.textarea_width(measurer) {
        return w + edges;
    }
    if let Some(width) = boxx.select_width {
        return edges + width;
    }

    // A text input's preferred width is stable across placeholder, value
    // and focus changes. Reserve a wide final glyph and the search clear button.
    if let Some((columns, search)) = boxx.input_size {
        let s = &boxx.style;
        let advance = |text| {
            run_width(
                measurer,
                text,
                s.font_size,
                s.font_weight,
                s.letter_spacing,
                s.font_family.as_deref(),
            )
        };
        let digit = advance("0");
        return edges
            + f32::from(columns - 1) * digit
            + advance("W").max(digit)
            + if search { s.font_size } else { 0. };
    }

    // Fixed tracks contribute their own breadth even when their items are
    // empty or overflow. In a vertical grid the rows run along physical x.
    if let Some(cs) = style_of(boxx, styles)
        .filter(|s| matches!(s.display, style::Display::Grid | style::Display::InlineGrid))
    {
        let (tracks, gap) = if cs.writing_mode == style::WritingMode::HorizontalTb {
            (&cs.grid_template_columns, cs.column_gap)
        } else {
            (&cs.grid_template_rows, cs.row_gap)
        };
        if !tracks.is_empty() {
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
            if let Some(width) = tracks
                .iter()
                .map(|t| match &crate::grid::font_track(*t, cs, measurer) {
                    style::TrackSize::Px(w) => Some(*w),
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

    // Vertical writing mode: the physical width is the BLOCK size — the sum of the (unwrapped) line
    // heights — not the inline text width. Mirror the vertical branch of `layout_inline_children` so
    // the flex cross size and the laid-out box agree.
    if matches!(
        style_of(boxx, styles).map(|cs| cs.writing_mode),
        Some(mode) if mode != style::WritingMode::HorizontalTb
    ) {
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
                    crate::grid::placement_to_cell(s.grid_column, cs.grid_template_columns.len()).1
                        == 1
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
            let count = if column_flow {
                cs.grid_template_columns.len().max(1)
            } else {
                cs.grid_template_columns.len()
            };
            let mut widths = vec![0f32; count];
            let mut cursor = 0;
            for (i, item) in items.into_iter().enumerate() {
                let m = item.dimensions.margin;
                let size = if minimum {
                    crate::table::cell_min_content_width(item, styles, measurer)
                } else {
                    intrinsic_width(item, styles, measurer)
                };
                let size = size.max(crate::grid::item_min_width(item, styles));
                let col = if column_flow {
                    let s = style_of(item, styles);
                    crate::grid::placement_to_cell(
                        s.and_then(|s| s.grid_column),
                        cs.grid_template_columns.len(),
                    )
                    .0
                    .unwrap_or_else(|| {
                        crate::grid::next_auto_column(&mut cursor, s.and_then(|s| s.grid_row), rows)
                    })
                } else {
                    i % count
                };
                if col >= widths.len() {
                    widths.resize(col + 1, 0.);
                }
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
                        run_width(
                            measurer,
                            text,
                            s.font_size,
                            s.font_weight,
                            s.letter_spacing,
                            s.font_family.as_deref(),
                        )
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

    // A row group sized independently (e.g. as a flex item) contains rows
    // whose cells sit side by side. Reserve each column's widest contribution.
    if crate::table::wraps_rows(boxx, styles) {
        return edges + crate::table::row_group_width(boxx, styles, measurer);
    }

    // Forced breaks separate independent max-content contributions. Soft
    // wraps must remain disabled while finding the widest line.
    edges
        + boxx
            .children
            .split(|child| matches!(child.content, BoxContent::LineBreak))
            .map(|line| intrinsic_line_width(line, &boxx.style, styles, measurer))
            .fold(0., f32::max)
}

fn intrinsic_line_width(
    children: &[LayoutBox],
    parent: &PaintStyle,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> f32 {
    // Walk in source order so a pending space can cross an inline wrapper
    // and be consumed by either a word or an atomic inline, just as in line filling.
    let mut max_inline = 0.0f32;
    let mut max_block = 0.0f32;
    let mut words = Vec::new();
    let mut pending = vec![children.iter()];
    let mut separator: Option<&PaintStyle> = None;
    let mut has_item = false;
    let mut after_atomic = false;
    let measure = |text: &str, s: &PaintStyle| {
        run_width(
            measurer,
            text,
            s.font_size,
            s.font_weight,
            s.letter_spacing,
            s.font_family.as_deref(),
        )
    };
    let (mut left, mut right) = (0.0f32, 0.0f32);
    while let Some(iter) = pending.last_mut() {
        let Some(child) = iter.next() else {
            pending.pop();
            continue;
        };
        // A generated label can share its control's node for hit testing.
        // Measure the text run before consulting the element's float or position.
        if matches!(child.content, BoxContent::Text(_)) {
            words.clear();
            collect_inline_words(std::slice::from_ref(child), &mut words, &|_| false);
            for word in &words {
                if has_item && (word.leads_space || separator.is_some()) {
                    let font = if after_atomic {
                        separator.unwrap_or(&word.style)
                    } else {
                        &word.style
                    };
                    max_inline += measure(" ", font);
                }
                max_inline += measure(&word.text, &word.style);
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
            match clear_of(child, styles) {
                style::Clear::Left => left = 0.,
                style::Clear::Right => right = 0.,
                style::Clear::Both => (left, right) = (0., 0.),
                style::Clear::None => {}
            }
            let margin = child.dimensions.margin;
            let width = intrinsic_width(child, styles, measurer) + margin.left + margin.right;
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
        if atomic {
            if let Some(font) = separator {
                max_inline += measure(" ", font);
            }
            separator = child.trailing_space.then_some(parent);
            has_item = true;
            after_atomic = true;
        }
        match child.content {
            BoxContent::Image(_) => {
                let width = child.dimensions.margin_box().width + image_width_delta(child, styles);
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
                // Atomic inlines contribute at least their definite minimum border-box
                // size. Percentage minima have no definite basis during this pass.
                let mut width = intrinsic_width(child, styles, measurer);
                if let Some((cs, style::SizeConstraint::Px(min))) =
                    style_of(child, styles).and_then(|cs| cs.min_width.map(|min| (cs, min)))
                {
                    let d = &child.dimensions;
                    let extra = if cs.box_sizing == style::BoxSizing::BorderBox {
                        0.0
                    } else {
                        d.padding.left + d.padding.right + d.border.left + d.border.right
                    };
                    width = width.max(min + extra);
                }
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
                max_inline += padding.left
                    + padding.right
                    + margin.left
                    + margin.right
                    + border.left
                    + border.right;
                pending.push(child.children.iter());
            }
            BoxContent::Block | BoxContent::Anonymous => {
                (left, right) = (0., 0.);
                // Use specified margins here so a previous layout's resolved auto
                // margins do not feed back into the next intrinsic measurement.
                let margins =
                    style_of(child, styles).map_or(0.0, |s| s.margin.left + s.margin.right);
                let width = intrinsic_width(child, styles, measurer)
                    .max(definite_min_border_width(child, styles));
                max_block = max_block.max(width + margins);
            }
            _ => {}
        }
    }

    max_inline.max(max_block)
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
        let mut last = 0f32;
        let mut width = 0f32;
        for line in boxx
            .children
            .split(|c| matches!(c.content, BoxContent::LineBreak))
        {
            let mut extent = 0f32;
            for child in line {
                extent = extent.max(atomic(child)?);
            }
            if extent == 0. {
                return None;
            }
            first.get_or_insert(extent / 2.);
            last = extent / 2.;
            width += extent;
        }
        return Some((width, first?, last));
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
            if limit.is_some_and(|size| used + main > size) {
                lines.push((used, cross, start, last));
                used = 0.;
                cross = 0.;
                first = None;
            }
        }
        first.get_or_insert(w);
        last = w;
        used += main;
        cross = cross.max(w);
    }
    lines.push((used, cross, first?, last));
    if cs.flex_wrap == style::FlexWrap::WrapReverse {
        lines.reverse();
    }
    let (used, _first_line, start, end) = lines[0];
    let (last_used, last_line, last_start, last_end) = *lines.last()?;
    let a = if reverse { end } else { start };
    let b = if reverse { last_start } else { last_end };
    if row {
        let width = lines.iter().map(|l| l.1).sum();
        Some((width, a / 2., last_line - b / 2.))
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
