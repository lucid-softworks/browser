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
    if matches!(boxx.content, BoxContent::Image(_) | BoxContent::Widget(_)) {
        return boxx.dimensions.border_box().width;
    }
    if let Some(w) = explicit_width(boxx, styles).or_else(|| boxx.textarea_width(measurer)) {
        let p = boxx.dimensions.padding;
        let b = boxx.dimensions.border;
        return w + p.left + p.right + b.left + b.right;
    }
    // Sum of own horizontal padding/border, plus the max child requirement.
    let p = boxx.dimensions.padding;
    let b = boxx.dimensions.border;
    let edges = p.left + p.right + b.left + b.right;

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

    // Vertical writing mode: the physical width is the BLOCK size — the sum of the (unwrapped) line
    // heights — not the inline text width. Mirror the vertical branch of `layout_inline_children` so
    // the flex cross size and the laid-out box agree.
    if matches!(
        style_of(boxx, styles).map(|cs| cs.writing_mode),
        Some(style::WritingMode::VerticalRl | style::WritingMode::VerticalLr)
    ) {
        return edges + vertical_block_size(boxx, measurer);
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
    // Gather all words in the subtree; the intrinsic (max-content) inline width is the sum of
    // word widths on a single unwrapped line for the longest text run. We approximate with the
    // widest single contiguous run of text.
    let mut max_inline = 0.0f32;
    let mut words: Vec<InlineWord> = Vec::new();
    // Atomic children contribute their own intrinsic width below, including their text.
    collect_inline_words(children, &mut words, &|child| {
        matches!(child.content, BoxContent::Inline)
            && !matches!(
                display_of(child, styles),
                style::Display::InlineBlock
                    | style::Display::InlineFlex
                    | style::Display::InlineGrid
            )
    });
    if !words.is_empty() {
        let mut line_w = 0.0f32;
        for (i, w) in words.iter().enumerate() {
            let fam = w.style.font_family.as_deref();
            let ww = run_width(
                measurer,
                &w.text,
                w.style.font_size,
                w.style.font_weight,
                w.style.letter_spacing,
                fam,
            );
            // Break-spaces segments already include their separating whitespace.
            let sp = if i == 0 || !w.leads_space {
                0.0
            } else {
                run_width(
                    measurer,
                    " ",
                    w.style.font_size,
                    w.style.font_weight,
                    w.style.letter_spacing,
                    fam,
                )
            };
            // Match line filling’s addition order. Combining the word and space first
            // can round the intrinsic width down by one floating-point step.
            line_w += sp;
            line_w += ww;
        }
        // The word list inserts spaces only between words. When a line
        // starts with an atomic inline, the first word can also have a
        // collapsed leading space, which line filling will charge.
        let mut after_atomic = false;
        for child in children {
            if is_out_of_flow(child, styles) {
                continue;
            }
            if let BoxContent::Text(text) = &child.content {
                if text.trim().is_empty() {
                    continue;
                }
                if after_atomic
                    && child.style.white_space != style::WhiteSpace::BreakSpaces
                    && text.starts_with([' ', '\n', '\r', '\t', '\x0c'])
                {
                    let s = &child.style;
                    line_w += run_width(
                        measurer,
                        " ",
                        s.font_size,
                        s.font_weight,
                        s.letter_spacing,
                        s.font_family.as_deref(),
                    );
                }
                break;
            }
            if float_of(child, styles) != style::Float::None
                || !matches!(
                    display_of(child, styles),
                    style::Display::InlineBlock
                        | style::Display::InlineFlex
                        | style::Display::InlineGrid
                )
            {
                break;
            }
            after_atomic = true;
        }
        max_inline = line_w;
    }

    // Word collection skips images and other atomic boxes. Look through
    // ordinary inline wrappers, stopping at independently sized boxes so
    // their descendants are counted only once.
    let mut max_block = 0.0f32;
    let mut pending = vec![children];
    while let Some(children) = pending.pop() {
        // Consecutive floats share a row at max-content width. Counting
        // only the widest one forces a shrink-to-fit parent to stack them.
        let (mut left, mut right) = (0.0f32, 0.0f32);
        let mut separator = false;
        for child in children {
            if is_out_of_flow(child, styles) {
                continue;
            }
            let side = float_of(child, styles);
            // Whitespace after an atomic inline is consumed by the next
            // in-flow inline on this line. Ignore indentation at the end.
            if side == style::Float::None {
                if separator && !matches!(child.content, BoxContent::Block | BoxContent::Anonymous)
                {
                    max_inline += run_width(
                        measurer,
                        " ",
                        parent.font_size,
                        parent.font_weight,
                        parent.letter_spacing,
                        parent.font_family.as_deref(),
                    );
                }
                separator = child.trailing_space;
            }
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
            match child.content {
                BoxContent::Image(_) => {
                    let width = child.dimensions.margin_box().width;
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
                    pending.push(&child.children);
                }
                BoxContent::Block | BoxContent::Anonymous => {
                    (left, right) = (0., 0.);
                    // Use specified margins here so a previous layout's resolved auto
                    // margins do not feed back into the next intrinsic measurement.
                    let margins =
                        style_of(child, styles).map_or(0.0, |s| s.margin.left + s.margin.right);
                    max_block = max_block.max(intrinsic_width(child, styles, measurer) + margins);
                }
                _ => {}
            }
        }
    }

    max_inline.max(max_block)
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
