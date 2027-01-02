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

    // Vertical writing mode: the physical width is the BLOCK size — the sum of the (unwrapped) line
    // heights — not the inline text width. Mirror the vertical branch of `layout_inline_children` so
    // the flex cross size and the laid-out box agree.
    if matches!(
        style_of(boxx, styles).map(|cs| cs.writing_mode),
        Some(mode) if mode != style::WritingMode::HorizontalTb
    ) {
        if boxx.children.iter().all(|child| {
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
        return edges + vertical_block_size(boxx, measurer);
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
        if items.iter().all(|item| {
            matches!(
                item.content,
                BoxContent::Block | BoxContent::Image(_) | BoxContent::Widget(_)
            ) && style_of(item, styles)
                .is_some_and(|s| s.grid_column.is_none() && s.grid_row.is_none())
        }) {
            items.sort_by_key(|item| style_of(item, styles).map_or(0, |s| s.order));
            let column_flow = cs
                .extra_properties
                .get("grid-auto-flow")
                .is_some_and(|v| v.starts_with("column"));
            let rows = cs.grid_template_rows.len().max(1);
            let count = if column_flow {
                items
                    .len()
                    .div_ceil(rows)
                    .max(1)
                    .max(cs.grid_template_columns.len())
            } else {
                cs.grid_template_columns.len()
            };
            let mut widths = vec![0f32; count];
            for (i, item) in items.into_iter().enumerate() {
                let m = item.dimensions.margin;
                let size = if minimum {
                    crate::table::cell_min_content_width(item, styles, measurer)
                } else {
                    intrinsic_width(item, styles, measurer)
                };
                let size = size.max(crate::grid::item_min_width(item, styles));
                let col = if column_flow { i / rows } else { i % count };
                widths[col] = widths[col].max(size + m.left + m.right);
            }
            return edges + widths.iter().sum::<f32>() + cs.column_gap * (count - 1) as f32;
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

fn intrinsic_line_width(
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
        let mut width = intrinsic_width(child, styles, measurer);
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

/// The block size (sum of per-line line-heights) of a vertical-writing-mode element's inline content,
/// lines split only by forced breaks (max-content, no wrapping). Mirrors the per-line `line.height`
/// summed by the vertical branch of [`inline::layout_inline_children`], so intrinsic sizing and the
/// laid-out box agree on a vertical box's physical width.
fn vertical_block_size(boxx: &LayoutBox, measurer: &dyn TextMeasurer) -> f32 {
    fn lh_of(b: &LayoutBox, measurer: &dyn TextMeasurer) -> f32 {
        b.style.line_height.unwrap_or_else(|| {
            measurer.line_height(b.style.font_size, b.style.font_family.as_deref())
        })
    }
    fn walk(children: &[LayoutBox], lines: &mut Vec<f32>, measurer: &dyn TextMeasurer) {
        for c in children {
            match &c.content {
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
                _ => walk(&c.children, lines, measurer),
            }
        }
    }
    let mut lines = vec![0.0f32];
    walk(&boxx.children, &mut lines, measurer);
    lines.iter().filter(|&&h| h > 0.0).sum()
}
