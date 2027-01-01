use crate::*;
use std::collections::HashMap;
use std::rc::Rc;

// ---------------------------------------------------------------------------------------------
// Inline layout (line boxes + text wrapping)
// ---------------------------------------------------------------------------------------------

/// Whether `c` is a whitespace character at which a line may break (so word-splitting separates on
/// it). Unicode whitespace qualifies EXCEPT the non-breaking spaces — `&nbsp;` (U+00A0), narrow
/// NBSP (U+202F), figure space (U+2007), and ZWNBSP/BOM (U+FEFF) — which stay glued into their word
/// and contribute width, per CSS white-space processing.
fn is_breaking_space(c: char) -> bool {
    c.is_whitespace() && !matches!(c, '\u{00A0}' | '\u{202F}' | '\u{2007}' | '\u{FEFF}')
}

/// Lay out the inline/text children of `boxx` into line boxes, replacing `boxx.children` with a
/// flat list of positioned `Text` boxes (one per wrapped line per run) plus any atomic
/// inline-block boxes positioned on their line. Returns total height. `align` is the text
/// alignment of the block establishing this inline context.
pub(crate) fn layout_inline_children(
    boxx: &mut LayoutBox,
    align: TextAlignLocal,
    text_indent: f32,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    floats: Option<&FloatCtx>,
) -> f32 {
    let content = boxx.dimensions.content;
    boxx.last_line_end = None;
    boxx.middle_baseline = None;
    // Vertical writing modes (geometry only): the inline axis runs top-to-bottom and the block axis
    // (line stacking) runs horizontally — so the inline/block extents map to the physical height/width
    // *swapped* from horizontal text. We reuse the same line breaking, then map the result to physical
    // coordinates in the vertical branch below. (Glyphs are not rotated; this targets the layout
    // geometry that `check-layout` tests assert.)
    let (writing_mode, direction) = style_of(boxx, styles)
        .map(|cs| (cs.writing_mode, cs.direction))
        .unwrap_or(ctx.parent_flow);
    let vertical = writing_mode != style::WritingMode::HorizontalTb;
    // For vertical, line breaking runs against the inline (vertical) extent; without a known one we
    // don't wrap (forced `<br>` breaks still apply), which matches these tests.
    let avail = if vertical {
        if content.height > 0. {
            content.height
        } else {
            f32::MAX
        }
    } else {
        content.width.max(0.0)
    };

    // Flatten inline content into a sequence of inline items: words and atomic inline-blocks.
    // Drain the source boxes and reuse their storage for positioned runs.
    // Atomic items own their box until it is emitted at its final position.
    let mut new_children = std::mem::take(&mut boxx.children);
    let mut items: Vec<InlineItem> = Vec::new();
    let mut spans = InlineSpans {
        wrapping: !matches!(
            boxx.style.white_space,
            style::WhiteSpace::Pre | style::WhiteSpace::Nowrap
        ),
        ..Default::default()
    };
    collect_inline_items(
        &mut new_children,
        ctx,
        (avail, content.height),
        styles,
        measurer,
        &mut items,
        &mut spans,
    );

    // A style boundary inside a word is not a line break. Measure the
    // whole group before placing its first run, but paint each run separately.
    if spans.wrapping {
        let mut start = 0;
        let mut boundary = 0;
        for group in items.chunk_by(|a, b| {
            boundary += 1;
            !spans.soft_breaks.contains(&boundary) && joins_inline_word(a, b)
        }) {
            let end = start + group.len();
            if group.len() > 1 {
                let width = group.iter().map(|item| item.metrics(measurer).0).sum();
                spans.wrap_groups.insert(start, (width, end));
            }
            start = end;
        }
        // An adjacent nowrap span (for example a footnote marker) can
        // belong to the preceding word. Measure the entire sequence at
        // its first break opportunity, including consecutive markers.
        if spans.has_nowrap {
            let mut start = 0;
            while start < items.len() {
                let mut end = spans.wrap_groups.get(&start).map_or(start + 1, |g| g.1);
                while let Some(&(suffix_width, next)) = spans.wrap_groups.get(&end) {
                    if !joins_word_boundary(&items[end - 1], &items[end], true) {
                        break;
                    }
                    let head = spans
                        .wrap_groups
                        .entry(start)
                        .or_insert_with(|| (items[start].metrics(measurer).0, end));
                    head.0 += suffix_width;
                    head.1 = next;
                    spans.wrap_groups.remove(&end);
                    end = next;
                }
                start = end;
            }
        }
    }

    // Floats constrain line boxes, not the block or percentage sizing of its children.
    let floats = floats.filter(|_| !vertical);
    let band = |y: f32| {
        if let Some(f) = floats {
            let (left, right) = f.band(y, 1.);
            let x = left.max(content.x);
            (x, (right.min(content.x + avail) - x).max(0.))
        } else {
            (content.x, avail)
        }
    };
    let mut line_top = content.y;
    let mut available = band(line_top).1;
    // Greedy line breaking. Each line is a list of (item, x-offset-within-line).
    struct PlacedLine {
        top: f32,
        items: Vec<(InlineItem, f32)>, // item + x offset within line
        width: f32,
        height: f32,
        max_font_size: f32,
    }
    let mut lines: Vec<PlacedLine> = Vec::new();
    let mut cur: Vec<(InlineItem, f32)> = Vec::new();
    let mut cursor_x = 0.0f32;
    let mut max_fs = 0.0f32;
    let mut line_h = 0.0f32;
    // The block's line-height contributes a strut even when every
    // inline descendant uses smaller text.
    let text_strut = style_of(boxx, styles)
        .filter(|s| s.is_list_item() || s.line_height.is_some())
        .map_or(0., |s| {
            s.line_height
                .unwrap_or_else(|| measurer.line_height(s.font_size, s.font_family.as_deref()))
        });

    // Let the last line use its full width until we know content is hidden.
    // Remember the last legal break that also leaves room for the ellipsis.
    let limit = if matches!(boxx.content, BoxContent::Anonymous) {
        ctx.parent_line_clamp
    } else {
        style_of(boxx, styles).and_then(|cs| cs.line_clamp)
    }
    .filter(|&n| n > 0)
    .map_or(usize::MAX, |n| n as usize);
    let wrap_width = if !vertical
        && text_indent == 0.
        && limit == usize::MAX
        && floats.is_none_or(FloatCtx::is_empty)
        && style_of(boxx, styles).is_some_and(|cs| {
            cs.extra_properties
                .get("text-wrap-style")
                .or_else(|| cs.extra_properties.get("text-wrap"))
                .is_some_and(|value| value == "balance")
        }) {
        balanced_width(&items, avail, measurer)
    } else {
        avail
    };
    let ellipsis_width = if limit == usize::MAX {
        0.
    } else {
        let s = &boxx.style;
        run_width(
            measurer,
            "…",
            s.font_size,
            s.font_weight,
            s.letter_spacing,
            s.font_family.as_deref(),
        )
    };
    let mut group_end = 0;
    let mut last_break = (0, 0., 0., 0.);
    for (index, (item, first_piece)) in items
        .into_iter()
        .enumerate()
        .flat_map(|(i, item)| emergency_breaks(item, avail, measurer).map(move |piece| (i, piece)))
    {
        // A single line beyond the limit proves the clamp is necessary.
        if lines.len() > limit {
            break;
        }
        // A forced break (`<br>` / preserved `\n`) ends the current line unconditionally and starts
        // a fresh one — even when the line is empty (so consecutive breaks produce blank lines).
        if let InlineItem::Break {
            font_size,
            line_height,
        } = &item
        {
            let h = if line_h > 0.0 {
                line_h
            } else {
                line_height.unwrap_or_else(|| measurer.line_height(*font_size, None))
            };
            let fs = if max_fs > 0.0 { max_fs } else { *font_size };
            lines.push(PlacedLine {
                top: line_top,
                items: std::mem::take(&mut cur),
                width: cursor_x,
                height: h,
                max_font_size: fs,
            });
            line_top += h;
            available = band(line_top).1;
            cursor_x = 0.0;
            max_fs = 0.0;
            line_h = 0.0;
            continue;
        }
        let (mut w, fs, mut h, leads_space) = item.metrics(measurer);
        if vertical && matches!(&item, InlineItem::Atomic(_)) {
            std::mem::swap(&mut w, &mut h);
        }
        let mut offset = 0.;
        if let InlineItem::Word {
            leading, trailing, ..
        } = &item
        {
            offset = *leading;
            w += leading + trailing;
        }
        // A collapsed space advances the same amount whether the following
        // word continues this paint run or starts a differently colored span.
        let space_style: Option<&PaintStyle> = match (&item, cur.last()) {
            (_, Some((InlineItem::Atomic(b), _))) if b.trailing_space => Some(&boxx.style),
            (InlineItem::Word { style, .. }, Some(_)) if leads_space => Some(style),
            // Atomic boxes have no leading text run. Measure a pending source
            // space with the preceding text's font before deciding whether to wrap.
            (
                InlineItem::Atomic(_),
                Some((
                    InlineItem::Word {
                        style,
                        ends_space: true,
                        ..
                    },
                    _,
                )),
            ) => Some(style),
            _ => None,
        };
        let space_w = space_style.map_or(0., |style| {
            run_width(
                measurer,
                " ",
                style.font_size,
                style.font_weight,
                style.letter_spacing,
                style.font_family.as_deref(),
            )
        });
        // `text-indent` narrows only the first line box (the one currently being filled while no
        // line has been emitted yet); later lines get the full available width.
        let avail = available.min(wrap_width);
        let line_avail = if lines.is_empty() {
            (avail - text_indent).max(0.0)
        } else {
            avail
        };
        // Preserved spaces hang at the end of a pre-wrap line. Only
        // break after the space run, even across inline element boundaries.
        // The separating space belongs to the wrapping parent. Test the full
        // span at this boundary, then place each descendant with its own style.
        let group = spans.wrap_groups.get(&index);
        let continuation = index < group_end;
        if let Some(&(_, end)) = group {
            group_end = end;
        }
        let can_wrap = group.is_some()
            || match &item {
                // The enclosing line determines whether an atomic box can start a new line.
                InlineItem::Atomic(_)
                    if matches!(
                        boxx.style.white_space,
                        style::WhiteSpace::Nowrap | style::WhiteSpace::Pre
                    ) =>
                {
                    false
                }
                InlineItem::Atomic(b)
                    if matches!(b.content, BoxContent::Caret)
                        && b.style.white_space == style::WhiteSpace::Pre =>
                {
                    false
                }
                InlineItem::Word { text, style, .. }
                    if style.white_space == style::WhiteSpace::PreWrap =>
                {
                    !text.starts_with([' ', '\t'])
                        && (style.emergency_wrap
                            || match cur.last() {
                                Some((InlineItem::Word { text, .. }, _)) => {
                                    text.ends_with([' ', '\t'])
                                }
                                _ => true,
                            })
                }
                InlineItem::Word { style, .. } => !matches!(
                    style.white_space,
                    style::WhiteSpace::Pre | style::WhiteSpace::Nowrap
                ),
                _ => true,
            };
        let can_wrap = can_wrap && !continuation;
        if lines.len() + 1 == limit && can_wrap && cursor_x + ellipsis_width <= line_avail {
            last_break = (cur.len(), cursor_x, line_h, max_fs);
        }
        // Prefer a real break before an oversized word to splitting it
        // across the space left by the preceding username or badge.
        let move_word = first_piece
            && (leads_space
                || match cur.last() {
                    Some((InlineItem::Atomic(_), _)) => true,
                    Some((InlineItem::Word { text, .. }, _)) => text.ends_with([' ', '\t']),
                    _ => false,
                });
        // Max-content sizing and line filling add fractional edges in different
        // orders. Allow for floating-point roundoff at an exact fit.
        let overflow = cursor_x + space_w + group.map_or(w, |&(width, _)| width) - line_avail;
        if can_wrap && !cur.is_empty() && (move_word || overflow > f32::EPSILON * line_avail) {
            lines.push(PlacedLine {
                top: line_top,
                items: std::mem::take(&mut cur),
                width: cursor_x,
                height: line_h,
                max_font_size: max_fs,
            });
            line_top += line_h;
            available = band(line_top).1;
            cursor_x = 0.0;
            max_fs = 0.0;
            line_h = 0.0;
        }
        if cur.is_empty() {
            if let Some(f) = floats {
                while w > available && available < content.width {
                    let Some(bottom) = f.next_bottom_below(line_top) else {
                        break;
                    };
                    line_top = bottom;
                    available = band(line_top).1;
                }
            }
        }
        if !cur.is_empty() {
            cursor_x += space_w;
        }
        max_fs = max_fs.max(fs);
        line_h = line_h.max(h);
        if matches!(item, InlineItem::Word { .. }) {
            let strut = if lines.is_empty() {
                style_of(boxx, styles)
                    .and_then(|s| s.first_line_height)
                    .unwrap_or(text_strut)
            } else {
                text_strut
            };
            line_h = line_h.max(strut);
        }
        cur.push((item, cursor_x + offset));
        cursor_x += w;
    }
    if !cur.is_empty() {
        lines.push(PlacedLine {
            top: line_top,
            items: cur,
            width: cursor_x,
            height: line_h,
            max_font_size: max_fs,
        });
    }

    if lines.len() > limit {
        lines.truncate(limit);
        let line = &mut lines[limit - 1];
        let indent = if limit == 1 { text_indent } else { 0. };
        let available = band(line.top).1 - indent - ellipsis_width;
        if line.width > available {
            let (mut count, mut width, mut height, mut max_font_size) = last_break;
            // The clamp marker can cut through a word even when normal
            // wrapping cannot. Keep the original space and inline offset
            // only when at least one complete grapheme still fits.
            if let Some((
                InlineItem::Word {
                    text,
                    style,
                    trailing,
                    ..
                },
                x,
            )) = line.items.get_mut(count)
            {
                let ends: Vec<_> = crate::grapheme_indices(text)
                    .map(|(start, cluster)| start + cluster.len())
                    .collect();
                let measure = |end| {
                    run_width(
                        measurer,
                        &text[..end],
                        style.font_size,
                        style.font_weight,
                        style.letter_spacing,
                        style.font_family.as_deref(),
                    )
                };
                let fits = ends.partition_point(|&end| *x + measure(end) <= available);
                if fits > 0 {
                    let end = ends[fits - 1];
                    width = *x + measure(end);
                    text.truncate(end);
                    *trailing = 0.;
                    count += 1;
                    height = height
                        .max(style.line_height.unwrap_or_else(|| {
                            measurer.line_height(style.font_size, style.font_family.as_deref())
                        }))
                        .max(text_strut);
                    max_font_size = max_font_size.max(style.font_size);
                }
            }
            line.items.truncate(count);
            line.width = width;
            line.height = height;
            line.max_font_size = max_font_size;
        }
        // The ellipsis belongs to the root inline, even if the final visible
        // word belongs to a differently styled span.
        let mut style = boxx.style.clone();
        clear_box_effects(&mut style);
        let ellipsis = InlineItem::Word {
            text: "…".into(),
            style: Rc::new(style),
            node: None,
            leads_space: false,
            ends_space: false,
            leading: 0.,
            trailing: 0.,
        };
        let (_, fs, h, _) = ellipsis.metrics(measurer);
        line.items.push((ellipsis, line.width));
        line.width += ellipsis_width;
        line.height = line.height.max(h);
        line.max_font_size = line.max_font_size.max(fs);
    }

    // --- Vertical writing-mode emission (geometry) ------------------------------------------
    // Map the logical lines to physical coordinates: lines stack along the physical X (block) axis —
    // right-to-left for `vertical-rl`, left-to-right for `vertical-lr` — and each line's text advances
    // along physical Y (the inline axis). The element's physical width becomes the block size (Σ line
    // heights) and its physical height the inline size (longest line). One `Text` box is emitted per
    // line as a vertical strip, which is enough for the box-geometry the tests assert.
    if vertical {
        let line_h = |l: &PlacedLine| -> f32 {
            if l.height > 0.0 {
                l.height
            } else {
                measurer.line_height(
                    if l.max_font_size > 0.0 {
                        l.max_font_size
                    } else {
                        16.0
                    },
                    None,
                )
            }
        };
        // Vertical atomic inlines keep their complete laid-out subtree.
        // Measure the shared baseline from the physical left edge so
        // children with opposite block directions can share a line.
        fn atomic_baseline(
            b: &LayoutBox,
            styles: &HashMap<dom::NodeId, style::ComputedStyle>,
        ) -> f32 {
            let rect = b.dimensions.margin_box();
            let Some(style) = style_of(b, styles) else {
                return rect.width * 0.5;
            };
            if style.writing_mode == style::WritingMode::HorizontalTb {
                return b.dimensions.margin.left;
            }
            if style.display == style::Display::InlineGrid {
                if let Some(item) = b.children.iter().find(|c| {
                    !is_out_of_flow(c, styles)
                        && style_of(c, styles).is_some_and(|s| {
                            s.align_self == style::AlignSelf::Baseline
                                || s.align_self == style::AlignSelf::Auto
                                    && style.align_items == style::AlignItems::Baseline
                        })
                }) {
                    return item.dimensions.margin_box().x - rect.x + atomic_baseline(item, styles);
                }
            }
            if let Some(line) = b.children.iter().rev().find(|c| !is_out_of_flow(c, styles)) {
                let d = &line.dimensions;
                if matches!(line.content, BoxContent::Text(_)) {
                    let distance = if style
                        .extra_properties
                        .get("text-orientation")
                        .is_some_and(|v| v == "sideways")
                    {
                        (d.content.width - line.style.font_size) * 0.5 + line.style.font_size * 0.2
                    } else {
                        d.content.width * 0.5
                    };
                    return d.content.x - rect.x + distance;
                }
                return d.margin_box().x - rect.x + atomic_baseline(line, styles);
            }
            if style
                .extra_properties
                .get("text-orientation")
                .is_some_and(|v| v == "sideways")
            {
                return b.dimensions.margin.left;
            }
            rect.width * 0.5
        }
        let mut offsets = Vec::with_capacity(lines.len());
        for line in &mut lines {
            let (mut left, mut right) = (0f32, 0f32);
            for (item, _) in &line.items {
                if let InlineItem::Atomic(b) = item {
                    let base = atomic_baseline(b, styles);
                    left = left.max(base);
                    right = right.max(b.dimensions.margin_box().width - base);
                }
            }
            line.height = line.height.max(left + right);
            offsets.push(left);
        }
        let block_size: f32 = lines.iter().map(line_h).sum();
        let inline_size: f32 = lines.iter().map(|l| l.width).fold(0.0, f32::max);
        // Opposing insets already resolved the physical block size, even
        // when their available space was clamped to zero.
        let stretched = is_out_of_flow(boxx, styles)
            && style_of(boxx, styles).is_some_and(|s| {
                s.left_spec.resolve_px(0.).or(s.left).is_some()
                    && s.right_spec.resolve_px(0.).or(s.right).is_some()
            });
        if !stretched
            && !matches!(boxx.content, BoxContent::Anonymous)
            && explicit_width(boxx, styles).is_none()
            && !style_of(boxx, styles).is_some_and(|s| s.width_pct.is_some())
        {
            boxx.dimensions.content.width = block_size;
        }
        let rl = writing_mode.block_reversed();
        let mut block_cursor = 0.0f32; // distance from the block-start edge
        for (line, baseline) in lines.into_iter().zip(offsets) {
            let lh = line_h(&line);
            // Physical x of this line's strip (its block-start edge).
            let line_x = if rl {
                content.x + boxx.dimensions.content.width - block_cursor - lh
            } else {
                content.x + block_cursor
            };
            if line
                .items
                .iter()
                .any(|(item, _)| matches!(item, InlineItem::Atomic(_)))
            {
                for (item, offset) in line.items {
                    let (advance, _, _, _) = item.metrics(measurer);
                    let y = if writing_mode.inline_reversed(direction) && content.height > 0. {
                        content.y + content.height - offset - advance
                    } else {
                        content.y + offset
                    };
                    match item {
                        InlineItem::Atomic(mut b) => {
                            let rect = b.dimensions.margin_box();
                            let dx = line_x + baseline - atomic_baseline(&b, styles) - rect.x;
                            shift_in_flow_box(&mut b, dx, y - rect.y, false, styles);
                            apply_relative_offset(
                                &mut b,
                                content,
                                ctx.scrollport,
                                styles,
                                content.height > 0. || explicit_height(boxx, styles).is_some(),
                            );
                            new_children.push(*b);
                        }
                        InlineItem::Word {
                            text, style, node, ..
                        } => {
                            let mut tb =
                                LayoutBox::new(BoxContent::Text(text), (*style).clone(), node);
                            tb.dimensions.content = Rect {
                                x: line_x,
                                y,
                                width: lh,
                                height: advance,
                            };
                            new_children.push(tb);
                        }
                        InlineItem::Break { .. } => {}
                    }
                }
                block_cursor += lh;
                continue;
            }
            let style = line
                .items
                .iter()
                .find_map(|(it, _)| match it {
                    InlineItem::Word { style, .. } => Some((**style).clone()),
                    _ => None,
                })
                .unwrap_or_default();
            let node = line.items.iter().find_map(|(it, _)| match it {
                InlineItem::Word { node, .. } => *node,
                _ => None,
            });
            let text: String = joined_text(line.items.iter().filter_map(|(it, _)| match it {
                InlineItem::Word {
                    text, leads_space, ..
                } => Some((text.as_str(), *leads_space)),
                _ => None,
            }));
            let mut tb = LayoutBox::new(BoxContent::Text(text), style, node);
            tb.dimensions.content = Rect {
                x: line_x,
                y: if writing_mode.inline_reversed(direction) && content.height > 0. {
                    content.y + content.height - line.width
                } else {
                    content.y
                },
                width: lh,
                height: line.width,
            };
            new_children.push(tb);
            block_cursor += lh;
        }
        boxx.children = new_children;
        return inline_size;
    }

    // Emit positioned boxes per line.
    let mut y = content.y;
    if boxx.style.is_button || boxx.style.is_single_line_input {
        let lines_height = lines.iter().map(|line| line.height).sum::<f32>();
        y += (content.height - lines_height).max(0.) / 2.;
    }
    let mut total_h = 0.0f32;
    let single_line = lines.len() <= 1;
    for (line_idx, line) in lines.into_iter().enumerate() {
        let first_child = new_children.len();
        let line_font = if line.max_font_size > 0.0 {
            line.max_font_size
        } else {
            16.0
        };
        // The line advance is the tallest item's preferred line-height (its computed
        // `line-height` if set, else the font metric — both already folded into `line.height`).
        let lh = if line.height > 0.0 {
            line.height
        } else {
            measurer.line_height(line_font, None)
        };
        // Middle aligns the margin-box midpoint with the parent baseline
        // plus half the x-height. A tall icon can extend the line on both
        // sides of that midpoint. Keep text on the parent strut.
        let half_middle = line
            .items
            .iter()
            .filter_map(|(item, _)| match item {
                InlineItem::Atomic(b) if b.style.vertical_align == style::VerticalAlign::Middle => {
                    Some(b.dimensions.margin_box().height * 0.5)
                }
                _ => None,
            })
            .fold(0.0f32, f32::max);
        let (lh, text_lh, text_offset, middle) = if half_middle > 0. {
            let s = &boxx.style;
            let fs = s.font_size;
            let family = s.font_family.as_deref();
            let strut = s
                .line_height
                .unwrap_or_else(|| measurer.line_height(fs, family));
            let baseline = (strut - fs) * 0.5 + fs * 0.8;
            let center = baseline - measurer.x_height(fs, s.font_weight, family) * 0.5;
            let middle = center.max(half_middle);
            let offset = middle - center;
            (
                lh.max(middle + half_middle).max(offset + strut),
                strut,
                offset,
                middle,
            )
        } else {
            (lh, lh, 0., 0.)
        };
        // `text-indent` shifts the first line's start by the indent and shrinks its alignment box.
        let indent = if line_idx == 0 { text_indent } else { 0.0 };
        if line.top > y {
            total_h += line.top - y;
            y = line.top;
        }
        let (start, avail) = band(y);
        let line_avail = (avail - indent).max(0.0);
        let line_x = match align {
            TextAlignLocal::Left => start + indent,
            TextAlignLocal::Center => start + indent + (line_avail - line.width).max(0.0) / 2.0,
            TextAlignLocal::Right => start + indent + (line_avail - line.width).max(0.0),
        };

        if single_line {
            for (index, empty) in &mut spans.empty {
                let rect = &mut empty.dimensions.content;
                rect.x = line_x
                    + line
                        .items
                        .get(*index)
                        .map_or(line.width, |(_, offset)| *offset);
                rect.height = measurer
                    .font_box_height(empty.style.font_size, empty.style.font_family.as_deref())
                    .unwrap_or(empty.style.font_size);
                rect.y = y + ((text_lh - rect.height) * 0.5).floor();
            }
        }
        if !line.items.is_empty() {
            boxx.last_line_end = Some((line_x + line.width - content.x, y - content.y));
        }
        // Keep the source node for hit testing and split runs when a pseudo-element
        // changes the paint style within one text node. The first word's offset
        // already includes any preceding space.
        //
        // A "run" accumulates the words' joined text, the run's start x offset (line-relative),
        // its node, the paint style of its first word, and the font size to measure at.
        struct Run {
            underline_leading: f32,
            text: String,
            start_off: f32,
            node: Option<dom::NodeId>,
            style: Rc<PaintStyle>,
        }
        let mut run: Option<Run> = None;
        let flush = |run: &mut Option<Run>, out: &mut Vec<LayoutBox>| {
            if let Some(r) = run.take() {
                let text = r.text;
                let ls = r.style.letter_spacing;
                // `vertical-align: sub|super` shifts the run off the line's baseline by ~0.3em
                // (of the run's own, already-reduced, font size). Super raises (smaller y), sub
                // lowers (larger y). Width/height are measured at the run's own font size so the
                // shifted sub/sup text keeps its reduced size.
                let run_fs = r.style.font_size;
                let voff = match r.style.vertical_align {
                    style::VerticalAlign::Super => -run_fs * 0.3,
                    style::VerticalAlign::Sub => run_fs * 0.3,
                    _ => 0.0,
                };
                // Match line breaking even for font-size: 0. The line's fallback
                // font metrics must not give hidden text a visible hit area.
                let w = run_width(
                    measurer,
                    &text,
                    run_fs,
                    r.style.font_weight,
                    ls,
                    r.style.font_family.as_deref(),
                );
                let mut tb =
                    LayoutBox::new(BoxContent::Text(text), Rc::unwrap_or_clone(r.style), r.node);
                tb.style.underline_leading = r.underline_leading;
                tb.inline_font_box = measurer
                    .font_box_height(run_fs, tb.style.font_family.as_deref())
                    .map(|height| (((text_lh - height) * 0.5).floor(), height));
                tb.dimensions.content = Rect {
                    x: line_x + r.start_off,
                    y: y + text_offset + voff,
                    width: w,
                    height: text_lh,
                };
                out.push(tb);
            }
        };
        for (item, off) in line.items {
            match item {
                InlineItem::Word {
                    text,
                    style,
                    node,
                    leads_space,
                    ..
                } => {
                    match &mut run {
                        Some(r) if r.node == node && r.style == style => {
                            if leads_space {
                                r.text.push(' ');
                            }
                            r.text.push_str(&text);
                        }
                        _ => {
                            let mut underline_leading = 0.;
                            if leads_space
                                && style.underline
                                && run.as_ref().is_some_and(|r| r.style.underline)
                            {
                                let space = run_width(
                                    measurer,
                                    " ",
                                    style.font_size,
                                    style.font_weight,
                                    style.letter_spacing,
                                    style.font_family.as_deref(),
                                );
                                underline_leading = space;
                            }
                            flush(&mut run, &mut new_children);
                            run = Some(Run {
                                underline_leading,
                                // A run's first word never carries a leading space: `start_off`
                                // already positions it past any preceding one.
                                text,
                                start_off: off,
                                node,
                                style,
                            });
                        }
                    }
                }
                InlineItem::Break { .. } => {
                    // Breaks are consumed during line building and never placed onto a line.
                    flush(&mut run, &mut new_children);
                }
                InlineItem::Atomic(b) => {
                    // An atomic box interrupts any word run.
                    flush(&mut run, &mut new_children);
                    let mut ab = *b;
                    // Reposition so the atomic box's margin-box sits at (line_x + off, y).
                    let mb = ab.dimensions.margin_box();
                    let dx = (line_x + off) - mb.x;
                    let offset = match ab.style.vertical_align {
                        style::VerticalAlign::Middle => middle - mb.height * 0.5,
                        style::VerticalAlign::Bottom => lh - mb.height,
                        _ => 0.,
                    };
                    let dy = y + offset - mb.y;
                    shift_in_flow_box(&mut ab, dx, dy, false, styles);
                    // Placing the margin box on the line cancels any tentative
                    // relative offset from measuring an inline block. Apply it
                    // at the final origin without advancing the line cursor.
                    apply_relative_offset(
                        &mut ab,
                        content,
                        ctx.scrollport,
                        styles,
                        content.height > 0. || explicit_height(boxx, styles).is_some(),
                    );
                    new_children.push(ab);
                }
            }
        }
        flush(&mut run, &mut new_children);
        let placed = &mut new_children[first_child..];
        let middle_baseline = (half_middle > 0.).then(|| {
            let s = &boxx.style;
            middle + measurer.x_height(s.font_size, s.font_weight, s.font_family.as_deref()) * 0.5
        });
        boxx.middle_baseline = middle_baseline.map(|baseline| y - content.y + baseline);
        let lh = align_inline_blocks(placed, lh, boxx, styles, measurer, middle_baseline);
        // A named anchor next to a tall image sits on the text baseline.
        // A line containing only an empty anchor must not push later content down.
        let only_anchors = !placed.is_empty() && placed.iter().all(|b| b.empty_anchor);
        for anchor in placed.iter_mut().filter(|b| b.empty_anchor) {
            anchor.dimensions.content.height = if only_anchors {
                0.
            } else {
                anchor.style.font_size
            };
            anchor.dimensions.content.y = y + if only_anchors {
                0.
            } else {
                (lh - anchor.style.font_size).max(0.)
            };
        }
        let lh = if only_anchors { 0. } else { lh };
        y += lh;
        total_h += lh;
    }

    // Apply after line sizing: horizontal edges already advanced the pen
    // and vertical decorations must not increase the line height. Slice
    // the inline at wraps, keeping only its outermost left/right edges.
    // Flattening removes the inline boxes. Preserve the nearest eligible
    // inline on each fragment without changing its text node for selection.
    if !spans.pointer_targets.is_empty() {
        for run in &mut new_children {
            if let Some(parent) = run.node.and_then(|n| spans.pointer_targets.get(&n)) {
                run.split_inline_parent = Some(*parent);
            }
        }
    }
    let decorations = spans.decorations;
    if !decorations.is_empty() {
        for runs in new_children.chunk_by_mut(|a, b| a.node == b.node) {
            let Some(&(padding, border)) = runs[0].node.and_then(|id| decorations.get(&id)) else {
                continue;
            };
            let last = runs.len() - 1;
            for (i, run) in runs.iter_mut().enumerate() {
                let d = &mut run.dimensions;
                d.padding = padding;
                d.border = border;
                if i != 0 {
                    d.padding.left = 0.;
                    d.border.left = 0.;
                }
                if i != last {
                    d.padding.right = 0.;
                    d.border.right = 0.;
                }
            }
        }
    }
    if boxx.select_width.is_some() {
        if let Some(indicator) = new_children
            .last_mut()
            .filter(|child| matches!(&child.content, BoxContent::Text(text) if text == "▾"))
        {
            let rect = &mut indicator.dimensions.content;
            rect.x = match direction {
                style::Direction::Ltr => content.x + content.width - rect.width,
                style::Direction::Rtl => content.x,
            };
        }
    }
    if single_line {
        for (_, mut empty) in spans.empty {
            if total_h == 0. {
                // No line box was generated. CSSOM still exposes a zero-size
                // rectangle at the insertion point in normal flow.
                empty.dimensions.content = Rect {
                    x: content.x,
                    y: content.y,
                    width: 0.,
                    height: 0.,
                };
            }
            new_children.push(empty);
        }
    }
    boxx.children = new_children;
    total_h
}

