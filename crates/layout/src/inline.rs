use crate::*;
use std::collections::HashMap;
use std::rc::Rc;

// ---------------------------------------------------------------------------------------------
// Inline layout (line boxes + text wrapping)
// ---------------------------------------------------------------------------------------------

/// CSS white-space processing only collapses document spaces, tabs and
/// segment breaks. Fixed-width Unicode spaces must retain their advances.
fn is_collapsible_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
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
    // Break lines along the inline axis, then map their fragments to physical coordinates.
    let root = boxx.node.is_some() && boxx.node == ctx.document_element;
    let (writing_mode, direction) = style_of(boxx, styles)
        .filter(|_| !root)
        .map(|cs| (cs.writing_mode, cs.used_direction()))
        .unwrap_or(ctx.parent_flow);
    let align = if root
        || (ctx.document_element.is_some() && boxx.line_style_parent == ctx.document_element)
    {
        match ctx
            .document_element
            .and_then(|id| styles.get(&id))
            .map(|cs| cs.text_align.resolve(direction))
        {
            Some(style::TextAlign::Left) => TextAlignLocal::Left,
            Some(style::TextAlign::Right) => TextAlignLocal::Right,
            _ => align,
        }
    } else {
        align
    };
    let vertical = writing_mode != style::WritingMode::HorizontalTb;
    // An auto-sized orthogonal line still wraps at its available inline extent.
    let avail = if vertical {
        if style_of(boxx, styles).is_some_and(|s| s.height_max_content) {
            f32::INFINITY
        } else if content.height > 0. {
            content.height
        } else {
            ctx.orthogonal_height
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
        (if vertical { content.width } else { avail }, content.height),
        styles,
        measurer,
        &mut items,
        &mut spans,
    );

    boxx.ends_with_break = matches!(items.last(), Some(InlineItem::Break { .. }));
    // Anonymous line boxes belong to the enclosing block's bidi paragraph.
    let line_style =
        style_of(boxx, styles).or_else(|| boxx.line_style_parent.and_then(|id| styles.get(&id)));
    let rtl_override = crate::bidi::rtl_override(line_style);
    let mut bidi = crate::bidi::Paragraph::resolve(&mut items, &spans.bidi, direction, line_style);

    let last_align = line_style
        .and_then(|cs| cs.extra_properties.get("text-align-last"))
        .map(String::as_str);
    let justify = line_style.is_some_and(|cs| {
        cs.extra_properties
            .get("text-align")
            .is_some_and(|v| v == "justify")
    });
    let logical_align = line_style.map(|s| s.text_align);
    let line_alignment = |bidi: Option<&crate::bidi::Paragraph>| {
        let Some(base) = bidi.and_then(crate::bidi::Paragraph::line_direction) else {
            return (direction, align);
        };
        let alignment = match logical_align.map(|a| a.resolve(base)) {
            Some(style::TextAlign::Left) => TextAlignLocal::Left,
            Some(style::TextAlign::Right) => TextAlignLocal::Right,
            _ => align,
        };
        (base, alignment)
    };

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
                let width = group
                    .iter()
                    .map(|item| {
                        let edges = match item {
                            InlineItem::Word {
                                leading, trailing, ..
                            } => leading + trailing,
                            _ => 0.,
                        };
                        item.line_metrics(measurer, rtl_override, vertical).0 + edges
                    })
                    .sum();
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
                    let head = spans.wrap_groups.entry(start).or_insert_with(|| {
                        (
                            items[start]
                                .line_metrics(measurer, rtl_override, vertical)
                                .0,
                            end,
                        )
                    });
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
    let band = |y: f32, height: f32| {
        if let Some(f) = floats {
            let (left, right) = f.band(y, height);
            let x = left.max(content.x);
            (x, (right.min(content.x + avail) - x).max(0.))
        } else {
            (content.x, avail)
        }
    };
    let mut line_top = content.y;
    let mut cleared_bottom = content.y;
    // Greedy line breaking. Each line is a list of (item, x-offset-within-line).
    struct PlacedLine {
        atomic_start: Option<f32>,
        last_break: (usize, f32, f32, f32),
        empty_strut: LineStrut,
        soft_wrap: bool,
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
    let mut empty_strut = LineStrut::default();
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
    let clamp_style = ctx
        .clamp
        .and_then(|clamp| styles.get(&clamp.owner))
        .or_else(|| style_of(boxx, styles));
    let mut limit = ctx
        .clamp
        .map(|clamp| clamp.remaining)
        .or_else(|| clamp_style.and_then(|cs| cs.line_clamp))
        .map_or(usize::MAX, |n| n as usize);
    let clamp_end = ctx.clamp.and_then(|clamp| clamp.end);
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
    let marker = clamp_style
        .filter(|_| limit != usize::MAX || clamp_end.is_some())
        .map(style::ComputedStyle::clamp_marker)
        .unwrap_or_default();
    let ellipsis_width = if marker.is_empty() {
        0.
    } else {
        run_width(measurer, &marker, &boxx.style)
    };
    let first_font = style_of(boxx, styles)
        .and_then(|s| s.first_line_font.as_deref())
        .or(boxx.first_line_font.as_deref());
    let mut group_end = 0;
    let mut last_break = (0, 0., 0., 0.);
    for (index, (mut item, first_piece)) in items
        .into_iter()
        .enumerate()
        .flat_map(|(i, item)| emergency_breaks(item, avail, measurer).map(move |piece| (i, piece)))
    {
        // A word containing only bidi controls has already contributed its
        // embedding state. Its neighboring words own any collapsed separator.
        if matches!(&item, InlineItem::Word{text,..} if text.is_empty()) {
            continue;
        }
        // A single line beyond the limit proves the clamp is necessary.
        if lines.len() > limit {
            break;
        }
        // A forced break (`<br>` / preserved `\n`) ends the current line unconditionally and starts
        // a fresh one — even when the line is empty (so consecutive breaks produce blank lines).
        if let InlineItem::Break {
            font_size,
            line_height,
            clear,
            ..
        } = &item
        {
            if let Some(&(advance, height, size)) = spans.break_edges.get(&index) {
                cursor_x += advance;
                line_h = line_h.max(height);
                max_fs = max_fs.max(size);
            }
            let h = if line_h > 0.0 {
                line_h
            } else {
                line_height.unwrap_or_else(|| {
                    measurer.line_height(*font_size, boxx.style.font_family.as_deref())
                })
            };
            let fs = if max_fs > 0.0 { max_fs } else { *font_size };
            lines.push(PlacedLine {
                atomic_start: None,
                last_break: std::mem::take(&mut last_break),
                empty_strut: std::mem::take(&mut empty_strut),
                soft_wrap: false,
                top: line_top,
                items: std::mem::take(&mut cur),
                width: cursor_x,
                height: h,
                max_font_size: fs,
            });
            line_top += h;
            if let Some(f) = floats.filter(|_| *clear != style::Clear::None) {
                // A clearing break advances the next line past matching
                // floats without stretching the glyphs on this line.
                line_top = f.clear_to(*clear, line_top);
                cleared_bottom = line_top;
            }
            cursor_x = 0.0;
            max_fs = 0.0;
            line_h = 0.0;
            continue;
        }
        // A preserved tab advances to a tab stop on the current line, even
        // when the preceding run belongs to a different inline element.
        if let InlineItem::Word {
            text,
            style,
            leading,
            ..
        } = &mut item
        {
            if text == "\t" {
                let space = run_width(measurer, " ", style);
                let indent = if lines.is_empty() { text_indent } else { 0. };
                let advance = tab_advance(boxx, styles, measurer, cursor_x + indent + *leading);
                Rc::make_mut(style).word_spacing += advance - space;
                *text = " ".into();
            }
        }
        // ::first-line affects fitting. Keep the ordinary run style for
        // a word that wraps to the next line. The block marker is appended
        // afterwards and uses the root inline's unmodified font.
        let mut ordinary = None;
        if let (true, Some(font), InlineItem::Word { style, .. }) =
            (lines.is_empty(), first_font, &mut item)
        {
            ordinary = Some(style.clone());
            let run = Rc::make_mut(style);
            if run.font_size == boxx.style.font_size {
                run.font_size = font.size;
                run.line_height = font.height;
            }
            if run.font_weight == boxx.style.font_weight {
                run.font_weight = font.weight;
            }
            if run.italic == boxx.style.italic {
                run.italic = font.italic;
            }
            if run.font_family == boxx.style.font_family {
                run.font_family = font.family.as_deref().map(Into::into);
            }
        }
        let (mut w, mut fs, mut h, leads_space) =
            item.line_metrics(measurer, rtl_override, vertical);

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
            (InlineItem::Word { style, .. }, Some(_)) if leads_space => Some(
                spans
                    .spaces
                    .get(&index)
                    .map_or(style.as_ref(), |(source, _)| source.as_ref()),
            ),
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
        let upright_space = vertical
            && space_style
                .is_some_and(|s| s.text_orientation == Some(style::TextOrientation::Upright))
            && !matches!(&item, InlineItem::Word { text, .. } if text.chars().next().is_some_and(is_mongolian));
        let space_w = space_style.map_or(0., |style| {
            if upright_space {
                style.font_size + style.letter_spacing + style.word_spacing
            } else {
                run_width(measurer, " ", style)
            }
        });
        // `text-indent` narrows only the first line box (the one currently being filled while no
        // line has been emitted yet); later lines get the full available width.
        let avail = band(line_top, line_h.max(h)).1.min(wrap_width);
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
        // A normal span can create a break after its last collapsed
        // space inside a pre, but its opening tag alone cannot split a word.
        let at_pre_boundary = !spans.wrapping && matches!(&item, InlineItem::Word { .. });
        let can_wrap = if at_pre_boundary && spans.soft_breaks.contains(&index) {
            // Preserved leading spaces still belong to the preceding
            // unbreakable run in a preformatted context.
            matches!(&item, InlineItem::Word { text, .. } if !text.starts_with([' ', '\t']))
        } else if at_pre_boundary
            && !leads_space
            && cur.last().is_some_and(|(previous, _)| {
                joins_word_boundary(previous, &item, true)
                    || matches!(previous,
                InlineItem::Word { style, text, .. }
                    if style.white_space == style::WhiteSpace::Pre && !text.ends_with(' '))
            })
        {
            false
        } else {
            can_wrap && !continuation
        };
        if (clamp_end.is_some() || lines.len() + 1 == limit)
            && can_wrap
            && cursor_x + ellipsis_width <= line_avail
        {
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
        // A track assembled from fractional sizes can lose a few ulps
        // when adding its parts and subtracting borders and padding.
        if can_wrap && !cur.is_empty() && (move_word || overflow > 4. * f32::EPSILON * line_avail) {
            lines.push(PlacedLine {
                atomic_start: None,
                last_break: std::mem::take(&mut last_break),
                empty_strut: std::mem::take(&mut empty_strut),
                soft_wrap: true,
                top: line_top,
                items: std::mem::take(&mut cur),
                width: cursor_x,
                height: line_h,
                max_font_size: max_fs,
            });
            line_top += line_h;
            cursor_x = 0.0;
            max_fs = 0.0;
            line_h = 0.0;
            if let (
                Some(original),
                InlineItem::Word {
                    style,
                    leading,
                    trailing,
                    ..
                },
            ) = (ordinary, &mut item)
            {
                *style = original;
                let edges = *leading + *trailing;
                (w, fs, h, _) = item.line_metrics(measurer, rtl_override, vertical);
                w += edges;
            }
        }
        if cur.is_empty() {
            if let Some(f) = floats {
                let needed = w + if lines.is_empty() { text_indent } else { 0. };
                let mut available = band(line_top, h).1;
                while needed > available && available < content.width {
                    let Some(bottom) = f.next_bottom_below(line_top) else {
                        break;
                    };
                    line_top = bottom;
                    available = band(line_top, h).1;
                }
            }
        }
        if !cur.is_empty() {
            // Spaces crossing a span boundary must paint the background
            // of their own source, and disappear if wrapping discarded them.
            if space_w > 0. && bidi.is_none() {
                let source = spans.spaces.remove(&index).or_else(|| match &item {
                    InlineItem::Word { style, node, .. } if upright_space => {
                        Some((Rc::clone(style), *node))
                    }
                    _ => None,
                });
                if let Some((style, node)) = source {
                    let trailing_edge = match cur.last() {
                        Some((
                            InlineItem::Word {
                                node: previous,
                                trailing,
                                ..
                            },
                            _,
                        )) if *previous == node => *trailing,
                        _ => 0.,
                    };
                    if style.background_color.is_some()
                        || upright_space
                        || style.underline
                        || trailing_edge != 0.
                        || node.is_some_and(|id| spans.decorations.contains_key(&id))
                    {
                        // A space from the following text node starts inside
                        // its opening inline edge. When the runs merge, this
                        // space supplies the origin of the entire text run.
                        let space_x = if matches!(&item, InlineItem::Word { node: next, .. } if *next == node)
                        {
                            cursor_x + offset
                        } else {
                            cursor_x - trailing_edge
                        };
                        cur.push((
                            InlineItem::Word {
                                text: " ".into(),
                                style,
                                node,
                                leads_space: false,
                                ends_space: false,
                                leading: 0.,
                                trailing: 0.,
                            },
                            space_x,
                        ));
                        if let InlineItem::Word { leads_space, .. } = &mut item {
                            *leads_space = false;
                        }
                    }
                }
            }
            cursor_x += space_w;
        }
        if let Some(strut) = spans.empty_struts.get(&index) {
            empty_strut.include(*strut);
            line_h = line_h.max(empty_strut.ascent + empty_strut.descent);
        }
        max_fs = max_fs.max(fs);
        line_h = line_h.max(h);
        // An edge-aligned image can fill the entire line without contributing
        // a baseline. The parent strut still determines the minimum advance.
        if matches!(item, InlineItem::Word { .. })
            || matches!(&item, InlineItem::Atomic(b)
                if matches!(b.content, BoxContent::Image(_))
                    && matches!(b.style.vertical_align, style::VerticalAlign::Top | style::VerticalAlign::Bottom))
        {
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
            atomic_start: None,
            last_break: std::mem::take(&mut last_break),
            empty_strut,
            soft_wrap: false,
            top: line_top,
            items: cur,
            width: cursor_x,
            height: line_h,
            max_font_size: max_fs,
        });
    }

    if let Some(end) = clamp_end {
        let fitting = lines
            .iter()
            .take_while(|line| line.top + line.height <= end)
            .count();
        // Reaching the end of this run does not imply the next sibling
        // overflows. Only shorten the line budget when a line failed to fit.
        if fitting < lines.len() {
            limit = limit.min(fitting);
        }
    }
    boxx.was_clamped =
        lines.len() > limit || (lines.len() == limit && ctx.clamp.is_some_and(|c| c.more));
    boxx.clamp_lines = lines.len().min(limit) as u32;
    if boxx.was_clamped {
        lines.truncate(limit);
        if limit == 0 {
            return 0.;
        }
        if !marker.is_empty() {
            let line = &mut lines[limit - 1];
            let indent = if limit == 1 { text_indent } else { 0. };
            let available = band(line.top, line.height).1 - indent - ellipsis_width;
            // Hanging pre-wrap spaces are outside the last usable break.
            while let Some((InlineItem::Word { text, style, .. }, x)) = line.items.last() {
                if style.white_space != style::WhiteSpace::PreWrap
                    || !text.chars().all(is_collapsible_space)
                {
                    break;
                }
                line.width = *x;
                line.items.pop();
            }
            if line.width > available {
                let (mut count, mut width, mut height, mut max_font_size) = line.last_break;
                // Prefer the last legal wrap. With no fitting break, keep as
                // many complete graphemes as possible, including across inline
                // runs in a nowrap sequence.
                if count == 0 {
                    while let Some((item, x)) = line.items.get(count) {
                        let (w, fs, h, _) = item.metrics(measurer);
                        if *x + w > available {
                            break;
                        }
                        count += 1;
                        width = *x + w;
                        height = height.max(h);
                        max_font_size = max_font_size.max(fs);
                    }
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
                        let measure = |end| run_width(measurer, &text[..end], style);
                        let fits = ends.partition_point(|&end| *x + measure(end) <= available);
                        if fits > 0 {
                            let end = ends[fits - 1];
                            width = *x + measure(end);
                            text.truncate(end);
                            *trailing = 0.;
                            count += 1;
                            height = height
                                .max(style.line_height.unwrap_or_else(|| {
                                    measurer
                                        .line_height(style.font_size, style.font_family.as_deref())
                                }))
                                .max(text_strut);
                            max_font_size = max_font_size.max(style.font_size);
                        }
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
            if line.items.is_empty() && line.width == 0. {
                line.height = style.line_height.unwrap_or_else(|| {
                    measurer.line_height(style.font_size, style.font_family.as_deref())
                });
                line.max_font_size = style.font_size;
                line.empty_strut = LineStrut::default();
            }
            // The marker contributes no additional leading to the line, but
            // paints on the same baseline as the root inline's strut.
            let ellipsis = InlineItem::Word {
                text: marker,
                style: Rc::new(style),
                node: None,
                leads_space: false,
                ends_space: false,
                leading: 0.,
                trailing: 0.,
            };
            line.items.push((ellipsis, line.width));
            line.width += ellipsis_width;
        }
    }

    // Wait until wrapping has selected the first formatted line. The same
    // text node may continue onto later lines with its original foreground.
    if let (Some(line), Some(color)) = (
        lines.first_mut(),
        style_of(boxx, styles)
            .and_then(|s| s.first_line_color)
            .or(boxx.first_line_color),
    ) {
        let line_style = style_of(boxx, styles);
        let align = line_style.map_or(style::VerticalAlign::Baseline, |s| s.first_line_align);
        let background = line_style
            .and_then(|s| s.first_line_background)
            .or(boxx.first_line_background);
        for (item, _) in &mut line.items {
            // The block ellipsis is outside the ::first-line pseudo.
            if let InlineItem::Word {
                style,
                node: Some(_),
                ..
            } = item
            {
                if boxx.style.text_ellipsis.is_some() {
                    Rc::make_mut(style)
                        .extras
                        .get_or_insert_with(Default::default)
                        .overflow_marker_color = Some(color);
                }
                if style.vertical_align == style::VerticalAlign::Baseline
                    && align != style::VerticalAlign::Baseline
                {
                    Rc::make_mut(style).vertical_align = align;
                }
                // Keep the background on the first line's own font box.
                // A descendant with a different height paints its own box.
                if let Some(bg) = background.filter(|_| {
                    style.background_color.is_none()
                        && style.font_size == boxx.style.font_size
                        && style.line_height == boxx.style.line_height
                }) {
                    let style = Rc::make_mut(style);
                    style.background_color = Some((bg.r, bg.g, bg.b));
                    style.background_alpha = bg.a;
                }
                if style.color == boxx.style.color && style.color_alpha == boxx.style.color_alpha {
                    let style = Rc::make_mut(style);
                    style.color = (color.r, color.g, color.b);
                    style.color_alpha = color.a;
                }
            }
        }
    }

    // Zero is a valid computed line height. Glyphs may overflow the line
    // box without pushing the next line down by a fallback font metric.
    let definite_height = content.height > 0. || explicit_height(boxx, styles).is_some();
    let position_fragments = |fragments: &mut [LayoutBox], spans: &InlineSpans| {
        // Apply relative offsets after line sizing, so the unshifted
        // fragments still determine wrapping and baseline alignment.
        if spans.has_relative_pseudo || !spans.relative_ancestors.is_empty() {
            for run in fragments {
                if let Some(side) = run.style.relative_pseudo {
                    let id = match run.content {
                        BoxContent::Image(id) => Some(id),
                        _ => run.node,
                    };
                    let pseudo = id.and_then(|id| styles.get(&id)).and_then(|s| match side {
                        RelativePseudo::Before => s.before.as_deref(),
                        RelativePseudo::After => s.after.as_deref(),
                    });
                    if let Some(cs) = pseudo {
                        crate::block::apply_positioned_offset(
                            run,
                            content,
                            &ctx,
                            styles,
                            definite_height,
                            cs,
                        );
                    }
                }
                if let Some(ids) =
                    fragment_node(run).and_then(|id| spans.relative_ancestors.get(&id))
                {
                    for id in ids {
                        crate::block::apply_positioned_offset(
                            run,
                            content,
                            &ctx,
                            styles,
                            definite_height,
                            &styles[id],
                        );
                    }
                }
            }
        }
    };
    let zero_strut = boxx.style.line_height == Some(0.);
    if vertical {
        let line_h = |l: &PlacedLine| -> f32 {
            if l.height > 0.0 || zero_strut {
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
        let sideways_lr = writing_mode == style::WritingMode::SidewaysLr;
        // Line-over points right in both vertical modes. Sideways-lr
        // rotates the line in the opposite direction.
        let over = if sideways_lr { -1. } else { 1. };
        let font = boxx.style.font_size;
        let family = boxx.style.font_family.as_deref();
        let alphabetic = matches!(
            writing_mode,
            style::WritingMode::SidewaysLr | style::WritingMode::SidewaysRl
        ) || boxx.style.text_orientation == Some(style::TextOrientation::Sideways);
        let baseline_delta = |s: &PaintStyle| {
            if alphabetic {
                s.font_size * 0.5
                    - crate::intrinsic::sideways_ascent(
                        s.font_size,
                        s.font_family.as_deref(),
                        measurer,
                    )
            } else {
                0.
            }
        };
        let parent_base = baseline_delta(&boxx.style);
        let atomic_base = |child: &LayoutBox| {
            let mb = child.dimensions.margin_box();
            if child.style.vertical_flow
                && !child.style.clips_overflow
                && !child.children.is_empty()
            {
                if let Some(base) = child
                    .grid_geometry
                    .as_ref()
                    .and_then(|g| g.vertical_baselines[0])
                {
                    return child.dimensions.content.x - mb.x + base;
                }
                // Tables export the first row's baseline. An inline block
                // instead exports its last in-flow line.
                let first = is_inline_table(child, styles);
                let mut run = child;
                loop {
                    let mut children = run.children.iter().filter(|b| !is_out_of_flow(b, styles));
                    let Some(next) = (if first {
                        children.next()
                    } else {
                        children.next_back()
                    }) else {
                        break;
                    };
                    run = next;
                }
                let r = run.dimensions.content;
                r.x + r.width * 0.5 + over * baseline_delta(&run.style) - mb.x
            } else if alphabetic {
                if sideways_lr {
                    mb.width
                } else {
                    0.
                }
            } else {
                mb.width * 0.5
            }
        };
        // An inline that sets the greatest ascent may differ from
        // the one that sets the greatest descent. Reserve both before
        // computing the container width and the line origins.
        for line in &mut lines {
            let mut left = f32::NEG_INFINITY;
            let mut right = f32::NEG_INFINITY;
            for (item, _) in &line.items {
                if let InlineItem::Atomic(b) = item {
                    if b.style.vertical_align == style::VerticalAlign::Baseline {
                        let base = atomic_base(b);
                        left = left.max(base);
                        right = right.max(b.dimensions.margin_box().width - base);
                    }
                }
            }
            if left.is_finite() {
                line.height = line.height.max(left + right);
                line.atomic_start = Some(if writing_mode.block_reversed() {
                    right
                } else {
                    left
                });
            }
        }
        let block_size: f32 = lines.iter().map(line_h).sum();
        let mut inline_size = lines
            .iter()
            .enumerate()
            .map(|(i, l)| l.width + if i == 0 { text_indent } else { 0. })
            .fold(0., f32::max);
        if content.height == 0. && lines.iter().any(|line| line.soft_wrap) {
            inline_size = inline_size.max(avail);
        }
        // Opposing insets already resolved the physical block size, even
        // when their available space was clamped to zero.
        let stretched = is_out_of_flow(boxx, styles)
            && style_of(boxx, styles).is_some_and(|s| {
                s.left_spec.resolve_px(0.).or(s.left).is_some()
                    && s.right_spec.resolve_px(0.).or(s.right).is_some()
            });
        if !stretched
            && boxx.textarea_grid.is_none()
            && boxx.input_size.is_none()
            && explicit_width(boxx, styles).is_none()
            && style_of(boxx, styles).is_none_or(|cs| cs.width_pct.is_none())
        {
            boxx.dimensions.content.width = block_size;
        }
        let mut block_cursor = 0.;
        let extent = if content.height > 0. {
            content.height
        } else {
            inline_size
        };
        for (index, mut line) in lines.into_iter().enumerate() {
            let lh = line_h(&line);
            let (direction, align) = line_alignment(bidi.as_ref());
            if let Some(bidi) = &mut bidi {
                line.width = bidi.reorder(&mut line.items, measurer, vertical);
            }
            let line_x = if writing_mode.block_reversed() {
                content.x + boxx.dimensions.content.width - block_cursor - lh
            } else {
                content.x + block_cursor
            };
            let mut center = lh * 0.5 + over * parent_base;
            for (item, _) in &line.items {
                if let InlineItem::Word { style, .. } = item {
                    // The tallest baseline-aligned text strut establishes the
                    // alphabetic baseline when the line grows beyond the parent.
                    if alphabetic
                        && style.vertical_align == style::VerticalAlign::Baseline
                        && style.line_height.unwrap_or_else(|| {
                            measurer.line_height(style.font_size, style.font_family.as_deref())
                        }) >= lh
                    {
                        center = lh * 0.5 + over * baseline_delta(style);
                    }
                }
            }
            if let Some(distance) = line.atomic_start {
                center = if writing_mode.block_reversed() {
                    lh - distance
                } else {
                    distance
                };
            }
            let indent = if index == 0 { text_indent } else { 0. };
            let mut free = extent - indent - line.width;
            let justify_line = if line.soft_wrap {
                justify
            } else {
                last_align == Some("justify")
            };
            if justify_line && free > 0. {
                let space = |item: &InlineItem| {
                    matches!(
                        item,
                        InlineItem::Word {
                            leads_space: true,
                            ..
                        }
                    )
                };
                let gaps = line
                    .items
                    .iter()
                    .skip(1)
                    .filter(|(item, _)| space(item))
                    .count();
                if gaps > 0 {
                    let mut extra = 0.;
                    for (item, offset) in line.items.iter_mut().skip(1) {
                        if space(item) {
                            extra += free / gaps as f32;
                        }
                        *offset += extra;
                    }
                    free = 0.;
                }
            }
            let start = if direction == style::Direction::Ltr {
                indent
            } else {
                0.
            };
            let logical = start
                + match align {
                    TextAlignLocal::Left => 0.,
                    TextAlignLocal::Center => free / 2.,
                    TextAlignLocal::Right => free,
                };
            for (item, off) in line.items {
                let (advance, _, thickness, _) = item.line_metrics(measurer, false, true);
                let y = content.y
                    + if sideways_lr {
                        extent - logical - off - advance
                    } else {
                        logical + off
                    };
                let item_style = match &item {
                    InlineItem::Word { style, .. } => style.as_ref(),
                    InlineItem::Atomic(b) => &b.style,
                    InlineItem::Break { .. } => continue,
                };
                use style::VerticalAlign as Align;
                let half = thickness * 0.5;
                let base = match &item {
                    InlineItem::Atomic(b) => atomic_base(b),
                    _ => half + over * baseline_delta(item_style),
                };
                let x = line_x
                    + match item_style.vertical_align {
                        Align::Top => {
                            if sideways_lr {
                                0.
                            } else {
                                lh - thickness
                            }
                        }
                        Align::Bottom => {
                            if sideways_lr {
                                lh - thickness
                            } else {
                                0.
                            }
                        }
                        Align::TextTop => {
                            center - over * parent_base + over * (font - thickness) * 0.5 - half
                        }
                        Align::TextBottom => {
                            center - over * parent_base - over * (font - thickness) * 0.5 - half
                        }
                        Align::Middle => {
                            center
                                + over
                                    * measurer.x_height(font, boxx.style.font_weight, family)
                                    * 0.5
                                - half
                        }
                        Align::Raise(px) => center - base + over * px,
                        Align::Percent(p) => center - base + over * p * thickness / 100.,
                        Align::Super => center - base + over * item_style.font_size * 0.3,
                        Align::Sub => center - base - over * item_style.font_size * 0.3,
                        Align::Baseline => center - base,
                    };
                match item {
                    InlineItem::Word {
                        text, style, node, ..
                    } => {
                        let mut top = y;
                        visit_text_runs(&text, &style, measurer, |part, upright, length| {
                            let mut run = LayoutBox::new(
                                BoxContent::Text(part.to_owned()),
                                (*style).clone(),
                                node,
                            );
                            if upright {
                                // An upright grapheme occupies one em on the inline axis.
                                // Center its horizontal advance on the vertical baseline.
                                let em = style.font_size;
                                run.style.line_height = Some(em);
                                run.style.letter_spacing = 0.;
                                let mut width = run_width(measurer, part, &run.style);
                                if width > em
                                    && style.text_combine_upright != style::TextCombineUpright::None
                                {
                                    // Undo the full-width transform before requesting
                                    // narrower OpenType forms or scaling the run.
                                    let narrow: String = part
                                        .chars()
                                        .map(|ch| match ch {
                                            '\u{ff01}'..='\u{ff5e}' => {
                                                char::from_u32(ch as u32 - 0xfee0).unwrap()
                                            }
                                            '\u{3000}' => ' ',
                                            _ => ch,
                                        })
                                        .collect();
                                    width = run_width(measurer, &narrow, &run.style).min(em);
                                    run.content = BoxContent::Text(narrow);
                                }
                                run.dimensions.content = Rect {
                                    x: x + (thickness - width) / 2.,
                                    y: top,
                                    width,
                                    height: em,
                                };
                            } else {
                                run.dimensions.content = Rect {
                                    x,
                                    y: top,
                                    width: thickness,
                                    height: length,
                                };
                                run.glyph_rotation = if sideways_lr {
                                    GlyphRotation::Counterclockwise
                                } else {
                                    GlyphRotation::Clockwise
                                };
                            }
                            new_children.push(run);
                            top += length;
                        });
                    }
                    InlineItem::Atomic(mut child) => {
                        let mb = child.dimensions.margin_box();
                        shift_in_flow_box(&mut child, x - mb.x, y - mb.y, false, styles);
                        apply_relative_offset(&mut child, content, &ctx, styles, definite_height);
                        new_children.push(*child);
                    }
                    InlineItem::Break { .. } => {}
                }
            }
            block_cursor += lh;
        }
        position_fragments(&mut new_children, &spans);
        boxx.children = new_children;
        return inline_size;
    }

    // Emit positioned boxes per line.
    let mut y = content.y;
    if boxx.style.is_button || boxx.style.is_single_line_input {
        let lines_height = lines.iter().map(|line| line.height).sum::<f32>();
        y += (content.height - lines_height).max(0.) / 2.;
    }
    // A decorated inline can span several text nodes and several lines.
    // Only the first and last line carry its inline-axis edges.
    let mut fragment_lines = HashMap::new();
    if !spans.mixed_decorations.is_empty() {
        for (index, line) in lines.iter().enumerate() {
            for (item, _) in &line.items {
                if let Some(id) = item.fragment_node() {
                    fragment_lines.entry(id).or_insert((index, index)).1 = index;
                }
            }
        }
    }
    let mut total_h = 0.0f32;
    let single_line = lines.len() <= 1;
    for (line_idx, mut line) in lines.into_iter().enumerate() {
        let (direction, align) = line_alignment(bidi.as_ref());
        if let Some(bidi) = &mut bidi {
            line.width = bidi.reorder(&mut line.items, measurer, vertical);
        }
        let first_child = new_children.len();
        let line_font = if line.max_font_size > 0.0 {
            line.max_font_size
        } else {
            16.0
        };
        // The line advance is the tallest item's preferred line-height (its computed
        // `line-height` if set, else the font metric — both already folded into `line.height`).
        let lh = if line.height > 0.0 || zero_strut {
            line.height
        } else {
            // An empty atomic box still creates a line governed by
            // the parent's computed line-height.
            boxx.style
                .line_height
                .unwrap_or_else(|| measurer.line_height(line_font, None))
        };
        // Middle-aligned boxes use the line's final baseline, after
        // measuring the ascents of adjacent baseline-aligned boxes.
        let text_lh = lh;
        // `text-indent` shifts the first line's start by the indent and shrinks its alignment box.
        let indent = if line_idx == 0 { text_indent } else { 0.0 };
        if line.top > y {
            total_h += line.top - y;
            y = line.top;
        }
        let (start, avail) = band(y, lh);
        let line_avail = (avail - indent).max(0.0);
        let line_start = if direction == style::Direction::Rtl {
            start
        } else {
            start + indent
        };
        // Distribute unused width over inter-word separators only on
        // soft-wrapped lines. A forced break ends its paragraph.
        let mut justification = 0.;
        let justify_line = if line.soft_wrap {
            justify
        } else {
            last_align == Some("justify")
        };
        if justify_line && line_avail > line.width {
            let spaces = line
                .items
                .iter()
                .skip(1)
                .filter(|(item, _)| {
                    matches!(
                        item,
                        InlineItem::Word {
                            leads_space: true,
                            ..
                        }
                    )
                })
                .count();
            if spaces > 0 {
                justification = (line_avail - line.width) / spaces as f32;
            }
        }
        let align = if line.soft_wrap {
            align
        } else {
            match last_align {
                Some("left") => TextAlignLocal::Left,
                Some("right") => TextAlignLocal::Right,
                Some("center") => TextAlignLocal::Center,
                Some(edge @ ("start" | "end")) => {
                    if (edge == "start") == (direction == style::Direction::Ltr) {
                        TextAlignLocal::Left
                    } else {
                        TextAlignLocal::Right
                    }
                }
                _ => align,
            }
        };
        let line_x = match align {
            // Expanding separators occupies the entire line in either direction.
            _ if justification > 0. => line_start,
            TextAlignLocal::Left => line_start,
            TextAlignLocal::Center => line_start + (line_avail - line.width).max(0.0) / 2.0,
            // Oversized RTL content overflows toward inline-end.
            TextAlignLocal::Right if direction == style::Direction::Rtl => {
                line_start + line_avail - line.width
            }
            TextAlignLocal::Right => line_start + (line_avail - line.width).max(0.0),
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
            let end = if direction == style::Direction::Rtl {
                line_x
            } else {
                line_x + line.width
            };
            boxx.last_line_end = Some((end - content.x, y - content.y));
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
                let mut text = r.text;
                if !text.is_ascii() {
                    text.retain(|c| !matches!(c, '\u{200b}' | '\u{feff}'));
                }

                // `vertical-align: sub|super` shifts the run off the line's baseline by ~0.3em
                // (of the run's own, already-reduced, font size). Super raises (smaller y), sub
                // lowers (larger y). Width/height are measured at the run's own font size so the
                // shifted sub/sup text keeps its reduced size.
                let run_fs = r.style.font_size;
                // Top and bottom align the inline's own line-height box.
                // A taller sibling must not stretch its painted background.
                let text_lh = if matches!(
                    r.style.vertical_align,
                    style::VerticalAlign::Top | style::VerticalAlign::Bottom
                ) {
                    r.style.line_height.unwrap_or_else(|| {
                        measurer.line_height(run_fs, r.style.font_family.as_deref())
                    })
                } else {
                    text_lh
                };
                let voff = match r.style.vertical_align {
                    style::VerticalAlign::Bottom => lh - text_lh,
                    style::VerticalAlign::Super => -run_fs * 0.3,
                    style::VerticalAlign::Sub => run_fs * 0.3,
                    _ => 0.0,
                };
                // Match line breaking even for font-size: 0. The line's fallback
                // font metrics must not give hidden text a visible hit area.
                let w = run_width(measurer, &text, &r.style);
                let mut tb =
                    LayoutBox::new(BoxContent::Text(text), Rc::unwrap_or_clone(r.style), r.node);
                tb.style.underline_leading = r.underline_leading;
                tb.inline_font_box = measurer
                    .font_box_height(run_fs, tb.style.font_family.as_deref())
                    .map(|height| (((text_lh - height) * 0.5).floor(), height));
                tb.dimensions.content = Rect {
                    x: line_x + r.start_off,
                    y: y + voff,
                    width: w,
                    height: text_lh,
                };
                // Both borders and backgrounds paint around the font's
                // content area, independent of the line's used leading.
                if tb.style.background_color.is_some()
                    || tb
                        .node
                        .is_some_and(|id| spans.decorations.contains_key(&id))
                {
                    tb.style.normal_text_height =
                        Some(measurer.line_height(run_fs, tb.style.font_family.as_deref()));
                }
                out.push(tb);
            }
        };
        let mut shift = 0.;
        for (index, (item, off)) in line.items.into_iter().enumerate() {
            if index > 0
                && matches!(
                    item,
                    InlineItem::Word {
                        leads_space: true,
                        ..
                    }
                )
            {
                shift += justification;
            }
            let off = off + shift;
            match item {
                InlineItem::Word {
                    text,
                    style,
                    node,
                    leads_space,
                    ..
                } => {
                    match &mut run {
                        Some(r)
                            if r.node == node
                                && r.style == style
                                && (!leads_space || justification == 0.) =>
                        {
                            if leads_space {
                                r.text.push(' ');
                            }
                            r.text.push_str(&text);
                        }
                        _ => {
                            if bidi.is_some() && leads_space {
                                if let Some(previous) = run.as_mut() {
                                    if previous.style.background_color.is_some()
                                        && previous.style.background_color == style.background_color
                                        && previous.style.font_size == style.font_size
                                    {
                                        // Reordering can expose a separator between
                                        // separately painted text nodes of one inline.
                                        previous.text.push(' ');
                                    }
                                }
                            }
                            let mut underline_leading = 0.;
                            if leads_space
                                && style.underline
                                && run.as_ref().is_some_and(|r| r.style.underline)
                            {
                                let space = run_width(measurer, " ", &style);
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
                        &ctx,
                        styles,
                        content.height > 0. || explicit_height(boxx, styles).is_some(),
                    );
                    new_children.push(ab);
                }
            }
        }
        flush(&mut run, &mut new_children);
        let placed = &mut new_children[first_child..];
        // The baseline of a tall replaced element is its bottom edge.
        // The parent descent added below it must not shift a named anchor.
        let anchor_line_height = lh;
        spans.line_strut = line.empty_strut;
        let (lh, middle_baseline) = align_inline_blocks(
            placed,
            lh,
            boxx,
            styles,
            &spans,
            measurer,
            ctx.quirks_table_basis.is_some(),
        );
        boxx.middle_baseline = middle_baseline.map(|baseline| y - content.y + baseline);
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
                (anchor_line_height - anchor.style.font_size).max(0.)
            };
        }
        position_fragments(&mut new_children[first_child..], &spans);
        // An inline containing an atomic child needs a single decoration
        // around the entire run, including any intervening word spacing.
        for decoration in &spans.mixed_decorations {
            let InlineDecoration {
                first: start,
                last: end,
                members,
                rtl,
                wrapper,
                inner_left,
                inner_right,
                ends_in_space,
            } = decoration;
            let line = &new_children[first_child..];
            // Earlier decorations have already wrapped their text runs.
            // An outer fragment still owns those original inline items.
            // Keep atomic boxes opaque because they form a separate line.
            let inside = |mut b: &LayoutBox| {
                while matches!(b.content, BoxContent::Inline)
                    && !b.node.is_some_and(|id| members.contains(&id))
                {
                    let Some(first) = b.children.first() else {
                        break;
                    };
                    b = first;
                }
                fragment_node(b).is_some_and(|n| members.contains(&n))
            };
            let Some(first) = line.iter().position(inside) else {
                continue;
            };
            let last = line.iter().rposition(inside).unwrap();
            let mut fragment = (**wrapper).clone();
            let first_line = fragment_lines.get(start).is_some_and(|v| v.0 == line_idx);
            let last_line = fragment_lines.get(end).is_some_and(|v| v.1 == line_idx);
            let (left_edge, right_edge) = if *rtl {
                (last_line, first_line)
            } else {
                (first_line, last_line)
            };
            if !left_edge {
                fragment.dimensions.border.left = 0.;
                fragment.dimensions.padding.left = 0.;
                fragment.dimensions.margin.left = 0.;
            }
            if !right_edge {
                fragment.dimensions.border.right = 0.;
                fragment.dimensions.padding.right = 0.;
                fragment.dimensions.margin.right = 0.;
            }
            let left =
                line[first].dimensions.border_box().x - if left_edge { *inner_left } else { 0. };
            let right = line[last].dimensions.border_box();
            let mut right = right.x + right.width + if right_edge { *inner_right } else { 0. };
            // The collapsed separator after an atomic child belongs to
            // the inline that supplied it. It contributes to the outline
            // and the containing block only if retained on this line.
            if *ends_in_space && last_line && !rtl && last + 1 < line.len() {
                right += run_width(measurer, " ", &boxx.style);
            }
            let natural = measurer.line_height(
                fragment.style.font_size,
                fragment.style.font_family.as_deref(),
            );
            let leading = fragment
                .style
                .line_height
                .map_or(0., |h| h - fragment.style.font_size);
            fragment.dimensions.content = Rect {
                x: left,
                y: y + leading * 0.5,
                width: (right - left).max(0.),
                height: natural,
            };
            fragment.children = new_children
                .drain(first_child + first..=first_child + last)
                .collect();
            // The text run initially filled the line before baseline
            // alignment narrowed its hit area. Keep the inline's own metrics.
            for child in &mut fragment.children {
                if matches!(child.content, BoxContent::Text(_)) && child.style.line_height.is_none()
                {
                    child.dimensions.content.height = measurer
                        .line_height(child.style.font_size, child.style.font_family.as_deref());
                }
            }
            // Atomic descendants were measured before the enclosing
            // inline's padding box existed. Resolve their positioned
            // descendants against the final fragment, not the outer block.
            if position_of(&fragment, styles) == style::Position::Relative
                && first_line
                && last_line
            {
                let fragment_ctx = Ctx {
                    positioned: fragment.dimensions.padding_box(),
                    defer_stretch: false,
                    ..ctx.for_children(&fragment, styles)
                };
                crate::block::reanchor_nested_absolutes(
                    &mut fragment,
                    ctx.positioned,
                    true,
                    fragment_ctx,
                    styles,
                    measurer,
                );
            }
            new_children.insert(first_child + first, fragment);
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
        // A mixed inline may have wrapped a decorated text run above.
        // Keep the child's own padding and border inside that wrapper.
        fn gather_runs<'a>(boxes: &'a mut [LayoutBox], runs: &mut Vec<&'a mut LayoutBox>) {
            for b in boxes {
                match b.content {
                    BoxContent::Inline => gather_runs(&mut b.children, runs),
                    BoxContent::Text(_) => runs.push(b),
                    _ => {}
                }
            }
        }
        let mut runs = Vec::new();
        gather_runs(&mut new_children, &mut runs);
        let mut fragments = HashMap::new();
        for (i, run) in runs.iter().enumerate() {
            if let Some(id) = run.node.filter(|id| decorations.contains_key(id)) {
                fragments.entry(id).or_insert((i, i)).1 = i;
            }
        }
        for (i, run) in runs.into_iter().enumerate() {
            let Some(id) = run.node else { continue };
            let Some(&(first, last)) = fragments.get(&id) else {
                continue;
            };
            let (padding, border, rtl) = decorations[&id];
            let (first, last) = if rtl { (last, first) } else { (first, last) };
            let d = &mut run.dimensions;
            d.padding = padding;
            d.border = border;
            if i != first {
                d.padding.left = 0.;
                d.border.left = 0.;
            }
            if i != last {
                d.padding.right = 0.;
                d.border.right = 0.;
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
    total_h.max(cleared_bottom - content.y)
}

fn fragment_node(b: &LayoutBox) -> Option<dom::NodeId> {
    b.node.or_else(|| b.children.iter().find_map(fragment_node))
}

fn is_inline_table(b: &LayoutBox, styles: &HashMap<dom::NodeId, style::ComputedStyle>) -> bool {
    b.anonymous_table
        || style_of(b, styles).is_some_and(|s| s.display_detail == Some("inline-table"))
}

/// Align inline blocks by their last line box. A replaced, empty or
/// overflow-clipped box contributes its bottom margin edge instead.
fn align_inline_blocks(
    line: &mut [LayoutBox],
    height: f32,
    parent: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    spans: &InlineSpans,
    measurer: &dyn TextMeasurer,
    quirks: bool,
) -> (f32, Option<f32>) {
    use style::VerticalAlign as Align;
    let inline_block = |b: &LayoutBox| {
        matches!(b.content, BoxContent::Block | BoxContent::Inline)
            && display_of(b, styles) == style::Display::InlineBlock
            && !b.style.is_button
            && !b.style.is_single_line_input
    };
    // Replaced inline images share their bottom margin edge with adjacent
    // text, even without an explicit inline-block declaration.
    let inline_flex = |b: &LayoutBox| {
        matches!(
            display_of(b, styles),
            style::Display::InlineFlex | style::Display::InlineGrid
        ) && !matches!(b.content, BoxContent::Text(_))
    };
    let mixed = line
        .iter()
        .any(|b| matches!(b.content, BoxContent::Text(_)) && b.style.font_size > 0.);
    let edge_alignment = line.iter().any(|b| {
        (inline_block(b) && matches!(b.style.vertical_align, Align::Top | Align::Bottom))
            || (matches!(b.content, BoxContent::Text(_))
                && matches!(b.style.vertical_align, Align::Middle | Align::Bottom))
    });
    // Equal font sizes do not guarantee equal baselines. Runs with
    // different line heights have different amounts of half-leading.
    let mut text_heights = line.iter().filter_map(|b| match b.content {
        BoxContent::Text(_) if b.style.vertical_align == Align::Baseline => Some((
            b.style.font_size,
            b.style.line_height,
            b.style.font_family.as_deref(),
        )),
        _ => None,
    });
    let mixed_leading = text_heights.next().is_some_and(|first| {
        // A line made entirely of smaller line-height spans still shares
        // its baseline with the enclosing block's strut.
        let taller_strut = first.0 == parent.style.font_size
            && parent
                .style
                .line_height
                .zip(first.1)
                .is_some_and(|(outer, inner)| outer > inner);
        let fallback = first.1.is_none() && first.2.is_some_and(|family| family.contains(','));
        taller_strut || fallback || text_heights.any(|h| h != first)
    });
    if spans.alignments.is_empty()
        && spans.line_strut == LineStrut::default()
        && !mixed_leading
        && !edge_alignment
        && !line.iter().any(|b| {
            matches!(
                b.style.vertical_align,
                Align::Raise(_) | Align::Middle | Align::TextTop | Align::TextBottom
            ) || (inline_flex(b) && b.style.vertical_align == Align::Baseline)
                || (inline_block(b)
                    && (!b.children.is_empty() || b.style.vertical_align == Align::Baseline))
                || (matches!(b.content, BoxContent::Image(_))
                    && (mixed || !quirks || display_of(b, styles) == style::Display::InlineBlock)
                    && b.style.vertical_align == style::VerticalAlign::Baseline)
        })
    {
        return (height, None);
    }
    // Baseline-aligned atomic boxes share the line with the parent font strut.
    let baseline_of = |b: &LayoutBox| {
        let fs = b.style.font_size;
        measurer.line_baseline(fs, b.style.font_family.as_deref(), b.style.line_height)
    };
    let normal_extents = |b: &LayoutBox, text: &str| {
        if b.style.line_height.is_some() {
            return None;
        }
        measurer.normal_font_extents(
            text,
            b.style.font_size,
            b.style.font_weight,
            b.style.font_family.as_deref()?,
        )
    };
    let (mut ascent, mut descent) = normal_extents(parent, "").unwrap_or_else(|| {
        let ascent = baseline_of(parent);
        (
            ascent,
            parent.style.line_height.unwrap_or(parent.style.font_size) - ascent,
        )
    });
    // Even a line consisting solely of replaced elements or empty
    // inline-blocks has a parent-font strut below the baseline.
    if !mixed && parent.style.line_height.is_none() {
        descent =
            measurer.normal_descent(parent.style.font_size, parent.style.font_family.as_deref());
    }
    // Negative leading can put the baseline outside a short line.
    // A missing strut must not clamp either distance to zero.
    if spans.line_strut != LineStrut::default() {
        ascent = ascent.max(spans.line_strut.ascent);
        descent = descent.max(spans.line_strut.descent);
    }
    let mut aligned = Vec::new();
    let mut bottom_aligned = Vec::new();
    let mut groups = HashMap::<dom::NodeId, (f32, f32, bool)>::new();
    let mut bottom_height = 0.0f32;
    let mut has_middle = false;
    for b in line {
        let mb = b.dimensions.margin_box();
        let alignment = b.node.and_then(|id| spans.alignments.get(&id));
        let font = alignment.map_or(parent.style.font_size, |a| a.font);
        let raise = match b.style.vertical_align {
            Align::Baseline | Align::TextTop | Align::TextBottom => 0.,
            Align::Middle => 0.,
            Align::Raise(px) => px,
            Align::Bottom => {
                bottom_height = bottom_height.max(mb.height);
                bottom_aligned.push(b);
                continue;
            }
            _ => continue,
        };
        let extents = match &b.content {
            BoxContent::Text(text) => normal_extents(b, text),
            _ => None,
        };
        let baseline = if inline_flex(b) {
            // The outer line uses the first flex baseline, including the
            // actual font metrics of text inside the flex item.
            let line_baseline = |run: &LayoutBox| {
                let s = &run.style;
                let fs = s.font_size;
                let family = s.font_family.as_deref();
                let Some((above, below)) = measurer.font_extents(fs, family) else {
                    return baseline_of(run);
                };
                let lh = s
                    .line_height
                    .unwrap_or_else(|| measurer.line_height(fs, family));
                above + ((lh - above - below) * 0.5).floor()
            };
            crate::flex::flex_item_baseline(b, false, false, styles, &line_baseline)
        } else if inline_block(b) && !b.style.clips_overflow && !b.style.vertical_flow {
            // An inline table contributes the first row's baseline (§17.5.3).
            let source = style_of(b, styles)
                .and_then(|s| s.extra_properties.get("baseline-source"))
                .map(String::as_str);
            let n = match source {
                Some("first") => 1,
                Some("last") => u32::MAX,
                _ if is_inline_table(b, styles) => 1,
                _ => u32::MAX,
            };
            b.middle_baseline
                .map(|offset| b.dimensions.content.y + offset)
                .or_else(|| crate::flex::measured_line_baseline(b, n, styles, &baseline_of))
                .map_or(mb.height, |y| y - mb.y)
        } else if matches!(b.content, BoxContent::Text(_)) {
            extents.map_or_else(|| baseline_of(b), |(above, _)| above)
        } else {
            mb.height
        };
        let h = if matches!(b.content, BoxContent::Text(_)) {
            let text_height = extents.map_or_else(
                || b.style.line_height.unwrap_or(b.style.font_size),
                |(above, below)| above + below,
            );
            // The original run filled the line. After shifting to the image
            // baseline its hit area must not extend into subsequent lines.
            b.dimensions.content.height = text_height;
            // The line may have started at the height of a taller
            // atomic sibling. Recenter CSSOM fragments on the final run.
            if let Some((offset, height)) = &mut b.inline_font_box {
                *offset = ((text_height - *height) * 0.5).floor();
            }
            text_height
        } else {
            mb.height
        };
        let baseline = match b.style.vertical_align {
            Align::Middle => {
                has_middle = true;
                // The parent baseline lies half an x-height below the midpoint.
                (h + measurer.x_height(
                    font,
                    parent.style.font_weight,
                    parent.style.font_family.as_deref(),
                )) * 0.5
            }
            Align::TextTop => font * 0.8,
            Align::TextBottom => h - font * 0.2,
            _ => baseline + raise,
        } + alignment.map_or(0., |a| a.raise);
        let group = alignment.and_then(|a| a.group);
        if let Some((id, bottom)) = group {
            let entry = groups.entry(id).or_insert((0., 0., bottom));
            entry.0 = entry.0.max(baseline);
            entry.1 = entry.1.max(h - baseline);
        } else {
            ascent = ascent.max(baseline);
            descent = descent.max(h - baseline);
        }
        aligned.push((b, baseline, group));
    }
    // Top and bottom aligned subtrees are independent. Increase the
    // opposite side of the strut only as much as each subtree needs.
    let mut total = height;
    for &(above, below, bottom) in groups.values() {
        total = total.max(above + below);
        if bottom {
            bottom_height = bottom_height.max(above + below);
        }
    }
    ascent = ascent.max(bottom_height - descent);
    total = total.max(ascent + descent);
    for (b, baseline, group) in aligned {
        let origin = group.map_or(ascent, |(id, bottom)| {
            let (above, below, _) = groups[&id];
            if bottom {
                total - below
            } else {
                above
            }
        });
        shift_in_flow_box(b, 0., origin - baseline, false, styles);
    }
    for b in bottom_aligned {
        shift_in_flow_box(b, 0., total - height, false, styles);
    }
    (total, has_middle.then_some(ascent))
}

/// The block container establishes a common grid of tab stops. A span
/// with its own word spacing changes the pen position, not that grid.
pub(crate) fn tab_advance(
    block: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    position: f32,
) -> f32 {
    let s = &block.style;
    let space = run_width(measurer, " ", s);
    let interval = style_of(block, styles)
        .and_then(|cs| cs.extra_properties.get("tab-size"))
        .and_then(|v| {
            if let Some(px) = v.strip_suffix("px") {
                px.parse::<f32>().ok()
            } else {
                v.parse::<f32>().ok().map(|n| n * space)
            }
        })
        .filter(|n| n.is_finite() && *n >= 0.)
        .unwrap_or(8. * space);
    if interval <= 0. {
        return 0.;
    }
    let advance = interval - position.rem_euclid(interval);
    let ch = measurer.text_width("0", s.font_size, s.font_weight, s.font_family.as_deref());
    if advance < 0.5 * ch {
        advance + interval
    } else {
        advance
    }
}

/// Advance width of a text run including per-character and inter-word spacing.
pub(crate) fn run_width(measurer: &dyn TextMeasurer, text: &str, style: &PaintStyle) -> f32 {
    let px = style.font_size;
    let weight = style.font_weight;
    let family = style.font_family.as_deref();
    let letter_spacing = style.letter_spacing;
    let word_spacing = style.word_spacing;
    // Format controls separate collapsible spaces but occupy no advance,
    // even if the selected font has a visible missing-glyph fallback.
    let filtered;
    let text = if !text.is_ascii() && text.contains(['\u{200b}', '\u{feff}']) {
        filtered = text.replace(['\u{200b}', '\u{feff}'], "");
        &filtered[..]
    } else {
        text
    };
    let mut base = if style.kerning {
        measurer.text_width(text, px, weight, family)
    } else {
        measurer.unkerned_width(text, px, weight, family)
    };
    if word_spacing != 0. {
        base += word_spacing * text.matches([' ', '\u{a0}']).count() as f32;
    }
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
        paragraph: bool,
        clear: style::Clear,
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
            run_width(measurer, " ", style)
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

/// Keep adjacent rotated characters in a single shaping run. UAX #50
/// assigns the orientation of the base character to the full grapheme.
fn is_mongolian(c: char) -> bool {
    matches!(c, '\u{1800}'..='\u{18af}' | '\u{11660}'..='\u{1167f}')
}

fn visit_text_runs(
    text: &str,
    style: &PaintStyle,
    measurer: &dyn TextMeasurer,
    mut emit: impl FnMut(&str, bool, f32),
) {
    use icu_properties::{props::VerticalOrientation, CodePointMapData};
    use style::{TextCombineUpright, TextOrientation};
    if let Some(orientation) = style.text_orientation {
        let combine = match style.text_combine_upright {
            TextCombineUpright::None => false,
            TextCombineUpright::All => true,
            TextCombineUpright::Digits(n) => {
                text.len() <= usize::from(n) && text.bytes().all(|b| b.is_ascii_digit())
            }
        };
        if combine {
            emit(text, true, style.font_size);
            return;
        }
        if orientation == TextOrientation::Upright
            || (orientation == TextOrientation::Mixed && !text.is_ascii())
        {
            let mut start = 0;
            let properties = CodePointMapData::<VerticalOrientation>::new();
            for (index, cluster) in grapheme_indices(text) {
                // Mongolian is intrinsically vertical. Its horizontal font
                // representation is turned as one connected run even in upright text.
                let mongolian = cluster.chars().next().is_some_and(is_mongolian);
                let upright = !mongolian
                    && (orientation == TextOrientation::Upright
                        || cluster.chars().next().is_some_and(|ch| {
                            matches!(
                                properties.get(ch),
                                VerticalOrientation::Upright
                                    | VerticalOrientation::TransformedUpright
                            ) || (properties.get(ch) == VerticalOrientation::TransformedRotated
                                && measurer.has_vertical_form(
                                    ch,
                                    style.font_weight,
                                    style.font_family.as_deref(),
                                ))
                        }));
                if upright {
                    if start < index {
                        let run = &text[start..index];
                        emit(run, false, run_width(measurer, run, style));
                    }
                    emit(cluster, true, style.font_size + style.letter_spacing);
                    start = index + cluster.len();
                }
            }
            if start != text.len() {
                let run = &text[start..];
                emit(run, false, run_width(measurer, run, style));
            }
            return;
        }
    }
    emit(text, false, run_width(measurer, text, style));
}

impl InlineItem {
    fn fragment_node(&self) -> Option<dom::NodeId> {
        match self {
            Self::Word { node, .. } => *node,
            Self::Atomic(b) => fragment_node(b),
            Self::Break { .. } => None,
        }
    }

    /// Returns (advance_width, font_size, height, leads_with_space). `height` is the item's
    /// preferred line advance: the element's computed `line-height` if set, else the font metric.
    pub(crate) fn metrics(&self, measurer: &dyn TextMeasurer) -> (f32, f32, f32, bool) {
        self.line_metrics(measurer, false, false)
    }

    pub(crate) fn line_metrics(
        &self,
        measurer: &dyn TextMeasurer,
        rtl_override: bool,
        vertical: bool,
    ) -> (f32, f32, f32, bool) {
        match self {
            InlineItem::Word {
                text,
                style,
                leads_space,
                ..
            } => {
                let mut w = 0.;
                visit_text_runs(
                    &crate::bidi::measurement_text(text, rtl_override),
                    style,
                    measurer,
                    |_, _, length| w += length,
                );
                let lh = style.line_height.unwrap_or_else(|| {
                    measurer.line_height(style.font_size, style.font_family.as_deref())
                });
                (w, style.font_size, lh, *leads_space)
            }
            InlineItem::Atomic(b) => {
                let mb = b.dimensions.margin_box();
                if vertical {
                    (mb.height, b.style.font_size, mb.width, false)
                } else {
                    (mb.width, b.style.font_size, mb.height, false)
                }
            }
            InlineItem::Break {
                font_size,
                line_height,
                ..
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

#[derive(Clone, Copy, Default, PartialEq)]
struct LineStrut {
    ascent: f32,
    descent: f32,
}

impl LineStrut {
    fn include(&mut self, other: Self) {
        self.ascent = self.ascent.max(other.ascent);
        self.descent = self.descent.max(other.descent);
    }
}

#[derive(Default)]
struct InlineSpans {
    parent_font: Option<f32>,
    empty_struts: HashMap<usize, LineStrut>,
    break_edges: HashMap<usize, (f32, f32, f32)>,
    line_strut: LineStrut,
    alignments: HashMap<dom::NodeId, InlineAlignment>,
    bidi: crate::bidi::Boundaries,
    // Preserve empty inline positions without introducing line-break opportunities.
    empty: Vec<(usize, LayoutBox)>,
    soft_breaks: std::collections::HashSet<usize>,
    // First source space at a style boundary, before CSS collapses its siblings.
    spaces: HashMap<usize, (Rc<PaintStyle>, Option<dom::NodeId>)>,
    has_nowrap: bool,
    pointer_parent: Option<dom::NodeId>,
    pointer_targets: HashMap<dom::NodeId, dom::NodeId>,
    has_relative_pseudo: bool,
    relative_ancestors: HashMap<dom::NodeId, Vec<dom::NodeId>>,
    decorations: HashMap<dom::NodeId, (Edges, Edges, bool)>,
    mixed_decorations: Vec<InlineDecoration>,
    wrap_groups: HashMap<usize, (f32, usize)>,
    wrapping: bool,
}

/// Inline backgrounds also cover space reserved by descendant margins.
/// Keep that area separate from the inline's own padding and border.
struct InlineDecoration {
    first: dom::NodeId,
    last: dom::NodeId,
    members: std::collections::HashSet<dom::NodeId>,
    rtl: bool,
    wrapper: Box<LayoutBox>,
    inner_left: f32,
    inner_right: f32,
    ends_in_space: bool,
}

/// A single text run can carry its inline ancestor's edges through
/// undecorated inline wrappers. Collapsed indentation creates no fragment.
fn single_inline_text(mut children: &mut [LayoutBox]) -> Option<&mut LayoutBox> {
    loop {
        let mut visible = children.iter_mut().filter(|b| {
            !matches!(&b.content, BoxContent::Text(text)
                if !b.style.white_space.preserves_spaces()
                    && text.bytes().all(|c| c.is_ascii_whitespace()))
        });
        let only = visible.next()?;
        if visible.next().is_some() {
            return None;
        }
        match only.content {
            BoxContent::Text(_) => return Some(only),
            BoxContent::Inline
                if only.style.background_color.is_none()
                    && only.dimensions.border == Edges::default()
                    && only.dimensions.padding == Edges::default() =>
            {
                children = &mut only.children
            }
            _ => return None,
        }
    }
}

struct InlineAlignment {
    font: f32,
    raise: f32,
    group: Option<(dom::NodeId, bool)>,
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
            ..
        },
        InlineItem::Word {
            text: b,
            style: r,
            node: second,
            leads_space: false,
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
            width += run_width(measurer, " ", style);
        }
        width += item.metrics(measurer).0 + leading + trailing;
    }
    Some(width)
}

/// Collect one text segment between forced line breaks.
fn collect_text_items(
    text: &str,
    paint: &Rc<PaintStyle>,
    node: Option<dom::NodeId>,
    out: &mut Vec<InlineItem>,
    spans: &mut InlineSpans,
) {
    // A combined text node is one unbreakable inline unit. Its own
    // collapsible space is processed inside that unit, not on the outer line.
    if paint.text_orientation.is_some()
        && paint.text_combine_upright == style::TextCombineUpright::All
    {
        let text = if paint.white_space.preserves_spaces() || text == " " {
            text
        } else {
            text.trim_matches(is_collapsible_space)
        };
        if !text.is_empty() {
            let mut combined = Rc::clone(paint);
            Rc::make_mut(&mut combined).letter_spacing = 0.;
            out.push(InlineItem::Word {
                text: text.to_owned(),
                style: combined,
                node,
                leads_space: matches!(
                    out.last(),
                    Some(InlineItem::Word {
                        ends_space: true,
                        ..
                    })
                ),
                ends_space: false,
                leading: 0.,
                trailing: 0.,
            });
        }
        return;
    }
    if paint.white_space.preserves_spaces() {
        // The last normal run may own one collapsed space in
        // addition to this run's preserved leading whitespace.
        let mut separated = matches!(
            out.last(),
            Some(InlineItem::Word {
                ends_space: true,
                ..
            })
        );
        let mut emit = |segment: &str| {
            out.push(InlineItem::Word {
                text: segment.to_owned(),
                style: Rc::clone(paint),
                node,
                leads_space: std::mem::take(&mut separated),
                ends_space: false,
                leading: 0.,
                trailing: 0.,
            });
        };
        // A tab must be measured at placement time, separately
        // from the segments before and after it.
        for part in text.split_inclusive('\t') {
            let mut rest = part.trim_end_matches('\t');
            match paint.white_space {
                style::WhiteSpace::PreWrap => {
                    while !rest.is_empty() {
                        let space = rest.starts_with(' ');
                        let end = rest.find(|c| (c == ' ') != space).unwrap_or(rest.len());
                        emit(&rest[..end]);
                        rest = &rest[end..];
                    }
                }
                style::WhiteSpace::BreakSpaces if !rest.is_empty() => {
                    for segment in crate::linebreak::break_spaces(rest, paint.word_break) {
                        emit(segment);
                    }
                }
                _ if !rest.is_empty() => emit(rest),
                _ => {}
            }
            if part.ends_with('\t') {
                emit("\t");
            }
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
        if text.starts_with(is_collapsible_space) && !out.is_empty() {
            spans
                .spaces
                .entry(start)
                .or_insert_with(|| (Rc::clone(paint), node));
        }
        let separated = text.starts_with(is_collapsible_space)
            || matches!(
                out.last(),
                Some(InlineItem::Word {
                    ends_space: true,
                    ..
                })
            );
        for word in text.split(is_collapsible_space).filter(|w| !w.is_empty()) {
            // A word is the atomic unit the line-filling loop wraps between, so any
            // break opportunity *inside* it has to be expressed by emitting several
            // words. Ideographic text has no spaces and would otherwise be one
            // unbreakable run. Only the first piece inherits the preceding space;
            // an ideographic break inserts nothing between the pieces.
            if word.starts_with('\u{200b}') {
                spans.soft_breaks.insert(out.len());
            }
            // A zero-width space between ordinary spaces keeps them
            // separate during collapsing. An isolated wbr only permits a break.
            if word == "\u{200b}" && text.contains(is_collapsible_space) {
                out.push(InlineItem::Word {
                    text: word.to_owned(),
                    style: Rc::clone(paint),
                    node,
                    leads_space: separated || out.len() != start,
                    ends_space: false,
                    leading: 0.,
                    trailing: 0.,
                });
                continue;
            }
            for (i, seg) in word
                .split('\u{200b}')
                .filter(|s| !s.is_empty())
                .flat_map(|part| crate::linebreak::segments(part, paint.word_break))
                .enumerate()
            {
                out.push(InlineItem::Word {
                    text: seg.to_string(),
                    style: Rc::clone(paint),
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
        if text.ends_with(is_collapsible_space) {
            if paint.white_space == style::WhiteSpace::Normal {
                spans.soft_breaks.insert(out.len());
            }
            spans
                .spaces
                .entry(out.len())
                .or_insert_with(|| (Rc::clone(paint), node));
            // A generated quote or string may consist only of
            // collapsible space. Carry it to the next word even
            // when this run contributed no glyphs of its own.
            match out.last_mut() {
                Some(InlineItem::Word { ends_space, .. }) => *ends_space = true,
                Some(InlineItem::Atomic(b)) => b.trailing_space = true,
                _ => {}
            }
        }
    }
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
                // Resolve against the containing block before flattening an
                // inline or shrink-to-fit sizing an atomic box.
                resolve_padding(&mut child, cs, cb_width);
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
            // Lay the atomic box out as a block at a tentative origin (0,0); it'll be repositioned on
            // its line. An atomic box with an EXPLICIT width (px or %) resolves it against the inline
            // formatting context's width (`cb_width`) — so e.g. `width:73%` works. An AUTO-width
            // inline-block fits the available width between its intrinsic limits.
            let m = child.dimensions.margin;
            // A textarea resolves its own auto size from its grid. Keep the real
            // containing block for percentage constraints on that intrinsic size.
            let textarea = child.textarea_grid.is_some();
            // Table layout computes its own preferred width across all columns.
            let table = is_inline_table(&child, styles);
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
                    && (display_of(&child, styles) == style::Display::InlineBlock
                        || style_of(&child, styles).is_some_and(|s| {
                            // A single automatic grid column can shrink to the
                            // longest unbreakable run just like an inline block.
                            s.display == style::Display::InlineGrid
                                && !s.width_max_content
                                && s.grid_template_columns.is_empty()
                                && s.grid_auto_columns
                                    .iter()
                                    .all(|t| *t == style::TrackSize::Auto)
                                && !s.grid_lanes
                                && !s
                                    .extra_properties
                                    .get("grid-auto-flow")
                                    .is_some_and(|v| v.starts_with("column"))
                        }))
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
            let basis_width = if display_of(&child, styles) == style::Display::InlineGrid {
                cb_width
            } else {
                width
            };
            crate::block::layout_block_with_basis(
                &mut child,
                containing,
                basis_width,
                atomic_ctx,
                styles,
                measurer,
            );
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
                for segment in text.split_inclusive(['\u{2028}', '\u{2029}']) {
                    let run = segment.trim_end_matches(['\u{2028}', '\u{2029}']);
                    if !run.is_empty() {
                        collect_text_items(run, &paint, node, out, spans);
                    }
                    if segment.len() != run.len() {
                        out.push(InlineItem::Break {
                            clear: style::Clear::None,
                            font_size: paint.font_size,
                            line_height: paint.line_height,
                            paragraph: segment.ends_with('\u{2029}'),
                        });
                    }
                }
            }
            BoxContent::LineBreak => {
                out.push(InlineItem::Break {
                    paragraph: true,
                    clear: clear_of(&child, styles),
                    font_size: child.style.font_size,
                    line_height: child.style.line_height,
                });
            }
            BoxContent::Inline => {
                let d = child.dimensions;
                let rtl =
                    style_of(&child, styles).is_some_and(|s| s.direction == style::Direction::Rtl);
                if d.padding != Edges::default() || d.border != Edges::default() {
                    // A forced break splits the inline into separate text nodes.
                    // Keep the inline-start and inline-end edges only on the
                    // respective boundary fragments, even in an opposite-direction paragraph.
                    let mut parts = child
                        .children
                        .split_mut(|c| matches!(c.content, BoxContent::LineBreak))
                        .filter_map(single_inline_text)
                        .peekable();
                    let mut first = true;
                    while let Some(text) = parts.next() {
                        let last = parts.peek().is_none();
                        let (mut padding, mut border) = (d.padding, d.border);
                        if !(if rtl { last } else { first }) {
                            padding.left = 0.;
                            border.left = 0.;
                        }
                        if !(if rtl { first } else { last }) {
                            padding.right = 0.;
                            border.right = 0.;
                        }
                        text.style.border_color = child.style.border_color;
                        text.style.border_colors = child.style.border_colors;
                        text.style.border_styles = child.style.border_styles;
                        if let Some(id) = text.node {
                            spans.decorations.insert(id, (padding, border, rtl));
                        }
                        first = false;
                    }
                }
                let start = out.len();
                spans.has_relative_pseudo |= child.style.relative_pseudo.is_some();
                let close = spans.bidi.open(start, style_of(&child, styles));
                let outer = spans.pointer_parent;
                if child.style.accepts_pointer_events() && child.node.is_some() {
                    spans.pointer_parent = child.node;
                }
                let parent_font = spans.parent_font.replace(child.style.font_size);
                let parent_wraps = spans.wrapping;
                spans.wrapping = !matches!(
                    child.style.white_space,
                    style::WhiteSpace::Nowrap | style::WhiteSpace::Pre
                );
                // Text directly inside an aligned subtree forms anonymous
                // inline boxes. The subtree moves as a unit, while those
                // boxes share a baseline with nested in-flow text.
                let group_text = matches!(
                    child.style.vertical_align,
                    style::VerticalAlign::Top | style::VerticalAlign::Bottom
                ) && child
                    .children
                    .iter()
                    .any(|b| matches!(b.content, BoxContent::Inline));
                if group_text {
                    for run in &mut child.children {
                        if matches!(run.content, BoxContent::Text(_)) {
                            run.style.vertical_align = style::VerticalAlign::Baseline;
                        }
                    }
                }
                collect_inline_items(
                    &mut child.children,
                    ctx,
                    containing_size,
                    styles,
                    measurer,
                    out,
                    spans,
                );
                spans.parent_font = parent_font;
                // text-top and text-bottom align to the enclosing inline's
                // font, even after the wrapper has been flattened.
                if let Some(font) = parent_font.filter(|_| {
                    matches!(
                        child.style.vertical_align,
                        style::VerticalAlign::TextTop | style::VerticalAlign::TextBottom
                    )
                }) {
                    for item in &out[start..] {
                        if let InlineItem::Word { node: Some(id), .. } = item {
                            spans.alignments.entry(*id).or_insert(InlineAlignment {
                                font,
                                raise: 0.,
                                group: None,
                            });
                        }
                    }
                }
                // A transparent nested inline exposes its enclosing inline's
                // background, including when bidi reorders the fragments.
                if child.style.background_color.is_some() {
                    for item in &mut out[start..] {
                        if let InlineItem::Word { style, .. } = item {
                            // Copying an ancestor background onto a taller
                            // descendant would extend it outside its own line box.
                            if style.background_color.is_none()
                                && style.font_size == child.style.font_size
                                && style.line_height == child.style.line_height
                            {
                                let run = Rc::make_mut(style);
                                run.background_color = child.style.background_color;
                                run.background_alpha = child.style.background_alpha;
                            }
                        }
                    }
                }
                // A raised inline shifts nested baseline runs as a unit.
                // Its own text already carries the inline's alignment.
                if let style::VerticalAlign::Raise(px) = child.style.vertical_align {
                    for item in &mut out[start..] {
                        if let InlineItem::Word { style, .. } = item {
                            if style.vertical_align == style::VerticalAlign::Baseline {
                                Rc::make_mut(style).vertical_align =
                                    style::VerticalAlign::Raise(px);
                            }
                        }
                    }
                }
                spans.bidi.close(out.len(), close);
                // Preserve the intermediate inline's font and baseline
                // offset when flattening nested atomic inline boxes.
                if let Some(wrapper) = child.node {
                    use style::VerticalAlign as Align;
                    for item in &out[start..] {
                        let id = match item {
                            InlineItem::Atomic(b)
                                if child.style.vertical_align != Align::Baseline
                                    || matches!(
                                        b.style.vertical_align,
                                        Align::TextTop | Align::TextBottom
                                    ) =>
                            {
                                b.node
                            }
                            InlineItem::Word { node, .. } if group_text => *node,
                            _ => None,
                        };
                        let Some(id) = id else { continue };
                        let a = spans.alignments.entry(id).or_insert(InlineAlignment {
                            font: child.style.font_size,
                            raise: 0.,
                            group: None,
                        });
                        if a.group.is_some() {
                            continue;
                        }
                        match child.style.vertical_align {
                            Align::Raise(px) => a.raise += px,
                            Align::Top | Align::Bottom => {
                                a.group =
                                    Some((wrapper, child.style.vertical_align == Align::Bottom))
                            }
                            _ => {}
                        }
                    }
                }
                spans.pointer_parent = outer;
                spans.wrapping = parent_wraps;
                if out.len() == start {
                    // An empty inline creates a line only if it has inline-axis
                    // edges. Vertical decorations paint outside the line box.
                    if let Some(height) = child.style.line_height.filter(|_| {
                        child.dimensions.margin_box().width == 0.
                            && child.dimensions.border_box().width == 0.
                    }) {
                        // An empty inline alone does not create a line. Where
                        // adjacent content does, its half-leading participates.
                        let at = if matches!(out.last(), None | Some(InlineItem::Break { .. })) {
                            start
                        } else {
                            start - 1
                        };
                        let ascent = crate::flex::text_baseline(&child);
                        spans
                            .empty_struts
                            .entry(at)
                            .or_default()
                            .include(LineStrut {
                                ascent,
                                descent: height - ascent,
                            });
                    }
                    let d = &mut child.dimensions;
                    if child.empty_anchor {
                        // Keep the insertion point without contributing line height or width.
                        out.push(InlineItem::Atomic(Box::new(child)));
                    } else if d.margin_box().width != 0. || d.border_box().width != 0. {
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
                if let Some(id) = child
                    .node
                    .filter(|_| position_of(&child, styles) == style::Position::Relative)
                {
                    for item in &out[start..] {
                        let node = match item {
                            InlineItem::Word { node, .. } => *node,
                            InlineItem::Atomic(b) => fragment_node(b),
                            InlineItem::Break { .. } => None,
                        };
                        if let Some(node) = node {
                            let ancestors = spans.relative_ancestors.entry(node).or_default();
                            if ancestors.last() != Some(&id) {
                                ancestors.push(id);
                            }
                        }
                    }
                }
                // The wrapper disappears during flattening. Attach its inline spacing to
                // the boundary fragments so it neither wraps alone nor repeats on
                // continuation lines. Nested wrappers contribute cumulatively.
                let d = &child.dimensions;
                let (left, right) = if child.style.vertical_flow {
                    let top = d.padding.top + d.margin.top + d.border.top;
                    let bottom = d.padding.bottom + d.margin.bottom + d.border.bottom;
                    if ctx.parent_flow.0 == style::WritingMode::SidewaysLr {
                        (bottom, top)
                    } else {
                        (top, bottom)
                    }
                } else {
                    (
                        d.padding.left + d.margin.left + d.border.left,
                        d.padding.right + d.margin.right + d.border.right,
                    )
                };
                let rtl = rtl
                    && (crate::bidi::rtl_override(style_of(&child, styles))
                        || !crate::bidi::unbroken_ltr(&out[start..]));
                // If the nested inline has its own background, its text
                // cannot carry the parent background into the margin or padding.
                if child.style.background_color.is_some() {
                    if let (
                        Some(InlineItem::Word {
                            node: Some(first),
                            style,
                            leading,
                            ..
                        }),
                        Some(InlineItem::Word {
                            node: Some(last),
                            trailing,
                            ..
                        }),
                    ) = (out[start..].first(), out[start..].last())
                    {
                        if first == last
                            && style.background_color != child.style.background_color
                            && (d.padding != Edges::default() || *leading != 0. || *trailing != 0.)
                        {
                            spans.mixed_decorations.push(InlineDecoration {
                                first: *first,
                                last: *last,
                                members: std::collections::HashSet::from([*first]),
                                rtl,
                                wrapper: Box::new(child.clone()),
                                inner_left: *leading,
                                inner_right: *trailing,
                                ends_in_space: false,
                            });
                        }
                    }
                }
                let (start_edge, end_edge) = if rtl { (right, left) } else { (left, right) };
                match out[start..].first_mut() {
                    Some(InlineItem::Word { trailing, .. }) if rtl => *trailing += start_edge,
                    Some(InlineItem::Word { leading, .. }) => *leading += start_edge,
                    Some(InlineItem::Atomic(b)) => b.dimensions.margin.left += left,
                    // A decorated inline opening immediately before a forced
                    // break still contributes its edge and strut to this line.
                    Some(InlineItem::Break { .. }) if start_edge != 0. => {
                        let e = spans.break_edges.entry(start).or_default();
                        e.0 += start_edge;
                        e.1 = e.1.max(child.style.line_height.unwrap_or_else(|| {
                            measurer.line_height(
                                child.style.font_size,
                                child.style.font_family.as_deref(),
                            )
                        }));
                        e.2 = e.2.max(child.style.font_size);
                    }
                    _ => {}
                }
                // A final preserved newline has no painted fragment.
                match out[start..]
                    .iter_mut()
                    .rev()
                    .find(|item| !matches!(item, InlineItem::Break { .. }))
                {
                    Some(InlineItem::Word { leading, .. }) if rtl => *leading += end_edge,
                    Some(InlineItem::Word { trailing, .. }) => *trailing += end_edge,
                    Some(InlineItem::Atomic(b)) => b.dimensions.margin.right += right,
                    _ => {}
                }
                if d.border != Edges::default()
                    || (d.padding != Edges::default() && child.style.background_color.is_some())
                {
                    let node = InlineItem::fragment_node;
                    if let (Some(first), Some(last)) = (
                        out[start..].iter().find_map(node),
                        out[start..].iter().rev().find_map(node),
                    ) {
                        // Forced breaks between single text runs already have
                        // sliced edges assigned directly to those runs.
                        let sliced = out[start..]
                            .iter()
                            .any(|item| matches!(item, InlineItem::Break { .. }))
                            && out[start..]
                                .iter()
                                .filter_map(node)
                                .all(|id| spans.decorations.contains_key(&id));
                        if first != last && !sliced {
                            spans.mixed_decorations.push(InlineDecoration {
                                first,
                                last,
                                members: out[start..].iter().filter_map(node).collect(),
                                rtl,
                                wrapper: Box::new(child.clone()),
                                inner_left: 0.,
                                inner_right: 0.,
                                ends_in_space: matches!(out.last(), Some(InlineItem::Atomic(b)) if b.trailing_space),
                            });
                        }
                    }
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
                            child.dimensions.content.width = cb_width;
                            if let Some(ratio) = child.style.auto_image_ratio {
                                child.dimensions.content.height = cb_width / ratio;
                            }
                        }
                        let max_width = child.max_width(cs);
                        crate::intrinsic::limit_image_size(
                            &mut child.dimensions.content,
                            cs,
                            max_width,
                            child.style.independent_image_axes,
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
                let separated = text.starts_with(is_collapsible_space)
                    || out.last().is_some_and(|w| w.ends_space);
                for word in text.split(is_collapsible_space).filter(|w| !w.is_empty()) {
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
                if text.ends_with(is_collapsible_space) {
                    if let Some(last) = out.last_mut() {
                        last.ends_space = true;
                    }
                }
                if !text.is_empty() {
                    can_join = !text.ends_with(is_collapsible_space);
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

#[test]
fn collapsed_space_in_an_independent_run_separates_neighbors() {
    let words = ["before", " ", "after"]
        .map(|text| LayoutBox::new(BoxContent::Text(text.into()), PaintStyle::default(), None));
    let mut output = Vec::new();
    collect_inline_words(&words, &mut output, &|_| true);
    assert_eq!(output.len(), 2);
    assert!(output[0].ends_space);
    assert!(output[1].leads_space);
    assert!(!output[1].joins_previous);
}