/// Align inline blocks by their last line box. A replaced, empty or
/// overflow-clipped box contributes its bottom margin edge instead.
fn align_inline_blocks(
    line: &mut [LayoutBox],
    height: f32,
    parent: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    middle_baseline: Option<f32>,
) -> f32 {
    let inline_block = |b: &LayoutBox| {
        matches!(b.content, BoxContent::Block | BoxContent::Inline)
            && display_of(b, styles) == style::Display::InlineBlock
            && !b.style.is_button
            && !b.style.is_single_line_input
    };
    // Replaced inline images share their bottom margin edge with adjacent
    // text, even without an explicit inline-block declaration.
    let mixed = line
        .iter()
        .any(|b| matches!(b.content, BoxContent::Text(_)) && b.style.font_size > 0.);
    // A fallback grid baseline only needs alignment when there is
    // another inline subject on the line. Preserve the line's existing
    // height for a solitary atomic box without a shared baseline.
    let multiple = line
        .iter()
        .filter(|b| !matches!(b.content, BoxContent::Text(_)))
        .nth(1)
        .is_some();
    if !line.iter().any(|b| {
        matches!(
            b.style.vertical_align,
            style::VerticalAlign::Raise(_)
                | style::VerticalAlign::TextTop
                | style::VerticalAlign::TextBottom
        ) || ((display_of(b, styles) == style::Display::InlineFlex
            || (display_of(b, styles) == style::Display::InlineGrid
                && (mixed
                    || multiple
                    || crate::flex::shared_grid_baseline(b, false, styles).is_some())))
            && b.style.vertical_align == style::VerticalAlign::Baseline
            && !matches!(b.content, BoxContent::Text(_)))
            || (inline_block(b)
                && (!b.children.is_empty()
                    || (mixed
                        && b.dimensions.margin_box().height > height.min(parent.style.font_size))))
            || (matches!(b.content, BoxContent::Image(_))
                && (mixed
                    || (!parent.style.quirks_body
                        && crate::flex::text_baseline(parent) > b.dimensions.margin_box().height)
                    || display_of(b, styles) == style::Display::InlineBlock)
                && b.style.vertical_align == style::VerticalAlign::Baseline)
    }) {
        return height;
    }
    // Baseline-aligned atomic boxes share the line with the parent font strut.
    // text-top and text-bottom refer to the parent font box, excluding line leading.
    let s = &parent.style;
    let fs = s.font_size;
    let family = s.font_family.as_deref();
    let metrics = measurer
        .text_metrics("", fs, s.font_weight, family)
        .filter(|m| m.ascent > 0.);
    let strut = s.line_height.unwrap_or_else(|| {
        if metrics.is_some() {
            measurer.line_height(fs, family)
        } else {
            fs
        }
    });
    let measured = metrics.is_some();
    let (above, below) = metrics
        .map(|m| (m.ascent.round(), m.descent.round()))
        .unwrap_or((fs * 0.8, fs * 0.2));
    let baseline = if measured {
        above + ((strut - above - below) * 0.5).floor()
    } else {
        crate::flex::text_baseline(parent)
    };
    // Use the same font strut for text in a flex item and adjacent runs.
    let line_baseline = |b: &LayoutBox| {
        if b.style.font_size == fs && b.style.font_family == s.font_family && measured {
            let lh = b
                .style
                .line_height
                .unwrap_or_else(|| measurer.line_height(fs, family));
            above + ((lh - above - below) * 0.5).floor()
        } else {
            crate::flex::text_baseline(b)
        }
    };
    let mut ascent = middle_baseline.unwrap_or(baseline);
    let mut descent = strut - baseline;
    let mut aligned = Vec::new();
    for b in line {
        let mb = b.dimensions.margin_box();
        let own_baseline = || {
            if matches!(
                display_of(b, styles),
                style::Display::InlineFlex | style::Display::InlineGrid
            ) && !matches!(b.content, BoxContent::Text(_))
            {
                // Inline flex and grid containers export their first flex baseline.
                crate::flex::flex_item_baseline(b, false, false, styles, &line_baseline)
            } else if inline_block(b)
                && !b.style.clips_overflow
                && style_of(b, styles)
                    .is_none_or(|s| s.writing_mode == style::WritingMode::HorizontalTb)
            {
                // An orthogonal inline block has no parallel text baseline.
                // It uses the margin-box edge like other atomic inlines.
                b.middle_baseline
                    .map(|v| v + b.dimensions.content.y - mb.y)
                    .or_else(|| {
                        // The final text line uses the same rounded font extents
                        // as its parent, even if its leading differs.
                        let last = b.children.last()?;
                        if !matches!(last.content, BoxContent::Text(_))
                            || last.style.font_size != fs
                            || last.style.font_family != s.font_family
                        {
                            return None;
                        }
                        let lh = last
                            .style
                            .line_height
                            .unwrap_or(last.dimensions.content.height);
                        Some(
                            last.dimensions.content.y - mb.y
                                + above
                                + ((lh - above - below) * 0.5).floor(),
                        )
                    })
                    .or_else(|| {
                        crate::flex::measured_line_baseline(b, u32::MAX, styles, &line_baseline)
                            .map(|y| y - mb.y)
                    })
                    .unwrap_or(mb.height)
            } else if matches!(b.content, BoxContent::Text(_)) {
                line_baseline(b)
            } else {
                mb.height
            }
        };
        let baseline = match b.style.vertical_align {
            style::VerticalAlign::TextTop => above,
            style::VerticalAlign::TextBottom => mb.height - below,
            style::VerticalAlign::Baseline => own_baseline(),
            style::VerticalAlign::Raise(px) => own_baseline() + px,
            _ => continue,
        };
        ascent = ascent.max(baseline);
        let h = if matches!(b.content, BoxContent::Text(_)) {
            let text_height = b.style.line_height.unwrap_or(b.style.font_size);
            // The original run filled the line. After shifting to the image
            // baseline its hit area must not extend into subsequent lines.
            b.dimensions.content.height = text_height;
            text_height
        } else {
            mb.height
        };
        descent = descent.max(h - baseline);
        aligned.push((b, baseline));
    }
    for (b, baseline) in aligned {
        shift_in_flow_box(b, 0., ascent - baseline, false, styles);
    }
    height.max(ascent + descent)
}

/// Join a line run's words back into the string that gets painted and measured.
///
/// A space goes in only where the word actually follows one in the source. Words come from splitting
/// at breaking spaces, so that is usually every word after the first — but a break *opportunity*
/// inside a word (between two ideographs, or anywhere under `word-break: break-all`) emits several
/// words with nothing between them, and joining those with a space would paint separators the source
/// never had and measure the run too wide.
fn joined_text<'a>(words: impl Iterator<Item = (&'a str, bool)>) -> String {
    let mut out = String::new();
    for (i, (text, leads_space)) in words.enumerate() {
        if i > 0 && leads_space {
            out.push(' ');
        }
        out.push_str(text);
    }
    out
}

/// Advance width of a text run including `letter-spacing` (added once per character).
pub(crate) fn run_width(
    measurer: &dyn TextMeasurer,
    text: &str,
    px: f32,
    weight: f32,
    letter_spacing: f32,
    family: Option<&str>,
) -> f32 {
    let base = measurer.text_width(text, px, weight, family);
    if letter_spacing != 0.0 {
        base + letter_spacing * text.chars().count() as f32
    } else {
        base
    }
}

/// Helper to read the text out of a Text box (for measuring).
#[cfg(test)]
pub(crate) fn tb_text(b: &LayoutBox) -> String {
    match &b.content {
        BoxContent::Text(t) => t.clone(),
        _ => String::new(),
    }
}

/// A single word with its paint style, ready for line breaking.
pub(crate) struct InlineWord {
    /// This text continues the previous unbreakable segment across an inline boundary.
    pub(crate) joins_previous: bool,
    pub(crate) text: String,
    pub(crate) leads_space: bool,
    pub(crate) ends_space: bool,
    pub(crate) style: PaintStyle,
    /// The DOM node of the source text box this word came from. Carried for parity with
    /// `InlineItem::Word`; the intrinsic-sizing path that builds `InlineWord`s doesn't read it.
    #[allow(dead_code)]
    node: Option<dom::NodeId>,
}

/// An inline-level item participating in line layout: either a word or an atomic inline-block.
// Keep words inline to avoid allocating a box for every word in the paragraph.
#[allow(clippy::large_enum_variant)]
pub(crate) enum InlineItem {
    /// A word carrying the DOM node of its source text box (used for hit-testing). `leads_space` is
    /// whether an inter-word space precedes it on a line (true for normal words; false for a
    /// `white-space: pre` run, whose spaces are already inside `text`).
    Word {
        text: String,
        // All break opportunities in a text box share its immutable paint style.
        style: Rc<PaintStyle>,
        node: Option<dom::NodeId>,
        leads_space: bool,
        ends_space: bool,
        /// Horizontal padding of inline ancestors that start or end on this word.
        leading: f32,
        trailing: f32,
    },
    /// An atomic box (inline-block / inline-flex / inline-grid) already laid out at a tentative
    /// origin; it advances the pen by its margin-box width and is repositioned on its line.
    Atomic(Box<LayoutBox>),
    /// A forced line break (`<br>` or a preserved `\n`): ends the current line box. `font_size` lets
    /// an empty break line still advance by a sensible line height; `line_height` is the element's
    /// computed `line-height` when set (so an empty break line honors CSS `line-height`, not just the
    /// font metric).
    Break {
        font_size: f32,
        line_height: Option<f32>,
    },
}

/// A normal word that can move intact to a fresh line must remain indivisible.
/// Only split an oversized run, retaining its original text node and edge spacing.
fn emergency_breaks(
    item: InlineItem,
    width: f32,
    measurer: &dyn TextMeasurer,
) -> impl Iterator<Item = (InlineItem, bool)> {
    if let InlineItem::Word {
        text,
        style,
        node,
        leads_space,
        ends_space,
        leading,
        trailing,
    } = &item
    {
        if style.emergency_wrap
            && !matches!(
                style.white_space,
                style::WhiteSpace::Nowrap | style::WhiteSpace::Pre
            )
            && !text.starts_with([' ', '\t'])
            // Subtracting fractional flex edges can lose several ulps.
            // Splitting an exact fit reshapes the run without kerning.
            && item.metrics(measurer).0 - width > 0.001
        {
            let parts = crate::linebreak::segments(text, style::WordBreak::BreakAll);
            let len = parts.len();
            let pieces: Vec<_> = parts
                .into_iter()
                .enumerate()
                .map(|(i, part)| {
                    (
                        InlineItem::Word {
                            text: part.to_owned(),
                            style: style.clone(),
                            node: *node,
                            leads_space: i == 0 && *leads_space,
                            ends_space: i + 1 == len && *ends_space,
                            leading: if i == 0 { *leading } else { 0. },
                            trailing: if i + 1 == len { *trailing } else { 0. },
                        },
                        i == 0,
                    )
                })
                .collect();
            return None.into_iter().chain(pieces);
        }
    }
    Some((item, false)).into_iter().chain(Vec::new())
}

/// Find the narrowest wrapping width that preserves the natural line count.
/// Alignment still uses the original containing block. Restrict the search
/// to short, ordinary paragraphs with a uniform wrapping area.
fn balanced_width(items: &[InlineItem], width: f32, measurer: &dyn TextMeasurer) -> f32 {
    let mut words = Vec::new();
    let mut low = 0f32;
    for item in items {
        let InlineItem::Word {
            style,
            leading,
            trailing,
            leads_space,
            ..
        } = item
        else {
            return width;
        };
        if style.white_space != style::WhiteSpace::Normal {
            return width;
        }
        let w = item.metrics(measurer).0 + leading + trailing;
        let space = if *leads_space {
            run_width(
                measurer,
                " ",
                style.font_size,
                style.font_weight,
                style.letter_spacing,
                style.font_family.as_deref(),
            )
        } else {
            0.
        };
        low = low.max(w);
        words.push((w, space));
    }
    let lines = |limit: f32| {
        let mut count = 1;
        let mut used = 0.;
        for &(word, space) in &words {
            let end = used + space + word;
            if used > 0. && end - limit > f32::EPSILON * limit {
                count += 1;
                used = word;
            } else if used == 0. {
                used = word;
            } else {
                used = end;
            }
        }
        count
    };
    let natural = lines(width);
    if !(2..=6).contains(&natural) || low >= width {
        return width;
    }
    let mut high = width;
    for _ in 0..24 {
        if high - low < 1. / 64. {
            break;
        }
        let mid = (low + high) / 2.;
        if lines(mid) > natural {
            low = mid;
        } else {
            high = mid;
        }
    }
    high
}

impl InlineItem {
    /// Returns (advance_width, font_size, height, leads_with_space). `height` is the item's
    /// preferred line advance: the element's computed `line-height` if set, else the font metric.
    fn metrics(&self, measurer: &dyn TextMeasurer) -> (f32, f32, f32, bool) {
        match self {
            InlineItem::Word {
                text,
                style,
                leads_space,
                ..
            } => {
                let w = run_width(
                    measurer,
                    text,
                    style.font_size,
                    style.font_weight,
                    style.letter_spacing,
                    style.font_family.as_deref(),
                );
                let lh = style.line_height.unwrap_or_else(|| {
                    measurer.line_height(style.font_size, style.font_family.as_deref())
                });
                (w, style.font_size, lh, *leads_space)
            }
            InlineItem::Atomic(b) => {
                let mb = b.dimensions.margin_box();
                (mb.width, b.style.font_size, mb.height, false)
            }
            InlineItem::Break {
                font_size,
                line_height,
            } => (
                0.0,
                *font_size,
                line_height.unwrap_or_else(|| measurer.line_height(*font_size, None)),
                false,
            ),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum TextAlignLocal {
    Left,
    Center,
    Right,
}

#[derive(Default)]
struct InlineSpans {
    // Preserve empty inline positions without introducing line-break opportunities.
    empty: Vec<(usize, LayoutBox)>,
    soft_breaks: std::collections::HashSet<usize>,
    has_nowrap: bool,
    pointer_parent: Option<dom::NodeId>,
    pointer_targets: HashMap<dom::NodeId, dom::NodeId>,
    decorations: HashMap<dom::NodeId, (Edges, Edges)>,
    wrap_groups: HashMap<usize, (f32, usize)>,
    wrapping: bool,
}

fn joins_inline_word(left: &InlineItem, right: &InlineItem) -> bool {
    joins_word_boundary(left, right, false)
}

fn joins_word_boundary(left: &InlineItem, right: &InlineItem, nowrap_suffix: bool) -> bool {
    let (
        InlineItem::Word {
            text: a,
            style: l,
            node: first,
            ends_space: false,
            leading: 0.,
            trailing: 0.,
            ..
        },
        InlineItem::Word {
            text: b,
            style: r,
            node: second,
            leads_space: false,
            leading: 0.,
            trailing: 0.,
            ..
        },
    ) = (left, right)
    else {
        return false;
    };
    if nowrap_suffix {
        if r.white_space != style::WhiteSpace::Nowrap {
            return false;
        }
    } else if first == second
        || [l, r]
            .iter()
            .any(|s| s.white_space != style::WhiteSpace::Normal || s.emergency_wrap)
    {
        return false;
    }
    let mut chars = a.chars().rev();
    let (Some(prev), Some(next)) = (chars.next(), b.chars().next()) else {
        return false;
    };
    !crate::linebreak::can_break_between(chars.next(), prev, next, r.word_break)
}

fn nowrap_width(items: &[InlineItem], measurer: &dyn TextMeasurer) -> Option<f32> {
    let mut width = 0.;
    for (i, item) in items.iter().enumerate() {
        let InlineItem::Word {
            style,
            leads_space,
            leading,
            trailing,
            ..
        } = item
        else {
            return None;
        };
        if style.white_space != style::WhiteSpace::Nowrap {
            return None;
        }
        if i > 0 && *leads_space {
            width += run_width(
                measurer,
                " ",
                style.font_size,
                style.font_weight,
                style.letter_spacing,
                style.font_family.as_deref(),
            );
        }
        width += item.metrics(measurer).0 + leading + trailing;
    }
    Some(width)
}

/// Recursively collect inline items from an inline subtree (consuming the boxes). Text boxes
/// contribute words; inline elements recurse; inline-block / inline-flex / inline-grid boxes
/// become atomic items (already laid out at a tentative origin by `make_atomic`).
fn collect_inline_items(
    children: &mut Vec<LayoutBox>,
    ctx: Ctx,
    containing_size: (f32, f32),
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    out: &mut Vec<InlineItem>,
    spans: &mut InlineSpans,
) {
    let (cb_width, cb_height) = containing_size;
    for mut child in children.drain(..) {
        // Only element/replaced boxes can establish an atomic inline formatting context.
        // A control's generated value text and caret carry its node ID for hit testing, but
        // must not inherit its width/height a second time (a caret stays a thin bar).
        let is_element_box = matches!(
            child.content,
            BoxContent::Block | BoxContent::Inline | BoxContent::Image(_) | BoxContent::Widget(_)
        );
        if is_element_box {
            if let Some(cs) = style_of(&child, styles) {
                crate::block::resolve_margin_percentages(&mut child, cs, cb_width, measurer);
            }
        }
        // Replaced images are already atomic. Keep them on the image path
        // so both size constraints use the line container as their basis.
        let is_atomic = is_element_box
            && !matches!(child.content, BoxContent::Image(_))
            && matches!(
                display_of(&child, styles),
                style::Display::InlineBlock
                    | style::Display::InlineFlex
                    | style::Display::InlineGrid
            );

        if is_atomic {
            // Resolve before shrink-to-fit replaces the available width.
            if let Some(cs) = style_of(&child, styles) {
                resolve_padding(&mut child, cs, cb_width);
            }
            // Lay the atomic box out as a block at a tentative origin (0,0); it'll be repositioned on
            // its line. An atomic box with an EXPLICIT width (px or %) resolves it against the inline
            // formatting context's width (`cb_width`) — so e.g. `width:73%` works. An AUTO-width
            // inline-block fits the available width between its intrinsic limits.
            let m = child.dimensions.margin;
            // A textarea resolves its own auto size from its grid. Keep the real
            // containing block for percentage constraints on that intrinsic size.
            let textarea = child.textarea_grid.is_some();
            // Table layout computes its own preferred width across all columns.
            let table =
                style_of(&child, styles).is_some_and(|s| s.display_detail == Some("inline-table"));
            let width = if textarea || table || resolved_width(&child, styles, cb_width).is_some() {
                cb_width
            } else {
                let preferred = intrinsic_width(&child, styles, measurer) + m.left + m.right;
                if preferred > cb_width && display_of(&child, styles) == style::Display::InlineFlex
                {
                    // An auto-sized inline flex container also uses fit-content.
                    // A wrapping row can break between items instead of expanding
                    // the line to the sum of all its max-content contributions.
                    let minimum =
                        crate::intrinsic::intrinsic_width_for(&child, styles, measurer, true)
                            + m.left
                            + m.right;
                    preferred.min(cb_width.max(minimum))
                } else if preferred > cb_width
                    && display_of(&child, styles) == style::Display::InlineBlock
                {
                    let minimum = crate::table::cell_min_content_width(&child, styles, measurer)
                        + m.left
                        + m.right;
                    preferred.min(cb_width.max(minimum))
                } else {
                    preferred
                }
            };
            let containing = Rect {
                x: 0.0,
                y: 0.0,
                width,
                // Shrink-to-fit changes only the inline size. Percentage heights
                // still resolve against the containing block's definite height.
                height: cb_height,
            };
            // A flex measurement normally skips final descendant layout.
            // Baseline alignment needs the first item's actual fragments.
            let atomic_ctx = if ctx.measuring_flex
                && display_of(&child, styles) == style::Display::InlineFlex
                && child.style.vertical_align == style::VerticalAlign::Baseline
            {
                Ctx {
                    measuring_flex: false,
                    ..ctx
                }
            } else {
                ctx
            };
            layout_block(&mut child, containing, atomic_ctx, styles, measurer);
            // CSS 2.2 §10.3.9–10.3.10: inline-level auto margins are zero.
            // Undo block centering before measuring the line. Placement below
            // translates the whole subtree from its resulting margin box.
            child.dimensions.margin.left = m.left;
            child.dimensions.margin.right = m.right;
            if let Some(used) = &mut child.used_margins {
                used[3] = m.left;
                used[1] = m.right;
            }
            out.push(InlineItem::Atomic(Box::new(child)));
            continue;
        }
        match &child.content {
            BoxContent::Text(text) => {
                if child.style.pointer_events_none {
                    if let (Some(node), Some(parent)) = (child.node, spans.pointer_parent) {
                        spans.pointer_targets.insert(node, parent);
                    }
                }
                // Carry the source text box's DOM node onto each word so emitted line `Text`
                // boxes can be traced back to their element for hit-testing.
                let node = child.node;
                let paint = Rc::new(child.style);
                if paint.white_space == style::WhiteSpace::PreWrap {
                    // Keep whitespace as real text for painting and selection.
                    // Newlines are already explicit breaks from the box builder.
                    let mut rest = text.as_str();
                    while !rest.is_empty() {
                        let space = rest.starts_with([' ', '\t']);
                        let end = rest
                            .find(|c| matches!(c, ' ' | '\t') != space)
                            .unwrap_or(rest.len());
                        out.push(InlineItem::Word {
                            text: rest[..end].to_owned(),
                            style: Rc::clone(&paint),
                            node,
                            leads_space: false,
                            ends_space: false,
                            leading: 0.,
                            trailing: 0.,
                        });
                        rest = &rest[end..];
                    }
                } else if paint.white_space == style::WhiteSpace::BreakSpaces {
                    for segment in crate::linebreak::break_spaces(text, paint.word_break) {
                        out.push(InlineItem::Word {
                            text: segment.to_owned(),
                            style: Rc::clone(&paint),
                            node,
                            leads_space: false,
                            ends_space: false,
                            leading: 0.,
                            trailing: 0.,
                        });
                    }
                } else if paint.white_space.preserves_spaces() {
                    // `white-space: pre`: the run is atomic — spaces are PRESERVED (no
                    // split) and no inter-word space precedes it (its spaces are inside `text`).
                    // Newlines were already split into separate runs + `LineBreak`s at build time.
                    if !text.is_empty() {
                        out.push(InlineItem::Word {
                            text: text.clone(),
                            style: Rc::clone(&paint),
                            node,
                            leads_space: false,
                            ends_space: false,
                            leading: 0.,
                            trailing: 0.,
                        });
                    }
                } else {
                    // Break the run into words at *breaking* spaces. This is Unicode whitespace
                    // EXCEPT the non-breaking spaces (`&nbsp;` U+00A0, narrow NBSP, figure space,
                    // ZWNBSP), which stay part of their word and contribute width — while other
                    // Unicode spaces (e.g. U+2001 EM QUAD) remain line-break opportunities. Empty
                    // splits (leading/trailing/consecutive separators) are dropped, like
                    // `split_whitespace`.
                    let start = out.len();
                    // A text-node boundary (for example a comment) is not whitespace.
                    let separated = text.starts_with(is_breaking_space)
                        || matches!(
                            out.last(),
                            Some(InlineItem::Word {
                                ends_space: true,
                                ..
                            })
                        );
                    for word in text.split(is_breaking_space).filter(|w| !w.is_empty()) {
                        // A word is the atomic unit the line-filling loop wraps between, so any
                        // break opportunity *inside* it has to be expressed by emitting several
                        // words. Ideographic text has no spaces and would otherwise be one
                        // unbreakable run. Only the first piece inherits the preceding space;
                        // an ideographic break inserts nothing between the pieces.
                        if word.starts_with('\u{200b}') {
                            spans.soft_breaks.insert(out.len());
                        }
                        for (i, seg) in word
                            .split('\u{200b}')
                            .filter(|s| !s.is_empty())
                            .flat_map(|part| crate::linebreak::segments(part, paint.word_break))
                            .enumerate()
                        {
                            out.push(InlineItem::Word {
                                text: seg.to_string(),
                                style: Rc::clone(&paint),
                                node,
                                leads_space: i == 0 && (separated || out.len() != start),
                                ends_space: false,
                                leading: 0.,
                                trailing: 0.,
                            });
                        }
                    }
                    if text.ends_with('\u{200b}') {
                        spans.soft_breaks.insert(out.len());
                    }
                    if text.ends_with(is_breaking_space) {
                        if let Some(InlineItem::Word { ends_space, .. }) = out[start..].last_mut() {
                            *ends_space = true;
                        }
                    }
                }
            }
            BoxContent::LineBreak => {
                out.push(InlineItem::Break {
                    font_size: child.style.font_size,
                    line_height: child.style.line_height,
                });
            }
            BoxContent::Inline => {
                // For a text-only inline the emitted runs already carry the
                // wrapper's paint style. Keep its resolved edges as well.
                let d = child.dimensions;
                if d.padding != Edges::default() || d.border != Edges::default() {
                    if let [text] = child.children.as_slice() {
                        if let (BoxContent::Text(_), Some(id)) = (&text.content, text.node) {
                            spans.decorations.insert(id, (d.padding, d.border));
                        }
                    }
                }
                let start = out.len();
                let outer = spans.pointer_parent;
                if child.style.accepts_pointer_events() && child.node.is_some() {
                    spans.pointer_parent = child.node;
                }
                let parent_wraps = spans.wrapping;
                spans.wrapping = !matches!(
                    child.style.white_space,
                    style::WhiteSpace::Nowrap | style::WhiteSpace::Pre
                );
                collect_inline_items(
                    &mut child.children,
                    ctx,
                    containing_size,
                    styles,
                    measurer,
                    out,
                    spans,
                );
                spans.pointer_parent = outer;
                spans.wrapping = parent_wraps;
                if out.len() == start {
                    // An empty inline creates a line only if it has inline-axis
                    // edges. Vertical decorations paint outside the line box.
                    let d = &mut child.dimensions;
                    if child.empty_anchor {
                        // Keep the insertion point without contributing line height or width.
                        out.push(InlineItem::Atomic(Box::new(child)));
                    } else if d.margin_box().width != 0. {
                        d.content.height = child.style.line_height.unwrap_or_else(|| {
                            measurer.line_height(
                                child.style.font_size,
                                child.style.font_family.as_deref(),
                            )
                        });
                        d.margin.top = -d.padding.top - d.border.top;
                        d.margin.bottom = -d.padding.bottom - d.border.bottom;
                        out.push(InlineItem::Atomic(Box::new(child)));
                    } else if child.node.is_some()
                        && d.padding == Edges::default()
                        && d.margin == Edges::default()
                        && d.border == Edges::default()
                    {
                        spans.empty.push((start, child));
                    }
                    continue;
                }
                // The wrapper disappears during flattening. Attach its horizontal spacing to
                // the boundary fragments so it neither wraps alone nor repeats on
                // continuation lines. Nested wrappers contribute cumulatively.
                let d = &child.dimensions;
                let left = d.padding.left + d.margin.left + d.border.left;
                let right = d.padding.right + d.margin.right + d.border.right;
                match out[start..].first_mut() {
                    Some(InlineItem::Word { leading, .. }) => *leading += left,
                    Some(InlineItem::Atomic(b)) => b.dimensions.margin.left += left,
                    _ => {}
                }
                match out[start..].last_mut() {
                    Some(InlineItem::Word { trailing, .. }) => *trailing += right,
                    Some(InlineItem::Atomic(b)) => b.dimensions.margin.right += right,
                    _ => {}
                }
                if parent_wraps && child.style.white_space == style::WhiteSpace::Nowrap {
                    if let Some(width) = nowrap_width(&out[start..], measurer) {
                        spans.has_nowrap = true;
                        spans.wrap_groups.insert(start, (width, out.len()));
                    }
                }
            }
            BoxContent::Image(_) => {
                // An atomic inline image: position its (pre-sized) content box at a tentative
                // origin so its margin box is well-formed, then emit it as an atomic item. It
                // advances the line by its margin-box width and is repositioned on its line.
                let containing = Rect {
                    x: 0.0,
                    y: 0.0,
                    width: cb_width,
                    height: cb_height,
                };
                crate::block::resolve_replaced_percentages(&mut child, containing, styles);
                if !child.style.is_iframe {
                    if let Some(cs) = style_of(&child, styles) {
                        // A ratio-only inline SVG takes the available width. A percentage
                        // height with an indefinite containing height behaves as auto.
                        if child.style.svg_ratio_only
                            && cs.width.is_none()
                            && cs.width_pct.is_none()
                            && cs.height.is_none()
                            && (cs.height_pct.is_none() || cb_height <= 0.)
                            && cb_width < f32::MAX
                        {
                            if let Some(ratio) = child.style.auto_image_ratio {
                                child.dimensions.content.width = cb_width;
                                child.dimensions.content.height = cb_width / ratio;
                            }
                        }
                        let max_width = child.max_width(cs);
                        crate::intrinsic::limit_image_size(
                            &mut child.dimensions.content,
                            cs,
                            max_width,
                            cb_width,
                            cb_height,
                        );
                        child.dimensions.content.height = crate::clamp_height(
                            &child,
                            child.dimensions.content.height,
                            cb_height,
                            styles,
                        );
                    }
                }
                layout_image_box(&mut child, containing);
                out.push(InlineItem::Atomic(Box::new(child)));
            }
            BoxContent::Caret => {
                // The caret spans the font box. Split even negative leading
                // between the margins so it does not change the line advance.
                let fs = child.style.font_size;
                let family = child.style.font_family.as_deref();
                let line = child
                    .style
                    .line_height
                    .unwrap_or_else(|| measurer.line_height(fs, family));
                let height = measurer.font_box_height(fs, family).unwrap_or(fs).max(1.);
                child.dimensions.content.height = height;
                child.dimensions.margin.top = (line - height) * 0.5;
                child.dimensions.margin.bottom = child.dimensions.margin.top;
                let containing = Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 0.0,
                    height: 0.0,
                };
                layout_image_box(&mut child, containing);
                out.push(InlineItem::Atomic(Box::new(child)));
            }
            BoxContent::Widget(_) => {
                // A drawn form widget: pre-sized (content set at build time), replaced-like. Treat
                // it as an atomic inline box (like an image) so it advances the line by its
                // border-box width and is repositioned on its line.
                let containing = Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 0.0,
                    height: 0.0,
                };
                layout_image_box(&mut child, containing);
                out.push(InlineItem::Atomic(Box::new(child)));
            }
            _ => {
                // Block-level content shouldn't appear in an inline context; ignore defensively.
            }
        }
    }
}

/// Collect words for intrinsic sizing. Min-content needs the widest word
/// across paragraphs, while max-content measures each block separately.
pub(crate) fn collect_inline_words(
    children: &[LayoutBox],
    out: &mut Vec<InlineWord>,
    descend: &impl Fn(&LayoutBox) -> bool,
) {
    collect_word_runs(children, out, descend, false);
}

fn collect_word_runs(
    children: &[LayoutBox],
    out: &mut Vec<InlineWord>,
    descend: &impl Fn(&LayoutBox) -> bool,
    mut can_join: bool,
) -> bool {
    for child in children {
        match &child.content {
            BoxContent::Text(text) => {
                // A preformatted line has no soft breaks, even if it contains only spaces.
                let preserved = match child.style.white_space {
                    style::WhiteSpace::Pre if !text.contains('\n') => Some(vec![&text[..]]),
                    style::WhiteSpace::BreakSpaces => {
                        Some(crate::linebreak::break_spaces(text, child.style.word_break))
                    }
                    _ => None,
                };
                if let Some(segments) = preserved {
                    for segment in segments {
                        out.push(InlineWord {
                            joins_previous: false,
                            leads_space: false,
                            ends_space: false,
                            text: segment.to_owned(),
                            style: child.style.clone(),
                            node: child.node,
                        });
                    }
                    can_join = false;
                    continue;
                }
                // Segment as the line-filling path does, so min-content width agrees with what
                // can actually be put on a line: for ideographic text that is one character, not
                // the whole run. Sizing that consults min-content (grid, flex, tables) depends on
                // this matching.
                let start = out.len();
                let separated =
                    text.starts_with(is_breaking_space) || out.last().is_some_and(|w| w.ends_space);
                for word in text.split(is_breaking_space).filter(|w| !w.is_empty()) {
                    for (i, seg) in crate::linebreak::segments(word, child.style.word_break)
                        .into_iter()
                        .enumerate()
                    {
                        out.push(InlineWord {
                            joins_previous: can_join && !separated && out.len() == start,
                            leads_space: i == 0 && (separated || out.len() != start),
                            ends_space: false,
                            text: seg.to_string(),
                            style: child.style.clone(),
                            node: child.node,
                        });
                    }
                }
                if let Some(last) = out[start..].last_mut() {
                    last.ends_space = text.ends_with(is_breaking_space);
                }
                if !text.is_empty() {
                    can_join = !text.ends_with(is_breaking_space);
                }
            }
            BoxContent::Inline if descend(child) => {
                can_join = collect_word_runs(&child.children, out, descend, can_join);
            }
            BoxContent::Block | BoxContent::Anonymous if descend(child) => {
                collect_word_runs(&child.children, out, descend, false);
                can_join = false;
            }
            _ => can_join = false,
        }
    }
    can_join
}
