use crate::*;
#[path = "collapsed.rs"]
mod collapsed;
use std::collections::HashMap;

// ---------------------------------------------------------------------------------------------
// Table layout (table formatting context)
// ---------------------------------------------------------------------------------------------

/// One table cell, lifted out of the table subtree for grid placement. `boxx` is the cell's own
/// `LayoutBox` (a `display: table-cell` box, with its content children); `col`/`row` are its
/// 0-based grid position; `colspan`/`rowspan` how many columns/rows it covers.
pub(crate) struct TableCell {
    boxx: LayoutBox,
    col: usize,
    row: usize,
    colspan: usize,
    rowspan: usize,
}

// Per-layout snapshot of every table cell's `colspan`/`rowspan` (keyed by the cell's DOM node id).
// Populated by [`layout_document`] from the DOM (where the attributes live) and read by
// [`layout_table`], which only has the styles map and the box tree — not the document. A
// thread-local keeps the spans out of the hot `LayoutBox`/`BoxContent` types (which a prior agent
// warned must stay small for deep-nesting stack safety) without threading a new parameter through
// every layout function.
thread_local! {
    static TABLE_SPANS: std::cell::RefCell<HashMap<dom::NodeId, (usize, usize)>> =
        std::cell::RefCell::new(HashMap::new());
}

/// Scan the whole document for `<td>`/`<th>` cells (or any element with a `colspan`/`rowspan`
/// attribute) and record their `(colspan, rowspan)` into the thread-local span snapshot. Values are
/// clamped to `[1, 1000]` so a hostile `colspan=100000000` can't blow up the column model.
pub(crate) fn capture_table_spans(doc: &dom::Document) {
    fn parse_span(el: &dom::ElementData, name: &str) -> usize {
        el.attrs
            .get(name)
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(1)
            .clamp(1, 1000)
    }
    TABLE_SPANS.with(|t| {
        let mut map = t.borrow_mut();
        map.clear();
        for id in (0..doc.len()).map(dom::NodeId) {
            if let dom::NodeData::Element(el) = &doc.get(id).data {
                let tag = el.tag.to_ascii_lowercase();
                // `<col>`/`<colgroup>` use the `span` attribute; cells use `colspan`. Store both in
                // the colspan channel so `col_span_attr`/`table_span` can read them uniformly.
                let cs = if tag == "col" || tag == "colgroup" {
                    parse_span(el, "span")
                } else {
                    parse_span(el, "colspan")
                };
                let rs = parse_span(el, "rowspan");
                if cs != 1 || rs != 1 {
                    map.insert(id, (cs, rs));
                }
            }
        }
    });
}

/// The `colspan` (`name == "colspan"`) or `rowspan` of a cell box, read from the thread-local span
/// snapshot (default 1 when the cell has no such attribute).
pub(crate) fn table_span(cell: &LayoutBox, name: &str) -> usize {
    let node = match cell.node {
        Some(n) => n,
        None => return 1,
    };
    TABLE_SPANS.with(|t| {
        t.borrow()
            .get(&node)
            .map(|(c, r)| if name == "colspan" { *c } else { *r })
            .unwrap_or(1)
    })
}

#[derive(Default)]
struct TableRow {
    node: Option<dom::NodeId>,
    group: Option<dom::NodeId>,
    cells: Vec<LayoutBox>,
    min_height: f32,
}

/// In vertical writing modes rows stack horizontally. Both exported
/// baselines are row baselines (the first baseline of participating cells).
/// Captions shift the grid but never supply either baseline.
pub(crate) fn vertical_table_metrics(
    table: &LayoutBox,
    cs: &style::ComputedStyle,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> Option<(f32, f32, f32)> {
    let mut before = 0.;
    let mut after = 0.;
    for caption in table
        .children
        .iter()
        .filter(|c| display_of(c, styles) == style::Display::TableCaption)
    {
        let m = caption.dimensions.margin;
        let width = intrinsic_width(caption, styles, measurer) + m.left + m.right;
        if style_of(caption, styles)?.caption_side_bottom {
            after += width;
        } else {
            before += width;
        }
    }
    let spacing = if cs.border_collapse == style::BorderCollapse::Collapse {
        0.
    } else {
        cs.border_spacing
    };
    let mut width = before + spacing;
    let mut first = None;
    let mut last = 0.;
    for row in collect_table_rows(&mut table.clone(), styles) {
        let mut ascent = 0f32;
        let mut descent = 0f32;
        for cell in row.cells {
            if table_span(&cell, "rowspan") > 1 {
                return None;
            }
            let (size, baseline, _) =
                crate::intrinsic::vertical_atomic_metrics(&cell, styles, measurer)?;
            let d = cell.dimensions;
            let left = d.border.left + d.padding.left;
            let right = d.border.right + d.padding.right;
            let (start, end) = if cs.writing_mode.block_reversed() {
                (right, left)
            } else {
                (left, right)
            };
            ascent = ascent.max(start + baseline);
            descent = descent.max(size - baseline + end);
        }
        last = width + ascent;
        first.get_or_insert(last);
        width += ascent + descent + spacing;
    }
    width += after;
    Some((width, first?, width - last))
}

/// Gather the table's structure: descend through row-group wrappers (`thead`/`tbody`/`tfoot`,
/// recognized by `display`) and direct `<tr>` rows, in the spec's visual order (header groups
/// first, then body groups + direct rows in document order, then footer groups). Each returned
/// row retains its minimum height even when it has no cells.
/// Caption boxes are pulled out separately by the caller.
fn collect_table_rows(
    table: &mut LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Vec<TableRow> {
    // Split the table's direct children into header groups / body content / footer groups.
    let mut headers: Vec<TableRow> = Vec::new();
    let mut bodies: Vec<TableRow> = Vec::new();
    let mut footers: Vec<TableRow> = Vec::new();

    // Drain the table's children so we can move cells out by value.
    let children = std::mem::take(&mut table.children);
    let mut implicit = AnonymousRow::default();
    for child in children {
        let d = display_of(&child, styles);
        match d {
            style::Display::TableRow
            | style::Display::TableHeaderGroup
            | style::Display::TableFooterGroup
            | style::Display::TableRowGroup
            | style::Display::TableCaption
            | style::Display::TableColumn
            | style::Display::TableColumnGroup => {}
            _ => {
                implicit.push(child, styles);
                continue;
            }
        }
        implicit.finish(&mut bodies);
        match d {
            style::Display::TableRow => {
                bodies.push(extract_cells(child, styles));
            }
            style::Display::TableHeaderGroup => {
                collect_group_rows(child, styles, &mut headers);
            }
            style::Display::TableFooterGroup => {
                collect_group_rows(child, styles, &mut footers);
            }
            style::Display::TableRowGroup => {
                collect_group_rows(child, styles, &mut bodies);
            }
            _ => {}
        }
    }
    implicit.finish(&mut bodies);
    let mut rows = headers;
    rows.append(&mut bodies);
    rows.append(&mut footers);
    rows
}

/// One entry per declared track. A column may inherit its group's
/// width and paint over its group's background.
#[derive(Clone, Copy, Default)]
struct Column<'a> {
    node: Option<dom::NodeId>,
    group: Option<dom::NodeId>,
    sizing: Option<&'a style::ComputedStyle>,
    measured_width: Option<f32>,
    background: Option<style::Rgba>,
}

impl Column<'_> {
    fn width(&self, available: Option<f32>) -> Option<f32> {
        let s = self.sizing?;
        let resolve = |v: style::SizeConstraint| match v {
            style::SizeConstraint::Px(px) => Some(px),
            _ => available.map(|w| v.resolve(w)),
        };
        let mut width = self
            .measured_width
            .or_else(|| available.map_or(s.width, |w| s.resolve_width(w)));
        if let Some(max) = s.max_width.and_then(resolve) {
            width = width.map(|w| w.min(max));
        }
        if let Some(min) = s.min_width.and_then(resolve) {
            width = Some(width.unwrap_or_default().max(min));
        }
        width
    }
}

fn table_background(b: &LayoutBox) -> Option<style::Rgba> {
    // A track with an image paints its background color beneath the
    // image on the track itself. Repeating it on cells hides the image.
    if b.style
        .extras
        .as_ref()
        .is_some_and(|e| !e.background_images.is_empty() || e.background_gradient.is_some())
    {
        return None;
    }
    b.style
        .background_color
        .map(|(r, g, b_channel)| style::Rgba {
            r,
            g,
            b: b_channel,
            a: b.style.background_alpha,
        })
}

fn columns<'a>(
    table: &LayoutBox,
    styles: &'a HashMap<dom::NodeId, style::ComputedStyle>,
) -> Vec<Column<'a>> {
    let column = |b: &LayoutBox, group: Column<'a>| Column {
        node: b.node,
        group: group.node,
        measured_width: b.measured_ch_width.or_else(|| {
            group
                .measured_width
                .filter(|_| explicit_width(b, styles).is_none())
        }),
        sizing: style_of(b, styles)
            .filter(|s| s.resolve_width(0.).is_some() || s.min_width.is_some())
            .or(group.sizing),
        background: table_background(b).or(group.background),
    };
    let mut out = Vec::new();
    for child in &table.children {
        let d = display_of(child, styles);
        if !matches!(
            d,
            style::Display::TableColumn | style::Display::TableColumnGroup
        ) {
            continue;
        }
        let own = column(child, Column::default());
        let start = out.len();
        if d == style::Display::TableColumnGroup {
            for col in &child.children {
                if display_of(col, styles) == style::Display::TableColumn {
                    out.extend(std::iter::repeat_n(column(col, own), col_span_attr(col)));
                }
            }
        }
        if out.len() == start {
            out.extend(std::iter::repeat_n(own, col_span_attr(child)));
        }
    }
    out
}

/// The `span` attribute of a `<col>`/`<colgroup>` box (default 1), read from the table-span
/// snapshot captured at build time (stored under the "colspan" channel).
pub(crate) fn col_span_attr(col: &LayoutBox) -> usize {
    let node = match col.node {
        Some(n) => n,
        None => return 1,
    };
    TABLE_SPANS.with(|t| t.borrow().get(&node).map(|(c, _)| (*c).max(1)).unwrap_or(1))
}

pub(crate) fn is_table_part(display: style::Display) -> bool {
    use style::Display;
    matches!(
        display,
        Display::TableRow
            | Display::TableCell
            | Display::TableRowGroup
            | Display::TableHeaderGroup
            | Display::TableFooterGroup
            | Display::TableColumn
            | Display::TableColumnGroup
            | Display::TableCaption
    )
}

/// CSS 2.1 §17.2.1. Generate the missing table parent before grouping
/// mixed inline and block runs. In an inline parent the wrapper is itself
/// atomic inline, so text on either side can share its line.
pub(crate) fn wrap_table_runs(
    children: &mut Vec<LayoutBox>,
    parent: &style::ComputedStyle,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) {
    use style::Display;
    if parent.display_detail == Some("inline-table")
        || !matches!(
            parent.display,
            Display::Block
                | Display::Inline
                | Display::InlineBlock
                | Display::TableCell
                | Display::TableCaption
        )
    {
        return;
    }
    let part = |child: &LayoutBox| is_table_part(display_of(child, styles));
    if !children.iter().any(part) {
        return;
    }
    let mut source = std::mem::take(children).into_iter().peekable();
    while let Some(first) = source.next() {
        if !part(&first) {
            children.push(first);
            continue;
        }
        let kind = if parent.display == Display::Inline {
            BoxContent::Inline
        } else {
            BoxContent::Block
        };
        let mut table = LayoutBox::new(kind, PaintStyle::default(), None);
        table.anonymous_table = true;
        table.style.border_collapse = parent.border_collapse;
        table.children.push(first);
        while let Some(next) = source.next_if(part) {
            table.children.push(next);
        }
        // Spaces between table parts disappear. Only a separator after
        // the last part belongs to the surrounding inline context.
        if parent.display == Display::Inline {
            table.trailing_space = table
                .children
                .last()
                .is_some_and(|last| last.trailing_space);
        }
        children.push(table);
    }
}

/// CSS 2.1 §17.2.1. Misparented cells share an implicit row. Within a
/// row, contiguous non-cell content shares a single anonymous cell.
#[derive(Default)]
struct AnonymousRow {
    cells: Vec<LayoutBox>,
    loose: Vec<LayoutBox>,
}

impl AnonymousRow {
    fn flush_cell(&mut self) {
        // Discard whitespace *only* when the entire run between table
        // parts consists of separators. Preserved spaces next to inline
        // content belong to the generated cell.
        if self.loose.iter().all(|item| match &item.content {
            BoxContent::Text(text) => text.chars().all(|c| c.is_ascii_whitespace()),
            BoxContent::LineBreak => true,
            _ => false,
        }) {
            self.loose.clear();
        } else {
            self.cells
                .push(make_anonymous(std::mem::take(&mut self.loose)));
        }
    }

    fn push(&mut self, child: LayoutBox, styles: &HashMap<dom::NodeId, style::ComputedStyle>) {
        if is_out_of_flow(&child, styles) {
            return;
        }
        if display_of(&child, styles) == style::Display::TableCell {
            self.flush_cell();
            self.cells.push(child);
        } else {
            self.loose.push(child);
        }
    }

    fn finish(&mut self, rows: &mut Vec<TableRow>) {
        self.flush_cell();
        if !self.cells.is_empty() {
            rows.push(TableRow {
                cells: std::mem::take(&mut self.cells),
                ..Default::default()
            });
        }
    }
}

fn collect_group_rows(
    group: LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    out: &mut Vec<TableRow>,
) {
    let background = table_background(&group);
    let start = out.len();
    let mut implicit = AnonymousRow::default();
    for child in group.children {
        if display_of(&child, styles) == style::Display::TableRow {
            implicit.finish(out);
            out.push(extract_cells(child, styles));
        } else {
            implicit.push(child, styles);
        }
    }
    implicit.finish(out);
    for row in &mut out[start..] {
        row.group = group.node;
        if background.is_some() {
            for cell in &mut row.cells {
                cell.style.row_background = cell.style.row_background.or(background);
            }
        }
    }
}

/// Extract the cell boxes (`display: table-cell`) that are children of one `<tr>` box.
fn extract_cells(row: LayoutBox, styles: &HashMap<dom::NodeId, style::ComputedStyle>) -> TableRow {
    let min_height = explicit_height(&row, styles).unwrap_or_default().max(0.0);
    // In separated tables the row color covers the cells, but not the
    // inter-cell spacing. Keep the cell's own background as a separate layer.
    let background = table_background(&row);
    let mut contents = AnonymousRow::default();
    for child in row.children {
        contents.push(child, styles);
    }
    contents.flush_cell();
    let mut cells = contents.cells;
    for cell in &mut cells {
        if cell.node.is_none() && matches!(cell.content, BoxContent::Anonymous) {
            // The row is the anonymous cell's inheritance parent. This
            // includes the line's wrapping rule around atomic images.
            cell.style.white_space = row.style.white_space;
            cell.style.font_size = row.style.font_size;
            cell.style.font_weight = row.style.font_weight;
            cell.style.font_family.clone_from(&row.style.font_family);
            cell.style.line_height = row.style.line_height;
            cell.style.word_spacing = row.style.word_spacing;
            cell.style.letter_spacing = row.style.letter_spacing;
        }
        cell.style.row_background = background;
    }
    TableRow {
        cells,
        min_height,
        node: row.node,
        group: None,
    }
}

/// Reserve an image's outer width unless it can shrink with its cell.
fn image_floor(child: &LayoutBox, styles: &HashMap<dom::NodeId, style::ComputedStyle>) -> f32 {
    let d = child.dimensions;
    let width = d.content.width;
    let minimum = match style_of(child, styles) {
        Some(cs) if cs.width_pct.is_some() || child.style.svg_ratio_only => 0.,
        Some(cs) => match child.max_width(cs) {
            Some(
                style::SizeConstraint::Pct(_)
                | style::SizeConstraint::Calc { .. }
                | style::SizeConstraint::Compare { .. },
            ) => 0.,
            Some(style::SizeConstraint::Px(limit)) => width.min(limit),
            None => width,
        },
        None => width,
    };
    d.margin_box().width - width + minimum
}

/// A percentage-sized nested table still needs room for each unbreakable
/// descendant and the intervening cell edges. Walk once without recursively
/// running the full table sizing algorithm for every nested table.
fn nested_table_floor(
    table: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> f32 {
    let mut pending = vec![(table, 0.0f32)];
    let mut floor = 0.0f32;
    while let Some((item, mut edges)) = pending.pop() {
        if is_out_of_flow(item, styles) {
            continue;
        }
        if matches!(item.content, BoxContent::Image(_)) {
            floor = floor.max(edges + image_floor(item, styles));
            continue;
        }
        if matches!(item.content, BoxContent::Block) && explicit_width(item, styles).is_some() {
            floor = floor.max(edges + intrinsic_width(item, styles, measurer));
            continue;
        }
        if let BoxContent::Text(text) = &item.content {
            let s = &item.style;
            for word in text.split_whitespace() {
                for segment in crate::linebreak::segments(word, s.word_break) {
                    floor = floor.max(edges + run_width(measurer, segment, s));
                }
            }
            continue;
        }
        if let Some(s) = style_of(item, styles) {
            if matches!(s.display, style::Display::Table | style::Display::TableCell) {
                let p = item.dimensions.padding;
                let b = item.dimensions.border;
                edges += p.left + p.right + b.left + b.right;
                if s.display == style::Display::Table
                    && s.border_collapse != style::BorderCollapse::Collapse
                {
                    edges += 2. * s.border_spacing.max(0.);
                }
                floor = floor.max(edges);
            }
        }
        pending.extend(item.children.iter().map(|c| (c, edges)));
    }
    floor
}

/// The min-content width (px) of a cell: the widest single unbreakable word in its content
/// (so a column never gets narrower than its longest word), plus the cell's own horizontal
/// padding/border. Used as the lower bound for auto column sizing.
pub(crate) fn cell_min_content_width(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> f32 {
    // Orthogonal descendants contribute their block size to a horizontal
    // cell. Their unbreakable text runs along the other axis.
    let orthogonal = |child: &LayoutBox| child.style.vertical_flow != boxx.style.vertical_flow;
    let mut words: Vec<InlineWord> = Vec::new();
    collect_inline_words(&boxx.children, &mut words, &|child| {
        !is_out_of_flow(child, styles)
            && !orthogonal(child)
            && float_of(child, styles) == style::Float::None
            && display_of(child, styles) != style::Display::Table
    });
    let mut max_word = 0.0f32;
    let mut run = 0.;
    let rtl_override = crate::bidi::rtl_override(style_of(boxx, styles));
    for w in &words {
        // Segmentation already respects non-breaking spaces. Inline markup
        // alone does not introduce a break, as in [<a>view&nbsp;diff</a>].
        if !w.joins_previous {
            run = 0.;
        }
        run += run_width(
            measurer,
            &crate::bidi::measurement_text(&w.text, rtl_override),
            &w.style,
        );
        max_word = max_word.max(run);
    }
    // A nowrap inline formatting context has no soft breaks between words.
    // Measure it as a unit, including headings nested inside a cell.
    let nowrap_width = |b: &LayoutBox, cell: bool| {
        if b.style.white_space == style::WhiteSpace::Nowrap
            && b.children.iter().all(|c| {
                matches!(
                    c.content,
                    BoxContent::Inline | BoxContent::Text(_) | BoxContent::LineBreak
                )
            })
            && explicit_width(b, styles).is_none()
        {
            let width = intrinsic_width(b, styles, measurer);
            if !cell {
                return width;
            }
            let p = b.dimensions.padding;
            let border = b.dimensions.border;
            width - p.left - p.right - border.left - border.right
        } else {
            0.
        }
    };
    max_word = max_word.max(nowrap_width(boxx, true));
    // A fixed-width block (including a nested table) cannot wrap like text.
    let mut pending = vec![(boxx.children.as_slice(), explicit_height(boxx, styles))];
    while let Some((children, cb_height)) = pending.pop() {
        for child in children {
            if is_out_of_flow(child, styles) {
                continue;
            }
            // A float contributes its outer minimum, not the width
            // of each word inside it. Negative margins may absorb all
            // of that contribution without hiding the float's contents.
            if orthogonal(child) || float_of(child, styles) != style::Float::None {
                let m = child.dimensions.margin;
                let width = crate::intrinsic::intrinsic_width_for(child, styles, measurer, true);
                max_word = max_word.max(width + m.left + m.right);
                continue;
            }
            if display_of(child, styles) == style::Display::Table {
                max_word = max_word.max(nested_table_floor(child, styles, measurer));
                continue;
            }
            if child.style.is_single_line_input
                && style_of(child, styles).is_some_and(|s| s.width_pct.is_none())
            {
                max_word = max_word.max(intrinsic_width(child, styles, measurer));
                continue;
            }
            if matches!(child.content, BoxContent::Image(_)) {
                max_word = max_word.max(image_floor(child, styles));
                continue;
            }
            if matches!(child.content, BoxContent::Block) {
                let margin = child.dimensions.margin;
                let floor = crate::intrinsic::definite_min_border_width(child, styles)
                    .max(border_box_width(child, styles, 0.));
                max_word = max_word.max(floor + margin.left + margin.right);
                if let Some(cs) = style_of(child, styles).filter(|s| {
                    matches!(s.display, style::Display::Grid | style::Display::InlineGrid)
                        && s.grid_patterns[0]
                            .as_ref()
                            .is_some_and(|p| p.repeat.is_some())
                        && explicit_width(child, styles).is_none()
                }) {
                    // For a cyclic percentage padding, the intrinsic pass
                    // includes only the fixed part of each edge.
                    // A definite block-axis minimum can set the repeat
                    // count through the grid's preferred aspect ratio.
                    let transferred = cs.aspect_ratio.map_or(0., |ratio| {
                        ratio * clamp_height(child, 0., cb_height.unwrap_or(0.), styles)
                    });
                    let extent = crate::grid::intrinsic_repeat_extent(
                        cs,
                        true,
                        transferred,
                        None,
                        child,
                        styles,
                        measurer,
                    );
                    let d = child.dimensions;
                    max_word = max_word.max(
                        extent + d.padding.left + d.padding.right + d.border.left + d.border.right,
                    );
                }
            }
            // An atomic inline with a specified width cannot wrap below it,
            // even when nested in an anonymous caption wrapper.
            if explicit_width(child, styles).is_some()
                && (matches!(child.content, BoxContent::Block)
                    || matches!(
                        display_of(child, styles),
                        style::Display::InlineBlock
                            | style::Display::InlineFlex
                            | style::Display::InlineGrid
                    ))
            {
                let margin = child.dimensions.margin;
                max_word = max_word
                    .max(intrinsic_width(child, styles, measurer) + margin.left + margin.right);
            } else if !child.children.is_empty() {
                max_word = max_word.max(nowrap_width(child, false));
                let height = explicit_height(child, styles).or_else(|| {
                    let cs = style_of(child, styles)?;
                    Some((cb_height? * cs.height_pct? + cs.height_pct_offset).max(0.))
                });
                pending.push((&child.children, height));
            }
        }
    }
    let p = boxx.dimensions.padding;
    let b = boxx.dimensions.border;
    max_word + p.left + p.right + b.left + b.right
}

fn position_cells(row_cells: Vec<TableRow>) -> (Vec<TableCell>, usize) {
    // --- 2. Assign cells to grid positions honoring colspan/rowspan via an occupancy grid. ---
    let mut cells: Vec<TableCell> = Vec::new();
    // occupied[(row, col)] -> covered by a spanning cell.
    let mut occupied: std::collections::HashSet<(usize, usize)> = std::collections::HashSet::new();
    let mut col_count = 0usize;
    for (r, cells_in_row) in row_cells.into_iter().enumerate() {
        let mut c = 0usize;
        for mut cell in cells_in_row.cells {
            // Margins do not apply to internal table cells, even when
            // the element carries UA margins (for example, a figure).
            cell.dimensions.margin = Default::default();
            // Skip columns already covered by a rowspan from an earlier row.
            while occupied.contains(&(r, c)) {
                c += 1;
            }
            let colspan = table_span(&cell, "colspan");
            let rowspan = table_span(&cell, "rowspan");
            for dr in 0..rowspan {
                for dc in 0..colspan {
                    occupied.insert((r + dr, c + dc));
                }
            }
            col_count = col_count.max(c + colspan);
            cells.push(TableCell {
                boxx: cell,
                col: c,
                row: r,
                colspan,
                rowspan,
            });
            c += colspan;
        }
    }

    (cells, col_count)
}

// Intrinsic column contributions depend on the source cells and styles,
// not the track width assigned during final placement. Keep only the two
// vectors for this layout, before distributing space or applying <col>.
#[derive(Debug)]
pub(crate) struct TableProbe {
    min: Vec<f32>,
    preferred: Vec<f32>,
    cells: usize,
}

fn border_box_width(
    item: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    width: f32,
) -> f32 {
    let d = item.dimensions;
    let edges = d.padding.left + d.padding.right + d.border.left + d.border.right;
    if box_sizing_of(item, styles) == style::BoxSizing::BorderBox {
        width.max(edges)
    } else {
        width + edges
    }
}

fn caption_width(
    caption: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    minimum: bool,
) -> f32 {
    let width = if let Some(px) = explicit_width(caption, styles) {
        border_box_width(caption, styles, px)
    } else if minimum {
        cell_min_content_width(caption, styles, measurer)
    } else {
        intrinsic_width(caption, styles, measurer)
    };
    let margins = caption.dimensions.margin;
    width.max(crate::intrinsic::definite_min_border_width(caption, styles))
        + margins.left
        + margins.right
}

/// CSS 2.1 §17.5.2.1. Columns win over the first row, and later rows
/// cannot influence track widths. The space for percentages excludes gaps.
fn fixed_column_widths(
    cells: &[TableCell],
    count: usize,
    columns: &[Column<'_>],
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    available: f32,
    spacing: f32,
) -> Vec<f32> {
    let mut tracks = vec![None; count];
    for (track, col) in tracks.iter_mut().zip(columns) {
        *track = col.width(Some(available));
    }
    for cell in cells.iter().take_while(|c| c.row == 0) {
        let Some(width) = resolved_width(&cell.boxx, styles, available) else {
            continue;
        };
        let outer = border_box_width(&cell.boxx, styles, width);
        let span = &mut tracks[cell.col..cell.col + cell.colspan];
        let remaining = span.iter().filter(|w| w.is_none()).count();
        if remaining > 0 {
            let reserved = span.iter().flatten().sum::<f32>() + spacing * (cell.colspan - 1) as f32;
            let share = (outer - reserved).max(0.) / remaining as f32;
            for w in span {
                w.get_or_insert(share);
            }
        }
    }
    let used = tracks.iter().flatten().sum::<f32>();
    let autos = tracks.iter().filter(|v| v.is_none()).count();
    let spare = (available - used).max(0.);
    tracks
        .into_iter()
        .map(|w| {
            if autos > 0 {
                w.unwrap_or(spare / autos as f32)
            } else if used > 0. {
                w.unwrap_or_default() * (1. + spare / used)
            } else {
                available / count as f32
            }
        })
        .collect()
}

fn column_widths(
    cells: &[TableCell],
    columns: &[Column<'_>],
    col_count: usize,
    spacing: f32,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> (Vec<f32>, Vec<f32>) {
    // In a fully constrained row the requested widths compete for the
    // available space. They set preferred widths, while content still sets
    // the floor. Keep fixed cells reserved alongside auto-sized neighbors.
    let constrained = cells
        .iter()
        .all(|cell| cell.colspan == 1 && explicit_width(&cell.boxx, styles).is_some());
    let minimum = |cell: &LayoutBox| {
        let content = if cell.style.vertical_flow {
            cell.dimensions
                .border_box()
                .width
                .max(intrinsic_width(cell, styles, measurer))
        } else {
            cell_min_content_width(cell, styles, measurer)
        }
        .max(crate::intrinsic::definite_min_border_width(cell, styles));
        if constrained {
            return content;
        }
        let Some(width) = explicit_width(cell, styles) else {
            return content;
        };
        let edges = if style_of(cell, styles)
            .is_some_and(|s| s.box_sizing == style::BoxSizing::BorderBox)
        {
            0.
        } else {
            let d = cell.dimensions;
            d.padding.left + d.padding.right + d.border.left + d.border.right
        };
        let width = match style_of(cell, styles).and_then(|s| cell.max_width(s)) {
            Some(style::SizeConstraint::Px(max)) => width.min(max),
            _ => width,
        };
        content.max(width + edges)
    };
    let preferred = |cell: &LayoutBox| {
        let width = intrinsic_width(cell, styles, measurer);
        match style_of(cell, styles).and_then(|s| cell.max_width(s)) {
            Some(style::SizeConstraint::Px(max)) => width.min(border_box_width(cell, styles, max)),
            _ => width,
        }
    };
    // --- 3. Column widths (auto layout). ---
    // Per-column min-content and preferred (max-content) widths from single-column cells.
    let mut col_min = vec![0.0f32; col_count];
    let mut col_pref = vec![0.0f32; col_count];
    for cell in cells {
        if cell.colspan == 1 {
            let c = cell.col;
            col_min[c] = col_min[c].max(minimum(&cell.boxx));
            col_pref[c] = col_pref[c].max(preferred(&cell.boxx));
        }
    }
    // A definite column width constrains the preferred size of wrapping
    // content. Unbreakable content and wider cell widths still set a floor.
    for (c, column) in columns.iter().take(col_count).enumerate() {
        if let Some(width) = column.width(None) {
            col_min[c] = col_min[c].max(width);
            col_pref[c] = col_min[c].max(if constrained { col_pref[c] } else { 0. });
        }
    }
    // Spanning cells: ensure the spanned columns together are wide enough for the cell's content.
    for cell in cells {
        if cell.colspan > 1 {
            let start = cell.col;
            let end = (start + cell.colspan).min(col_count);
            // Internal gaps already belong to this cell's border box.
            let gaps = spacing * (end - start).saturating_sub(1) as f32;
            let span_min = gaps + col_min[start..end].iter().sum::<f32>();
            let span_pref = gaps + col_pref[start..end].iter().sum::<f32>();
            let need_min = minimum(&cell.boxx);
            let need_pref = preferred(&cell.boxx);
            let n = (end - start) as f32;
            if need_min > span_min && n > 0.0 {
                let add = (need_min - span_min) / n;
                for w in &mut col_min[start..end] {
                    *w += add;
                }
            }
            if need_pref > span_pref && n > 0.0 {
                let add = (need_pref - span_pref) / n;
                for w in &mut col_pref[start..end] {
                    *w += add;
                }
            }
        }
    }

    (col_min, col_pref)
}

/// Flex item blockification changes a row group's computed display to
/// block. Its rows still share one anonymous table. Only use the whole
/// item as the wrapper when there is no other in-flow content.
pub(crate) fn wraps_rows(
    item: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> bool {
    if item.anonymous_table {
        return true;
    }
    match display_of(item, styles) {
        style::Display::TableRowGroup
        | style::Display::TableHeaderGroup
        | style::Display::TableFooterGroup => true,
        style::Display::Block => {
            let mut has_grid = false;
            for child in &item.children {
                if is_out_of_flow(child, styles) {
                    continue;
                }
                match display_of(child, styles) {
                    style::Display::TableCaption => {}
                    style::Display::TableRow
                    | style::Display::TableRowGroup
                    | style::Display::TableHeaderGroup
                    | style::Display::TableFooterGroup
                    | style::Display::TableColumn
                    | style::Display::TableColumnGroup
                    | style::Display::TableCell => has_grid = true,
                    _ => return false,
                }
            }
            has_grid
        }
        _ => false,
    }
}

/// CSS2 §17.6.2 suppresses table padding in the collapsed border model.
/// This applies even without cells, and includes intrinsic measurements.
pub(crate) fn ignores_padding(cs: &style::ComputedStyle) -> bool {
    cs.border_collapse == style::BorderCollapse::Collapse
        && (cs.display == style::Display::Table || cs.display_detail == Some("inline-table"))
}

/// Measure the same column grid as final layout without draining the original tree.
pub(crate) fn intrinsic_grid_width(
    group: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    minimum: bool,
) -> f32 {
    let mut table = group.clone();
    let rows = collect_table_rows(&mut table, styles);
    let collapsed = style_of(group, styles)
        .is_some_and(|s| s.border_collapse == style::BorderCollapse::Collapse);
    let origins: Vec<_> = if collapsed {
        rows.iter().map(|r| (r.node, r.group)).collect()
    } else {
        Vec::new()
    };
    let (mut cells, count) = position_cells(rows);
    let columns = columns(group, styles);
    // The caller already adds the table's own edges. Substitute the
    // winning outer half-borders, which can come from any grid part.
    let mut perimeter_delta = 0.;
    if collapsed && !cells.is_empty() {
        let height = cells
            .iter()
            .map(|c| c.row + c.rowspan)
            .max()
            .unwrap_or(0)
            .max(origins.len());
        collapsed::resolve(
            &mut table, styles, &origins, &columns, &mut cells, height, count,
        );
        let old = group.dimensions.border;
        let new = table.dimensions.border;
        perimeter_delta = new.left + new.right - old.left - old.right;
    }
    let gap = style_of(group, styles)
        .filter(|s| count > 0 && s.border_collapse != style::BorderCollapse::Collapse)
        .map_or(0., |s| s.border_spacing.max(0.));
    let (min, pref) = column_widths(&cells, &columns, count, gap, styles, measurer);
    let spacing = gap * (count + 1) as f32;
    let tracks = min
        .into_iter()
        .zip(pref)
        .map(|(min, pref)| if minimum { min } else { min.max(pref) })
        .sum::<f32>();
    // A caption belongs to the table wrapper. Its outer width competes
    // with the grid instead of forming a column.
    group
        .children
        .iter()
        .filter(|child| display_of(child, styles) == style::Display::TableCaption)
        .map(|caption| caption_width(caption, styles, measurer, minimum))
        .fold(tracks + spacing + perimeter_delta, f32::max)
}

fn orthogonal_cell_height(
    b: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Option<f32> {
    explicit_height(b, styles).or_else(|| {
        let s = style_of(b, styles)?;
        matches!(s.max_height, Some(style::SizeConstraint::Px(_)))
            .then(|| clamp_height(b, f32::MAX, 0., styles))
    })
}

// At final placement the column width is unchanged. Static content can
// move with the row unless it uses the final height as a sizing basis.
// Check the original tree before inline fragmentation or table flattening.
fn can_move_cell_contents(
    item: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> bool {
    if style_of(item, styles).is_some_and(|cs| {
        cs.position != style::Position::Static
            || cs.height_pct.is_some()
            || cs.min_height.is_some()
            || cs.max_height.is_some()
            || cs.extra_properties.contains_key("container-type")
            || cs.column_count.is_some()
            || cs.column_width.is_some()
    }) {
        return false;
    }
    item.children
        .iter()
        .all(|child| can_move_cell_contents(child, styles))
}

/// Distribute a spanning cell's deficit across the covered tracks.
fn grow_tracks(tracks: &mut [f32], gap: f32, required: f32) {
    let used = tracks.iter().sum::<f32>() + gap * tracks.len().saturating_sub(1) as f32;
    if required > used && !tracks.is_empty() {
        let share = (required - used) / tracks.len() as f32;
        for track in tracks {
            *track += share;
        }
    }
}

/// Vertical tables progress through columns along y and through rows
/// along x. Keep DOM order for equal-priority border conflict resolution.
fn vertical_grid(
    table: &mut LayoutBox,
    mut cells: Vec<TableCell>,
    shape: (usize, usize),
    gaps: (f32, f32),
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> f32 {
    let (rows, columns) = shape;
    let (dx, dy) = gaps;
    let rect = table.dimensions.content;
    let mut heights = vec![0f32; columns];
    let mut widths = vec![0f32; rows];
    // Cells have been mapped to physical track indices. Their inline
    // minimum is the longest unbreakable run, unless wrapping is disabled.
    for spanning in [false, true] {
        for cell in cells.iter().filter(|c| (c.rowspan > 1) == spanning) {
            let b = &cell.boxx;
            let d = b.dimensions;
            let mut minimum = explicit_height(b, styles).unwrap_or(0.);
            if b.style.vertical_flow {
                let mut words = Vec::new();
                collect_inline_words(&b.children, &mut words, &|child| {
                    !is_out_of_flow(child, styles)
                });
                let mut run = 0.;
                for word in words {
                    if !word.joins_previous
                        && !matches!(
                            b.style.white_space,
                            style::WhiteSpace::Nowrap | style::WhiteSpace::Pre
                        )
                    {
                        run = 0.;
                    } else if word.leads_space {
                        run += run_width(measurer, " ", &word.style);
                    }
                    run += run_width(measurer, &word.text, &word.style);
                    minimum = minimum.max(run);
                }
            } else {
                let mut probe = b.clone();
                probe.dimensions.content.width = intrinsic_width(b, styles, measurer)
                    - d.padding.left
                    - d.padding.right
                    - d.border.left
                    - d.border.right;
                minimum = minimum.max(layout_flex_item_contents(&mut probe, ctx, styles, measurer));
            }
            grow_tracks(
                &mut heights[cell.row..cell.row + cell.rowspan],
                dy,
                minimum + d.padding.top + d.padding.bottom + d.border.top + d.border.bottom,
            );
        }
    }
    grow_tracks(&mut heights, dy, rect.height - 2. * dy);
    // Lay out content at the resolved inline size to obtain row widths.
    for cell in &mut cells {
        let b = &mut cell.boxx;
        let d = b.dimensions;
        let height = heights[cell.row..cell.row + cell.rowspan]
            .iter()
            .sum::<f32>()
            + dy * (cell.rowspan - 1) as f32;
        b.dimensions.content = Rect {
            x: 0.,
            y: 0.,
            width: (intrinsic_width(b, styles, measurer)
                - d.padding.left
                - d.padding.right
                - d.border.left
                - d.border.right)
                .max(0.),
            height: (height - d.padding.top - d.padding.bottom - d.border.top - d.border.bottom)
                .max(0.),
        };
        if b.style.vertical_flow {
            layout_flex_item_contents(b, ctx, styles, measurer);
        }
    }

    for spanning in [false, true] {
        for cell in cells.iter().filter(|c| (c.colspan > 1) == spanning) {
            grow_tracks(
                &mut widths[cell.col..cell.col + cell.colspan],
                dx,
                cell.boxx.dimensions.border_box().width,
            );
        }
    }
    if explicit_width(table, styles).is_some() {
        grow_tracks(&mut widths, dx, rect.width - 2. * dx);
    }
    let offsets = |tracks: &[f32], gap: f32| {
        let mut positions = vec![gap];
        for size in tracks {
            positions.push(positions.last().unwrap() + size + gap);
        }
        positions
    };
    let xs = offsets(&widths, dx);
    let ys = offsets(&heights, dy);
    table.dimensions.content.width = xs[rows];
    for cell in cells {
        let mut b = cell.boxx;
        let d = b.dimensions;
        let x = rect.x + xs[cell.col] + d.border.left + d.padding.left;
        let y = rect.y + ys[cell.row] + d.border.top + d.padding.top;
        let spare = xs[cell.col + cell.colspan] - xs[cell.col] - dx - d.border_box().width;
        // Orthogonal content needs the final track width for its own
        // text alignment and wraps. Its vertical-align acts along y.
        if !b.style.vertical_flow {
            b.dimensions.content.width += spare;
            let laid = layout_flex_item_contents(&mut b, ctx, styles, measurer);
            let spare = (b.dimensions.content.height - laid).max(0.);
            let offset = match b.style.vertical_align {
                style::VerticalAlign::Middle => spare / 2.,
                style::VerticalAlign::Bottom => spare,
                _ => 0.,
            };
            for child in &mut b.children {
                translate_layout_subtree(child, 0., offset);
            }
        }
        let spare = if b.style.vertical_flow { spare } else { 0. };
        let align = match b.style.vertical_align {
            style::VerticalAlign::Middle => spare / 2.,
            style::VerticalAlign::Bottom => spare,
            _ => 0.,
        };
        let shift = if ctx.parent_flow.0.block_reversed() {
            spare - align
        } else {
            align
        };
        b.dimensions.content.x = x;
        b.dimensions.content.y = y;
        b.dimensions.content.width += spare;
        for child in &mut b.children {
            translate_layout_subtree(child, x + shift, y);
        }
        table.children.push(b);
    }
    ys[columns]
}

/// Lay out a `display: table` box as a grid of cells. The box's content rect (x/y/width) is already
/// positioned by `layout_block`; this fills in cell geometry and returns the table's content height.
///
/// Algorithm (auto table layout, simplified but column-aligned):
///   1. Collect rows (descending thead→tbody→tfoot groups + direct `<tr>`s) and their cells,
///      honoring `colspan`/`rowspan` via an occupancy grid so spanned slots are skipped.
///   2. Column count = max over rows of sum(colspan). Column widths = max over the column's cells of
///      their preferred (max-content) width, floored by the min-content width; columns are then
///      grown to fill an explicit table width and shrunk (proportionally, but never below
///      min-content) to fit the available width.
///   3. Row heights = max laid-out cell height in the row (a rowspan cell contributes to the last
///      row it covers). Cells are laid out as block containers at (column x, row y).
///   4. A `<caption>` is laid out full-width above the rows.
pub(crate) fn layout_table(
    boxx: &mut LayoutBox,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
    block_width: Option<f32>,
) -> f32 {
    // We need the document only for colspan/rowspan attributes; thread it via a thread-local-free
    // approach: those attrs were already validated into the style cascade? No — read from the DOM.
    // `layout_table` has no `doc`, so colspan/rowspan are read from a side channel set up by the
    // caller. Instead, we pull them from the cell box's node via the global doc passed through the
    // ctx-free path: we stored spans on build. To keep this self-contained, read them here from the
    // styles-independent attribute snapshot captured at build time (see `TABLE_SPANS`).
    let mut content = boxx.dimensions.content;
    let table_cs = style_of(boxx, styles).cloned().unwrap_or_default();

    // Border model. In the SEPARATE model, `border-spacing` opens a gap between adjacent cells (and
    // a margin between the cells and the table edge). In the COLLAPSE model cells are flush (no
    // spacing) and adjacent borders resolve to a single shared line (drawn by the painter).
    let collapsed = table_cs.border_collapse == style::BorderCollapse::Collapse
        || (boxx.anonymous_table && boxx.style.border_collapse == style::BorderCollapse::Collapse);
    let row_spacing = if collapsed {
        0.
    } else {
        table_cs
            .border_spacing_y
            .unwrap_or(table_cs.border_spacing)
            .max(0.)
    };
    let spacing = if collapsed {
        0.0
    } else {
        table_cs.border_spacing.max(0.0)
    };

    // Row and group boxes are flattened into the grid. Preserve their
    // positioned children for the normal out-of-flow pass, including
    // when the table has no in-flow cells.
    fn take_positioned(
        parent: &mut LayoutBox,
        styles: &HashMap<dom::NodeId, style::ComputedStyle>,
        items: &mut Vec<LayoutBox>,
    ) {
        let direct = parent
            .children
            .extract_if(.., |child| {
                if is_out_of_flow(child, styles) {
                    return true;
                }
                if matches!(
                    display_of(child, styles),
                    style::Display::TableRow
                        | style::Display::TableRowGroup
                        | style::Display::TableHeaderGroup
                        | style::Display::TableFooterGroup
                        | style::Display::TableColumnGroup
                ) {
                    take_positioned(child, styles, items);
                }
                false
            })
            .collect::<Vec<_>>();
        items.extend(direct);
    }
    let mut positioned = Vec::new();
    take_positioned(boxx, styles, &mut positioned);

    // --- 1. Pull out captions (laid out above the grid) and collect rows of cells. ---
    // Captions are direct table children with display: table-caption.
    let mut captions: Vec<LayoutBox> = Vec::new();
    {
        let mut kept: Vec<LayoutBox> = Vec::new();
        for child in std::mem::take(&mut boxx.children) {
            if style_of(&child, styles).map(|cs| cs.display) == Some(style::Display::TableCaption) {
                captions.push(child);
            } else {
                kept.push(child);
            }
        }
        boxx.children = kept;
    }
    // A caption's min-content width contributes to the table wrapper's minimum width. Table width
    // is special: this constraint applies to the outer table box, so subtract the table's own
    // padding and borders before storing the enlarged content width.
    let caption_min = captions
        .iter()
        .map(|caption| caption_width(caption, styles, measurer, true))
        .fold(0.0f32, f32::max);
    if caption_min > 0.0 {
        let padding = boxx.dimensions.padding;
        let border = boxx.dimensions.border;
        let horizontal_edges = padding.left + padding.right + border.left + border.right;
        content.width = content.width.max((caption_min - horizontal_edges).max(0.0));
        boxx.dimensions.content.width = content.width;
    }
    // Explicit column widths from `<colgroup>`/`<col>` (read before the children are drained).
    let columns = columns(boxx, styles);
    let row_cells = collect_table_rows(boxx, styles);

    let origins: Vec<_> = row_cells.iter().map(|r| (r.node, r.group)).collect();
    let mut row_h: Vec<_> = row_cells.iter().map(|row| row.min_height).collect();
    let (mut cells, col_count) = position_cells(row_cells);
    let num_rows = cells
        .iter()
        .map(|c| c.row + c.rowspan)
        .max()
        .unwrap_or(0)
        .max(row_h.len());
    if col_count == 0 || cells.is_empty() {
        // An empty auto-sized table has no track contribution. A column
        // declaration without any cells must not consume the whole line.
        if let Some(available) = block_width {
            if table_cs.resolve_width(available).is_none() {
                let d = boxx.dimensions;
                let edges = d.border.left + d.border.right + d.padding.left + d.padding.right;
                content.width = clamp_width(boxx, 0., available, styles).max(caption_min - edges);
                boxx.dimensions.content.width = content.width;
            }
        }
        // Rows without cells can still reserve space below the captions.
        let h = layout_table_captions(&mut captions, content, ctx, styles, measurer);
        if h != 0. {
            boxx.style
                .extras
                .get_or_insert_with(Default::default)
                .table_captions = Some((h, 0.));
        }
        boxx.children = captions;
        boxx.children.append(&mut positioned);
        return h
            + row_h.iter().sum::<f32>()
            + if num_rows > 0 {
                row_spacing * (num_rows + 1) as f32
            } else {
                0.0
            };
    }

    if table_cs.writing_mode != style::WritingMode::HorizontalTb {
        let mode = table_cs.writing_mode;
        for cell in &mut cells {
            // Column backgrounds follow logical source columns even when
            // the physical placement is mirrored or the axes transpose.
            if cell.boxx.style.row_background.is_none() {
                cell.boxx.style.row_background = columns.get(cell.col).and_then(|c| c.background);
            }
            let x = if mode.block_reversed() {
                num_rows - cell.row - cell.rowspan
            } else {
                cell.row
            };
            let y = if mode.inline_reversed(table_cs.used_direction()) {
                col_count - cell.col - cell.colspan
            } else {
                cell.col
            };
            cell.row = y;
            cell.col = x;
            std::mem::swap(&mut cell.rowspan, &mut cell.colspan);
        }
        if collapsed {
            collapsed::resolve(
                boxx, styles, &origins, &columns, &mut cells, col_count, num_rows,
            );
        }
        let height = vertical_grid(
            boxx,
            cells,
            (num_rows, col_count),
            (row_spacing, spacing),
            ctx,
            styles,
            measurer,
        );
        // Captions occupy the block-start or block-end side of the
        // wrapper. In vertical flow they share the grid's physical height.
        let grid = boxx.dimensions.content;
        let mut left = 0.;
        let mut right = 0.;
        for cap in &mut captions {
            cap.style
                .extras
                .get_or_insert_with(Default::default)
                .is_caption = true;
            layout_block(cap, Rect { height, ..grid }, ctx, styles, measurer);
            let width = cap.dimensions.margin_box().width;
            let bottom = style_of(cap, styles).is_some_and(|s| s.caption_side_bottom);
            if bottom == mode.block_reversed() {
                translate_layout_subtree(cap, left, 0.);
                left += width;
            } else {
                translate_layout_subtree(cap, grid.width + right, 0.);
                right += width;
            }
        }
        if left > 0. {
            for cell in &mut boxx.children {
                translate_layout_subtree(cell, left, 0.);
            }
            for cap in &mut captions {
                if style_of(cap, styles).is_some_and(|s| s.caption_side_bottom)
                    != mode.block_reversed()
                {
                    translate_layout_subtree(cap, left, 0.);
                }
            }
        }
        boxx.dimensions.content.width += left + right;
        boxx.children.append(&mut captions);
        boxx.children.append(&mut positioned);
        return height;
    }

    if collapsed {
        collapsed::resolve(
            boxx, styles, &origins, &columns, &mut cells, num_rows, col_count,
        );
        content = boxx.dimensions.content;
    }

    // A vertical cell with a definite inline extent wraps into columns
    // before its physical width contributes to the horizontal table grid.
    for cell in &mut cells {
        let b = &mut cell.boxx;
        if b.style.vertical_flow
            && explicit_width(b, styles).is_none()
            && b.children
                .iter()
                .all(|c| !matches!(c.content, BoxContent::Block))
        {
            if let Some(height) = orthogonal_cell_height(b, styles) {
                let mut probe = b.clone();
                probe.dimensions.content.height = height;
                grow_stack(|| layout_flex_item_contents(&mut probe, ctx, styles, measurer));
                b.dimensions.content.width = probe.dimensions.content.width;
            }
        }
    }

    // Total inter-cell + edge spacing consumed horizontally (separated model). `spacing` is 0 when
    // collapsed, so this term vanishes and cells sit flush.
    let h_spacing_total = spacing * (col_count as f32 + 1.0);
    // Available width for the columns themselves (after reserving the spacing): an explicit table
    // width (clamped to the containing content width) else the table shrinks to its preferred width,
    // capped to the available content width.
    let avail = (content.width - h_spacing_total).max(0.0);

    let fixed_layout = table_cs
        .extra_properties
        .get("table-layout")
        .is_some_and(|v| v == "fixed")
        && table_cs.resolve_width(content.width).is_some();
    let col_w = if fixed_layout {
        fixed_column_widths(&cells, col_count, &columns, styles, avail, spacing)
    } else {
        let col_attr_widths: Vec<_> = columns.iter().map(|c| c.width(None)).collect();
        let key = boxx.node.filter(|_| {
            table_cs.display == style::Display::Table && boxx.generated_pseudo.is_none()
        });
        let cached = key.and_then(|id| {
            let probes = ctx.table_probes.borrow();
            let probe = probes.get(&id)?;
            (probe.min.len() == col_count && probe.cells == cells.len())
                .then(|| (probe.min.clone(), probe.preferred.clone()))
        });
        let (mut col_min, mut col_pref) = cached.unwrap_or_else(|| {
            let (min, preferred) =
                column_widths(&cells, &columns, col_count, spacing, styles, measurer);
            if let Some(id) = key {
                ctx.table_probes.borrow_mut().insert(
                    id,
                    TableProbe {
                        min: min.clone(),
                        preferred: preferred.clone(),
                        cells: cells.len(),
                    },
                );
            }
            (min, preferred)
        });
        // Ensure preferred >= min per column.
        for c in 0..col_count {
            col_pref[c] = col_pref[c].max(col_min[c]);
        }

        let sum_pref: f32 = col_pref.iter().sum();
        let sum_min: f32 = col_min.iter().sum();
        let target = match table_cs.width {
            Some(w) => (w - h_spacing_total).max(sum_min).min(avail.max(sum_min)),
            // A percentage width (e.g. `width: 100%`) is already resolved into `content.width`, so the
            // table fills the available width rather than shrinking to its preferred width.
            None if table_cs.width_pct.is_some()
                || (boxx.node.is_none()
                    && cells.iter().all(|c| {
                        style_of(&c.boxx, styles).is_some_and(|s| s.width_pct.is_some())
                    })) =>
            {
                avail.max(sum_min)
            }
            None => sum_pref.min(avail),
        };
        // A minimum on the table grows the tracks themselves, including
        // auto columns whose empty cells have no intrinsic contribution.
        let minimum = clamp_width(boxx, 0., block_width.unwrap_or(content.width), styles);
        let target = target.max(minimum - h_spacing_total);
        // Reserve fixed widths before dividing the remainder among percentage
        // columns. Keep intrinsic sizing for auto columns or infeasible splits.
        let mut fixed: Vec<_> = (0..col_count)
            .map(|c| col_attr_widths.get(c).is_some_and(Option::is_some))
            .collect();
        let mut percentages = vec![0.0f32; col_count];
        for cell in &cells {
            if cell.colspan != 1 {
                continue;
            }
            if let Some(s) = style_of(&cell.boxx, styles) {
                fixed[cell.col] |= s.width.is_some() || s.width_pct.is_some();
                if s.width_pct_offset == 0.0 {
                    percentages[cell.col] =
                        percentages[cell.col].max(s.width_pct.unwrap_or_default());
                }
            }
        }
        let total = percentages.iter().sum::<f32>();
        // In a mixed grid, reserve the requested percentages before sizing
        // auto columns. Only lock them when all intrinsic minima still fit.
        if total > 0. && fixed.contains(&false) {
            let requested = |c: usize| (target * percentages[c]).max(col_min[c]);
            if (0..col_count).map(requested).sum::<f32>() <= target {
                for c in 0..col_count {
                    if percentages[c] > 0. {
                        col_min[c] = col_min[c].max(target * percentages[c]);
                        col_pref[c] = col_min[c];
                    }
                }
            }
        }
        let sum_min = col_min.iter().sum::<f32>();
        let sum_pref = col_pref.iter().sum::<f32>();
        let mut col_w = col_pref.clone();
        let reserved: f32 = (0..col_count)
            .filter(|&c| percentages[c] == 0.)
            .map(|c| col_pref[c])
            .sum();
        let remaining = target - reserved;
        if total > 0.
            && (0..col_count).all(|c| {
                if percentages[c] > 0. {
                    remaining * (percentages[c] / total) >= col_min[c]
                } else {
                    fixed[c]
                }
            })
        {
            for (width, pct) in col_w.iter_mut().zip(percentages) {
                if pct > 0. {
                    *width = remaining * (pct / total);
                }
            }
        } else if target > sum_pref && sum_pref == 0. {
            col_w.fill(target / col_count as f32);
        } else if target > sum_pref && sum_pref > 0.0 {
            // Give surplus space to auto columns before growing constrained columns.
            let auto_pref: f32 = (0..col_count)
                .filter(|&c| !fixed[c])
                .map(|c| col_pref[c])
                .sum();
            let autos = fixed.iter().filter(|&&v| !v).count();
            let extra = target - sum_pref;
            for c in 0..col_count {
                let share = if autos > 0 && auto_pref == 0. {
                    if fixed[c] {
                        0.
                    } else {
                        1. / autos as f32
                    }
                } else if auto_pref == 0.0 {
                    col_pref[c] / sum_pref
                } else if fixed[c] {
                    0.0
                } else {
                    col_pref[c] / auto_pref
                };
                col_w[c] = col_pref[c] + extra * share;
            }
        } else if target < sum_pref {
            // Shrink columns toward min-content, distributing the deficit by shrinkable slack.
            let shrinkable: f32 = (sum_pref - sum_min).max(0.0);
            let deficit = sum_pref - target.max(sum_min);
            if shrinkable > 0.0 && deficit > 0.0 {
                for c in 0..col_count {
                    let slack = col_pref[c] - col_min[c];
                    let take = if shrinkable > 0.0 {
                        deficit * (slack / shrinkable)
                    } else {
                        0.0
                    };
                    col_w[c] = (col_pref[c] - take).max(col_min[c]);
                }
            } else {
                col_w = col_min.clone();
            }
        }

        col_w
    };

    // CSS 2.1 §17.5.5. A collapsed track participates in sizing, but its
    // space and associated gutter disappear from the final grid.
    let hidden_track = |node: Option<dom::NodeId>, group: Option<dom::NodeId>| {
        [node, group].into_iter().flatten().any(|id| {
            styles
                .get(&id)
                .is_some_and(|s| s.visibility == style::Visibility::Collapse)
        })
    };
    let hidden_cols: Vec<_> = (0..col_count)
        .map(|i| {
            columns
                .get(i)
                .is_some_and(|c| hidden_track(c.node, c.group))
        })
        .collect();
    let hidden_rows: Vec<_> = (0..num_rows)
        .map(|i| {
            origins
                .get(i)
                .is_some_and(|&(node, group)| hidden_track(node, group))
        })
        .collect();
    let mut removed = 0.;
    // Column x offsets. In the separated model each column is preceded by `spacing` (and there's a
    // leading `spacing` before column 0); collapsed → `spacing == 0` so columns are flush. `col_x[c]`
    // is the left edge of column c's cell box; the table's used width includes the trailing spacing.
    let mut col_x = vec![0.0f32; col_count + 1];
    let mut x = spacing;
    for c in 0..col_count {
        col_x[c] = x;
        if hidden_cols[c] {
            removed += col_w[c] + spacing;
        } else {
            x += col_w[c] + spacing;
        }
    }
    col_x[col_count] = x; // right edge incl. trailing spacing
    let cols_only: f32 = col_w.iter().sum();
    // For an auto table in block flow, the initial block width was a budget,
    // not a minimum. Resolve auto margins before positioning captions and cells.
    let mut table_width = ((cols_only + h_spacing_total).max(content.width) - removed).max(0.);
    if let Some(available) = block_width {
        if table_cs.width.is_none() && table_cs.width_pct.is_none() {
            let d = boxx.dimensions;
            let edges = d.border.left + d.border.right + d.padding.left + d.padding.right;
            let minimum = clamp_width(boxx, 0., available, styles).max(caption_min - edges);
            table_width = (cols_only + h_spacing_total - removed).max(minimum);
            resolve_block_margins(boxx, styles, available, table_width, true);
            content.x += boxx.dimensions.margin.left - d.margin.left;
            content.width = table_width;
            boxx.dimensions.content = content;
        }
    }

    // Keep source indices and spans in logical order. Mirror a complete
    // cell at placement time so a colspan reverses as one unit.
    let cell_left = |column: usize, width: f32| {
        if table_cs.direction == style::Direction::Rtl {
            content.x + table_width - col_x[column] - width
        } else {
            content.x + col_x[column]
        }
    };

    // --- Captions: `caption-side: bottom` ones go below the grid, the rest above. ---
    let (mut bottom_captions, mut top_captions): (Vec<LayoutBox>, Vec<LayoutBox>) =
        captions.drain(..).partition(|c| {
            style_of(c, styles)
                .map(|cs| cs.caption_side_bottom)
                .unwrap_or(false)
        });
    // A caption is a sibling of the grid in the table wrapper. Its
    // containing block includes padding and both outer half-borders.
    let d = boxx.dimensions;
    let wrapper = Rect {
        x: content.x - d.border.left - d.padding.left,
        y: content.y - d.border.top - d.padding.top,
        width: table_width + d.border.left + d.border.right + d.padding.left + d.padding.right,
        height: 0.,
    };
    let caption_h = layout_table_captions(&mut top_captions, wrapper, ctx, styles, measurer);
    let grid_top = content.y + caption_h;

    // --- 4. Measure each cell's content height at its column width. ---
    // A cell's content box width = sum of its spanned columns minus the cell's own h-edges.
    // A baseline-aligned cell contributes its distance from the row's
    // top border to the first line. Resolve all rows before placing cells.
    let mut definite_row = vec![content.height > 0.; num_rows];
    for (definite, height) in definite_row.iter_mut().zip(&row_h) {
        *definite |= *height > 0.;
    }
    let mut row_baseline = vec![0.0f32; num_rows];
    let mut measurements = Vec::with_capacity(cells.len());
    for cell in &mut cells {
        let start = cell.col;
        let end = (start + cell.colspan).min(col_count);
        // A spanning cell also covers the inter-column spacing between the columns it spans.
        let cell_border_w = col_w[start..end].iter().sum::<f32>()
            + spacing * (end - start).saturating_sub(1) as f32;
        if !collapsed
            && cell.boxx.children.is_empty()
            && style_of(&cell.boxx, styles)
                .and_then(|s| s.extra_properties.get("empty-cells"))
                .is_some_and(|v| v == "hide")
        {
            cell.boxx.style.visible = false;
        }
        if cell.boxx.style.row_background.is_none() {
            cell.boxx.style.row_background = columns.get(start).and_then(|c| c.background);
        }
        // An unconstrained track can receive no space at all under fixed
        // layout. Its padding must not paint over a neighbouring column.
        if fixed_layout {
            let d = &mut cell.boxx.dimensions;
            let room = (cell_border_w - d.border.left - d.border.right).max(0.);
            let padding = d.padding.left + d.padding.right;
            if padding > room {
                d.padding.left *= room / padding;
                d.padding.right *= room / padding;
            }
        }
        let m = cell.boxx.dimensions.margin;
        let b = cell.boxx.dimensions.border;
        let p = cell.boxx.dimensions.padding;
        let h_edges = m.left + m.right + b.left + b.right + p.left + p.right;
        let cw = (cell_border_w - h_edges).max(0.0);
        cell.boxx.dimensions.content.x = cell_left(start, cell_border_w) + m.left + b.left + p.left;
        cell.boxx.dimensions.content.y = grid_top + m.top + b.top + p.top;
        cell.boxx.dimensions.content.width = cw;
        if cell.boxx.style.vertical_flow {
            cell.boxx.dimensions.content.height =
                orthogonal_cell_height(&cell.boxx, styles).unwrap_or_default();
        }
        let reusable = !cell.boxx.style.vertical_flow && can_move_cell_contents(&cell.boxx, styles);
        let mut probe;
        let measured = if reusable {
            &mut cell.boxx
        } else {
            // Keep structural children intact for the height-dependent pass.
            probe = cell.boxx.clone();
            &mut probe
        };
        let laid = layout_flex_item_contents(measured, ctx, styles, measurer);
        let baseline = if measured.style.vertical_align == style::VerticalAlign::Baseline {
            let first = if measured.children.is_empty() {
                laid
            } else {
                crate::flex::nth_line_baseline(measured, 1, styles)
                    .map_or(laid, |y| y - measured.dimensions.content.y)
            };
            let distance = b.top + p.top + first;
            row_baseline[cell.row] = row_baseline[cell.row].max(distance);
            Some(distance)
        } else {
            None
        };
        // Honor an explicit cell height as a floor.
        let explicit_h = explicit_height(&cell.boxx, styles).unwrap_or(0.0);
        if cell.rowspan == 1 && explicit_h > 0. {
            definite_row[cell.row] = true;
        }
        measurements.push((laid, explicit_h, reusable, baseline));
    }

    // --- Row heights = max cell (border-box) height; rowspan distributes to the last covered row. ---
    row_h.resize(num_rows, 0.0);
    let mut constrained: Vec<_> = row_h.iter().map(|h| *h > 0.).collect();
    // Account for all non-spanning minima before distributing a deficit.
    // Otherwise later cells add their height a second time to the span.
    for (i, cell) in [false, true].into_iter().flat_map(|spanning| {
        cells
            .iter()
            .enumerate()
            .filter(move |(_, c)| (c.rowspan > 1) == spanning)
    }) {
        let b = cell.boxx.dimensions.border;
        let p = cell.boxx.dimensions.padding;
        let m = cell.boxx.dimensions.margin;
        let v_edges = m.top + m.bottom + b.top + b.bottom + p.top + p.bottom;
        let (laid, explicit_h, _, baseline) = measurements[i];
        let shift = baseline.map_or(0., |y| row_baseline[cell.row] - y);
        let total = (laid + shift).max(explicit_h) + v_edges;
        if cell.rowspan <= 1 {
            let r = cell.row.min(num_rows.saturating_sub(1));
            row_h[r] = row_h[r].max(total);
            constrained[r] |= explicit_height(&cell.boxx, styles).is_some();
        } else {
            // Distribute: ensure the rows it covers sum to at least its height.
            let start = cell.row;
            let end = (start + cell.rowspan).min(num_rows);
            let have = row_h[start..end].iter().sum::<f32>()
                + row_spacing * (end - start).saturating_sub(1) as f32;
            if total > have {
                let last = end.saturating_sub(1).max(start);
                if last < num_rows {
                    row_h[last] += total - have;
                }
            }
        }
    }

    // In a definite-height table, distribute excess height to
    // unconstrained rows first, in proportion to their natural sizes.
    let rows_total = row_h.iter().sum::<f32>() + row_spacing * (num_rows as f32 + 1.0);
    let target_height = clamp_height(boxx, content.height, 0., styles);
    if num_rows > 0 && target_height > rows_total + 0.5 {
        let all_fixed = constrained.iter().all(|fixed| *fixed);
        let eligible = |fixed: bool| all_fixed || !fixed;
        let mut count = 0;
        let mut weight = 0.;
        for (&h, &fixed) in row_h.iter().zip(&constrained) {
            if eligible(fixed) {
                count += 1;
                weight += h;
            }
        }
        for (h, fixed) in row_h.iter_mut().zip(constrained) {
            if eligible(fixed) {
                let share = if weight > 0. {
                    *h / weight
                } else {
                    1. / count as f32
                };
                *h += (target_height - rows_total) * share;
            }
        }
    }

    // Row y offsets. Like columns, each row is preceded by `spacing` in the separated model (with a
    // leading `spacing` above row 0); collapsed → flush. `row_y[r]` is row r's top.
    let mut row_y = vec![0.0f32; num_rows + 1];
    let mut y = row_spacing;
    for r in 0..num_rows {
        row_y[r] = y;
        if !hidden_rows[r] {
            y += row_h[r] + row_spacing;
        }
    }
    row_y[num_rows] = y;
    let grid_h: f32 = y; // includes leading + trailing + inter-row spacing

    // --- Final placement: each cell fills its spanned column/row rect. ---
    for (cell, (laid, _, reusable, baseline)) in cells.iter_mut().zip(measurements) {
        let start_c = cell.col;
        let end_c = (start_c + cell.colspan).min(col_count);
        let start_r = cell.row.min(num_rows.saturating_sub(1));
        let end_r = (cell.row + cell.rowspan).min(num_rows);
        let cell_border_w = (col_x[end_c] - col_x[start_c] - spacing).max(0.);
        let cell_border_h = (row_y[end_r] - row_y[start_r] - row_spacing).max(0.);
        // Keep a spanning cell's content in its original coordinate system.
        // Clip off any leading collapsed rows or columns instead of reflowing.
        let clipped = hidden_cols[start_c..end_c].contains(&true)
            || hidden_rows[start_r..end_r].contains(&true);
        let mut cut_x = 0.;
        let mut cut_y = 0.;
        if clipped {
            cell.boxx.style.clips_overflow = true;
            let rtl = table_cs.direction == style::Direction::Rtl;
            for i in 0..end_c - start_c {
                let c = if rtl { end_c - 1 - i } else { start_c + i };
                if !hidden_cols[c] {
                    break;
                }
                cut_x += col_w[c];
            }
            for r in start_r..end_r {
                if !hidden_rows[r] {
                    break;
                }
                cut_y += row_h[r];
            }
        }
        let m = cell.boxx.dimensions.margin;
        let b = cell.boxx.dimensions.border;
        let p = cell.boxx.dimensions.padding;
        let h_edges = m.left + m.right + b.left + b.right + p.left + p.right;
        let v_edges = m.top + m.bottom + b.top + b.bottom + p.top + p.bottom;
        let cw = (cell_border_w - h_edges).max(0.0);
        let ch = (cell_border_h - v_edges).max(0.0);
        let cx = cell_left(start_c, cell_border_w) + m.left + b.left + p.left;
        let cy = grid_top + row_y[start_r] + m.top + b.top + p.top;
        let dx = cx - cell.boxx.dimensions.content.x;
        let dy = cy - cell.boxx.dimensions.content.y;
        cell.boxx.dimensions.content = Rect {
            x: cx,
            y: cy,
            width: cw,
            height: ch,
        };
        // Align the contents within the final row allocation. The cell's
        // border, background and hit area still span the whole track.
        let laid = if reusable {
            laid
        } else {
            // An auto-height row fills its cells after measuring them.
            // This does not give percentage descendants a definite basis.
            if !cell.boxx.style.vertical_flow
                && !definite_row[cell.row]
                && style_of(&cell.boxx, styles)
                    .is_none_or(|s| s.height.is_none() && s.height_pct.is_none())
            {
                cell.boxx.dimensions.content.height = 0.;
            }
            let laid = layout_flex_item_contents(&mut cell.boxx, ctx, styles, measurer);
            cell.boxx.dimensions.content.height = ch;
            cell.boxx.dimensions.content.width = cw;
            laid
        };
        // Orthogonal cells have already applied text-align along y.
        // Their vertical-align distributes free space on the x axis.
        let vertical = cell.boxx.style.vertical_flow;
        let spare = if vertical { 0. } else { (ch - laid).max(0.) };
        let offset = match cell.boxx.style.vertical_align {
            style::VerticalAlign::Middle => spare / 2.,
            style::VerticalAlign::Bottom => spare,
            _ => baseline.map_or(0., |y| row_baseline[cell.row] - y),
        };
        let offset = (if reusable { dy + offset } else { offset }) - cut_y;
        let mut dx = (if reusable { dx } else { 0. }) - cut_x;
        if vertical && !cell.boxx.children.is_empty() {
            let (start, end) = cell
                .boxx
                .children
                .iter()
                .filter(|child| !is_out_of_flow(child, styles))
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(l, r), child| {
                    let rect = child.dimensions.margin_box();
                    (l.min(rect.x), r.max(rect.x + rect.width))
                });
            let spare = (cw - (end - start)).max(0.);
            if start.is_finite() && spare > 0. {
                let align = match cell.boxx.style.vertical_align {
                    style::VerticalAlign::Middle => spare / 2.,
                    style::VerticalAlign::Bottom => spare,
                    _ => 0.,
                };
                let reversed =
                    style_of(&cell.boxx, styles).is_some_and(|s| s.writing_mode.block_reversed());
                dx = cx - start + if reversed { spare - align } else { align } - cut_x;
            }
        }
        if offset != 0. || dx != 0. {
            for child in &mut cell.boxx.children {
                if !is_out_of_flow(child, styles) {
                    translate_layout_subtree(child, dx, offset);
                }
            }
        }
    }

    // The table box is at least as wide as its columns. Record the used width.
    boxx.dimensions.content.width = table_width;

    // Rebuild the table box's children: captions first (above), then the flattened cells (the row /
    // row-group boxes were structural only — cells carry their own borders/backgrounds, so we drop
    // the wrappers and paint cells directly, mirroring how grid flattens its items).
    // `caption-side: bottom` captions sit below the grid.
    let bottom_origin = Rect {
        y: grid_top + grid_h + d.padding.bottom + d.border.bottom,
        ..wrapper
    };
    let bottom_caption_h =
        layout_table_captions(&mut bottom_captions, bottom_origin, ctx, styles, measurer);

    if caption_h != 0. || bottom_caption_h != 0. {
        boxx.style
            .extras
            .get_or_insert_with(Default::default)
            .table_captions = Some((caption_h, bottom_caption_h));
    }
    let mut new_children: Vec<LayoutBox> =
        Vec::with_capacity(top_captions.len() + cells.len() + bottom_captions.len());
    new_children.append(&mut top_captions);
    // Row and column boxes are flattened, but each image positions
    // against its entire originating track or group, not individual cells.
    for group in [true, false] {
        image_layers(
            &mut new_children,
            styles,
            (spacing > 0. || row_spacing > 0.).then_some(&cells),
            columns
                .iter()
                .take(col_count)
                .map(|c| if group { c.group } else { c.node }),
            |first, last| {
                let width = col_x[last] + col_w[last] - col_x[first];
                Rect {
                    x: cell_left(first, width),
                    y: grid_top + row_spacing,
                    width,
                    height: (grid_h - 2. * row_spacing).max(0.),
                }
            },
        );
    }
    for group in [true, false] {
        image_layers(
            &mut new_children,
            styles,
            (spacing > 0. || row_spacing > 0.).then_some(&cells),
            origins.iter().map(|r| if group { r.1 } else { r.0 }),
            |first, last| Rect {
                x: content.x + spacing,
                y: grid_top + row_y[first],
                width: (table_width - 2. * spacing).max(0.),
                height: row_y[last] + row_h[last] - row_y[first],
            },
        );
    }
    for cell in cells {
        if hidden_cols[cell.col..cell.col + cell.colspan].contains(&false)
            && hidden_rows[cell.row..cell.row + cell.rowspan].contains(&false)
        {
            new_children.push(cell.boxx);
        }
    }
    new_children.append(&mut bottom_captions);
    new_children.append(&mut positioned);
    boxx.children = new_children;

    caption_h + grid_h + bottom_caption_h
}

/// Lay out a table's `<caption>` boxes full-width above the grid, stacked. Returns their total
/// height. Each caption is positioned at the table's content origin and laid out as a block.
pub(crate) fn layout_table_captions(
    captions: &mut [LayoutBox],
    content: Rect,
    ctx: Ctx,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    measurer: &dyn TextMeasurer,
) -> f32 {
    let mut y = content.y;
    for cap in captions.iter_mut() {
        cap.style
            .extras
            .get_or_insert_with(Default::default)
            .is_caption = true;
        let containing = Rect {
            x: content.x,
            y,
            width: content.width,
            height: 0.0,
        };
        layout_block(cap, containing, ctx, styles, measurer);
        y += cap.dimensions.margin_box().height;
    }
    y - content.y
}

/// Preserve an image-bearing internal table box once per originating
/// element, including columns with span and groups with several rows.
fn image_layers(
    out: &mut Vec<LayoutBox>,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    spaced_cells: Option<&[TableCell]>,
    tracks: impl Iterator<Item = Option<dom::NodeId>>,
    rect: impl Fn(usize, usize) -> Rect,
) {
    let mut tracks = tracks.enumerate().peekable();
    while let Some((first, id)) = tracks.next() {
        let Some(id) = id else { continue };
        let mut last = first;
        while let Some((i, _)) = tracks.next_if(|(_, next)| *next == Some(id)) {
            last = i;
        }
        let Some(cs) = styles.get(&id) else { continue };
        if cs.background_image_url.is_none() && cs.background_gradient.is_none() {
            continue;
        }
        let paint = paint_style_of(cs);
        let mut layer = LayoutBox::new(BoxContent::Block, paint, Some(id));
        let area = rect(first, last);
        layer.dimensions.content = area;
        if let Some(cells) = spaced_cells {
            let clips = cells
                .iter()
                .filter_map(|cell| {
                    let b = cell.boxx.dimensions.border_box();
                    let x = b.x.max(area.x);
                    let y = b.y.max(area.y);
                    let width = (b.x + b.width).min(area.x + area.width) - x;
                    let height = (b.y + b.height).min(area.y + area.height) - y;
                    (width > 0. && height > 0.).then_some(Rect {
                        x: x - area.x,
                        y: y - area.y,
                        width,
                        height,
                    })
                })
                .collect();
            layer
                .style
                .extras
                .get_or_insert_with(Default::default)
                .table_cell_clips = Some(clips);
        }
        out.push(layer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Metrics;
    impl TextMeasurer for Metrics {
        fn text_width(&self, text: &str, px: f32, _weight: f32, _family: Option<&str>) -> f32 {
            text.len() as f32 * px
        }
        fn line_height(&self, px: f32, _family: Option<&str>) -> f32 {
            px
        }
    }

    fn add(doc: &mut dom::Document, parent: dom::NodeId, tag: &str, css: &str) -> dom::NodeId {
        let id = doc.append_element(parent, tag);
        if let dom::NodeData::Element(el) = &mut doc.get_mut(id).data {
            el.attrs.insert("style".into(), css.into());
        }
        id
    }

    fn grid(doc: &dom::Document, table: dom::NodeId) -> LayoutBox {
        let styles = style::cascade(doc, &[]);
        let root = layout_document(doc, &styles, 800., 600., &Metrics, &HashMap::new(), None);
        root.children
            .into_iter()
            .find(|b| b.node == Some(table))
            .expect("table")
    }

    #[test]
    fn intrinsically_sized_cells_do_not_resolve_descendant_percentage_heights() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let table = add(&mut doc, root, "div", "display:table");
        let cell = add(&mut doc, table, "div", "display:table-cell");
        add(&mut doc, cell, "div", "width:80px;height:80px");
        add(&mut doc, cell, "div", "width:20%;height:20%");
        let grid = grid(&doc, table);
        let cell = &grid.children[0];
        assert_eq!(cell.dimensions.content.height, 80.);
        assert_eq!(cell.children[1].dimensions.content.height, 0.);
    }

    #[test]
    fn column_and_cell_constraints_participate_in_auto_table_sizing() {
        for track in ["table-column-group", "table-column", "table-cell"] {
            for limits in ["min-width:96px", "width:288px;max-width:96px"] {
                let mut doc = dom::Document::new();
                let root = doc.root();
                let table = add(&mut doc, root, "div", "display:table");
                let cell_css = if track == "table-cell" {
                    limits
                } else {
                    add(&mut doc, table, "div", &format!("display:{track};{limits}"));
                    ""
                };
                add(
                    &mut doc,
                    table,
                    "div",
                    &format!("display:table-cell;height:96px;{cell_css}"),
                );
                let layout = grid(&doc, table);
                assert_eq!(
                    layout.children[0].dimensions.content.width, 96.,
                    "{track} {limits}"
                );
            }
        }
    }

    #[test]
    fn table_size_constraints_are_distributed_to_empty_tracks() {
        for css in [
            "min-width:96px;min-height:96px",
            "width:96px;height:288px;max-height:96px",
        ] {
            let mut doc = dom::Document::new();
            let root = doc.root();
            let table = add(&mut doc, root, "div", &format!("display:table;{css}"));
            add(&mut doc, table, "div", "display:table-cell");
            let layout = grid(&doc, table);
            let cell = layout.children[0].dimensions.content;
            assert_eq!((cell.width, cell.height), (96., 96.), "{css}");
        }
    }

    #[test]
    fn empty_collapsed_tables_have_no_padding_even_when_shrink_wrapped() {
        for sizing in ["content-box", "border-box"] {
            let mut doc = dom::Document::new();
            let root = doc.root();
            let wrap = add(&mut doc, root, "div", "float:left");
            add(&mut doc, wrap, "table", &format!("border-collapse:collapse;box-sizing:{sizing};width:100px;height:100px;padding:100px 50%"));
            let wrapper = grid(&doc, wrap);
            assert_eq!(wrapper.dimensions.content.width, 100.);
            assert_eq!(wrapper.dimensions.content.height, 100.);
        }
    }

    #[test]
    fn shrink_to_fit_accounts_for_the_outer_half_of_collapsed_cell_borders() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let wrap = add(&mut doc, root, "div", "float:left");
        let table = add(
            &mut doc,
            wrap,
            "div",
            "display:table;border-collapse:collapse",
        );
        add(
            &mut doc,
            table,
            "div",
            "display:table-cell;border-right:10px solid",
        );
        assert_eq!(grid(&doc, wrap).dimensions.content.width, 10.);
    }

    #[test]
    fn caption_minimum_includes_auto_sized_block_borders() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let table = add(&mut doc, root, "div", "display:table");
        let caption = add(
            &mut doc,
            table,
            "div",
            "display:table-caption;padding-right:50px;border-right:10px solid",
        );
        add(&mut doc, caption, "div", "border-right:10px solid");
        assert_eq!(grid(&doc, table).dimensions.content.width, 70.);
    }

    #[test]
    fn misparented_inline_cells_share_an_atomic_table_between_words() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let span = add(&mut doc, parent, "span", "");
        doc.append_child(span, dom::NodeData::Text("a ".into()));
        for text in ["b", "c"] {
            let cell = add(&mut doc, span, "span", "display:table-cell");
            doc.append_child(cell, dom::NodeData::Text(text.into()));
        }
        doc.append_child(span, dom::NodeData::Text(" ".into()));
        let end = add(&mut doc, span, "span", "");
        doc.append_child(end, dom::NodeData::Text("d".into()));
        let line = grid(&doc, parent);
        assert_eq!(line.children.len(), 3);
        let table = &line.children[1];
        assert!(table.anonymous_table);
        assert_eq!(table.children.len(), 2);
        assert_eq!(table.dimensions.content.width, 32.);
        assert_eq!(table.dimensions.content.x, 32.);
        assert_eq!(line.children[2].dimensions.content.x, 80.);
        assert_eq!(
            line.children[2].dimensions.content.y,
            line.children[0].dimensions.content.y
        );
    }

    #[test]
    fn replaced_table_parts_share_an_anonymous_cell_with_preserved_spaces() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let table = add(&mut doc, root, "div", "display:table;white-space:pre");
        let row = add(&mut doc, table, "div", "display:table-row");
        let mut sizes = HashMap::new();
        for _ in 0..2 {
            doc.append_child(row, dom::NodeData::Text(" ".into()));
            let img = add(&mut doc, row, "img", "display:table-cell");
            sizes.insert(img, (16., 16.));
        }
        doc.append_child(row, dom::NodeData::Text(" ".into()));
        add(&mut doc, row, "div", "display:table-cell;width:16px");
        doc.append_child(row, dom::NodeData::Text("  ".into()));
        add(&mut doc, row, "div", "display:table-cell;width:16px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Metrics, &sizes, None);
        let cells = &tree.children[0].children;
        assert_eq!(cells.len(), 3);
        assert_eq!(cells[0].style.white_space, style::WhiteSpace::Pre);
        assert_eq!(cells[0].dimensions.content.width, 80.);
        assert_eq!(cells[1].dimensions.content.x, 80.);
    }

    #[test]
    fn empty_internal_parts_do_not_force_a_line_break() {
        for display in ["table-column-group", "table-caption"] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            let span = add(&mut doc, parent, "span", "");
            doc.append_child(span, dom::NodeData::Text("a ".into()));
            add(&mut doc, span, "span", &format!("display:{display}"));
            doc.append_child(span, dom::NodeData::Text("b".into()));
            let line = grid(&doc, parent);
            assert_eq!(line.children[1].dimensions.content.width, 0.);
            assert_eq!(line.children[2].dimensions.content.x, 32.);
        }
    }

    #[test]
    fn inline_border_encloses_text_and_adjacent_anonymous_table() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let span = add(&mut doc, parent, "span", "border:3px solid");
        doc.append_child(span, dom::NodeData::Text("a ".into()));
        let cell = add(&mut doc, span, "span", "display:table-cell");
        doc.append_child(cell, dom::NodeData::Text("b".into()));
        let line = grid(&doc, parent);
        let fragment = &line.children[0];
        assert_eq!(fragment.node, Some(span));
        assert_eq!(fragment.dimensions.border_box().width, 54.);
        assert_eq!(fragment.children.len(), 2);
    }

    #[test]
    fn inline_table_aligns_its_first_row_to_adjacent_text() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let parent = add(&mut doc, root, "div", "font-size:0");
        let before = add(&mut doc, parent, "span", "font:16px/1 serif");
        doc.append_child(before, dom::NodeData::Text("left".into()));
        doc.append_child(parent, dom::NodeData::Text(" ".into()));
        let table = add(
            &mut doc,
            parent,
            "span",
            "display:inline-table;font:16px/1 serif",
        );
        for text in ["first", "second"] {
            let row = add(&mut doc, table, "span", "display:table-row");
            doc.append_child(row, dom::NodeData::Text(text.into()));
        }
        let line = grid(&doc, parent);
        let rows = &line.children[1].children;
        assert_eq!(line.children[1].dimensions.content.x, 64.);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            line.children[0].dimensions.content.y,
            rows[0].children[0].dimensions.content.y
        );
        assert!(rows[1].dimensions.content.y > rows[0].dimensions.content.y);
    }

    #[test]
    fn equal_collapsed_borders_use_the_earliest_cell_at_a_junction() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let table = add(&mut doc, root, "table", "border-collapse:collapse");
        for colors in [["blue", "yellow"], ["green", "orange"]] {
            let row = add(&mut doc, table, "tr", "");
            for color in colors {
                add(
                    &mut doc,
                    row,
                    "td",
                    &format!("width:20px;height:20px;border:10px solid {color}"),
                );
            }
        }
        let table = grid(&doc, table);
        let cell = &table.children[3];
        let corners = cell
            .style
            .extras
            .as_ref()
            .unwrap()
            .collapsed_corners
            .unwrap();
        assert_eq!(
            corners[0],
            style::Rgba {
                r: 0,
                g: 0,
                b: 255,
                a: 255
            }
        );
    }

    #[test]
    fn row_background_image_is_clipped_to_cells_in_separated_tables() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let table = add(&mut doc, root, "table", "border-spacing:2px");
        let row = add(&mut doc, table, "tr", "background-image:url(checks.png)");
        for _ in 0..2 {
            add(&mut doc, row, "td", "width:20px;height:10px;padding:0");
        }
        let table = grid(&doc, table);
        let layer = &table.children[0];
        let clips = layer
            .style
            .extras
            .as_ref()
            .unwrap()
            .table_cell_clips
            .as_deref()
            .unwrap();
        assert_eq!(layer.dimensions.content.width, 42.);
        assert_eq!(clips.len(), 2);
        assert_eq!((clips[0].x, clips[0].width, clips[1].x), (0., 20., 22.));
    }

    #[test]
    fn captions_span_the_outer_edges_of_a_collapsed_grid() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let table = add(&mut doc, root, "table", "border-collapse:collapse");
        add(&mut doc, table, "caption", "height:20px;border:4px solid");
        let row = add(&mut doc, table, "tr", "");
        add(
            &mut doc,
            row,
            "td",
            "width:100px;height:30px;border:4px solid",
        );
        let grid = grid(&doc, table);
        let caption = grid.children[0].dimensions.border_box();
        let outer = grid.dimensions.border_box();
        assert_eq!(
            (caption.x, caption.y, caption.width),
            (outer.x, outer.y, outer.width)
        );
    }

    #[test]
    fn captions_reserve_wrapper_space_outside_the_painted_grid() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "table");
        add(
            &mut doc,
            table,
            "caption",
            "display:table-caption;height:12px;width:100px",
        );
        let row = add(&mut doc, table, "tr", "");
        add(&mut doc, row, "td", "height:20px");
        add(
            &mut doc,
            table,
            "caption",
            "display:table-caption;height:8px;caption-side:bottom",
        );
        let grid = grid(&doc, table);
        assert_eq!(
            grid.style.extras.as_ref().unwrap().table_captions,
            Some((12., 8.))
        );
        assert_eq!(grid.dimensions.border_box().width, 100.);
        assert_eq!(grid.children.len(), 3);
    }

    #[test]
    fn rtl_table_starts_first_column_at_the_right_edge() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let table = add(
            &mut doc,
            root,
            "table",
            "direction:rtl;table-layout:fixed;width:100px;border-spacing:0",
        );
        let row = add(&mut doc, table, "tr", "");
        add(&mut doc, row, "td", "width:30px;padding:0");
        add(&mut doc, row, "td", "");
        let grid = grid(&doc, table);
        assert_eq!(grid.children[0].dimensions.border_box().x, 70.);
        assert_eq!(grid.children[1].dimensions.border_box().x, 0.);
    }

    #[test]
    fn auto_table_wraps_breakable_cell_text_to_the_column_width() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let table = add(&mut doc, root, "table", "border-spacing:0");
        add(&mut doc, table, "col", "width:80px");
        let row = add(&mut doc, table, "tr", "");
        let cell = add(&mut doc, row, "td", "padding:0");
        doc.append_child(
            cell,
            dom::NodeData::Text("one two three four five six".into()),
        );
        assert_eq!(grid(&doc, table).dimensions.content.width, 80.);
    }

    #[test]
    fn fixed_table_reserves_columns_before_first_row_cell_widths() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "table");
        if let dom::NodeData::Element(el) = &mut doc.get_mut(table).data {
            el.attrs.insert(
                "style".into(),
                "table-layout:fixed;width:428px;border:6px solid;border-spacing:4px 0".into(),
            );
        }
        let group = add(&mut doc, table, "colgroup", "background:lime");
        add(&mut doc, group, "col", "width:40%;background:orange");
        let row = add(&mut doc, table, "tr", "");
        add(&mut doc, row, "td", "width:250px");
        add(&mut doc, row, "td", "width:60px;padding:0 10px");
        add(&mut doc, row, "td", "");
        let next = add(&mut doc, table, "tr", "");
        let wide = add(&mut doc, next, "td", "width:600px");
        doc.append_child(wide, dom::NodeData::Text("unbreakable-unbreakable".into()));
        let styles = style::cascade(&doc, &[]);
        assert_eq!(styles[&table].get_property("table-layout"), "fixed");
        assert_eq!(styles[&row].get_property("table-layout"), "auto");
        let grid = grid(&doc, table);
        assert_eq!(grid.dimensions.border_box().width, 428.);
        let widths: Vec<_> = grid
            .children
            .iter()
            .map(|b| b.dimensions.border_box().width)
            .collect();
        assert_eq!(widths, [160., 80., 160., 160.]);
        assert_eq!(
            grid.children[0].style.row_background,
            Some(style::Rgba {
                r: 255,
                g: 165,
                b: 0,
                a: 255
            })
        );
    }

    #[test]
    fn collapsed_tracks_retain_sizing_contributions_but_not_gutters() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let table = add(&mut doc, root, "table", "border-spacing:5px");
        add(&mut doc, table, "col", "visibility:collapse");
        add(&mut doc, table, "col", "");
        let row = add(&mut doc, table, "tr", "visibility:collapse");
        add(&mut doc, row, "td", "padding:0;width:30px;height:30px");
        add(&mut doc, row, "td", "padding:0;width:80px");
        let row = add(&mut doc, table, "tr", "");
        add(&mut doc, row, "td", "padding:0");
        add(&mut doc, row, "td", "padding:0;height:20px");
        let grid = grid(&doc, table);
        assert_eq!(grid.children.len(), 1);
        let cell = grid.children[0].dimensions.content;
        assert_eq!(
            (cell.x, cell.y, cell.width, cell.height),
            (5., 5., 80., 20.)
        );
        assert_eq!(grid.dimensions.content.width, 90.);
        assert_eq!(grid.dimensions.content.height, 30.);
    }

    #[test]
    fn separated_table_includes_gaps_in_the_spanning_cell_width() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let table = add(
            &mut doc,
            root,
            "table",
            "border-spacing:20px;empty-cells:hide",
        );
        let row = add(&mut doc, table, "tr", "");
        let span = add(&mut doc, row, "td", "width:100px;padding:0");
        if let dom::NodeData::Element(el) = &mut doc.get_mut(span).data {
            el.attrs.insert("colspan".into(), "3".into());
        }
        let grid = grid(&doc, table);
        assert_eq!(grid.children[0].dimensions.content.width, 100.);
        assert!(!grid.children[0].style.visible);
    }

    #[test]
    fn fixed_table_divides_a_spanning_width_without_counting_internal_gaps_twice() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let table = add(
            &mut doc,
            root,
            "table",
            "table-layout:fixed;width:220px;border-spacing:5px",
        );
        add(&mut doc, table, "col", "width:40px");
        let row = add(&mut doc, table, "tr", "");
        let span = add(&mut doc, row, "td", "width:125px;padding:0");
        if let dom::NodeData::Element(el) = &mut doc.get_mut(span).data {
            el.attrs.insert("colspan".into(), "2".into());
        }
        add(&mut doc, row, "td", "");
        let next = add(&mut doc, table, "tr", "");
        for _ in 0..3 {
            add(&mut doc, next, "td", "");
        }
        let grid = grid(&doc, table);
        let widths: Vec<_> = grid
            .children
            .iter()
            .map(|b| b.dimensions.border_box().width)
            .collect();
        assert_eq!(widths, [125., 80., 40., 80., 80.]);
    }

    #[test]
    fn table_row_aligns_first_lines_through_nested_padding() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "table");
        let row = add(&mut doc, table, "tr", "vertical-align:baseline");
        for (outer, inner) in [(0, 40), (12, 3), (40, 0)] {
            let td = add(&mut doc, row, "td", &format!("padding:{outer}px 0 0"));
            let div = add(&mut doc, td, "div", &format!("padding-top:{inner}px"));
            doc.append_child(div, dom::NodeData::Text("text".into()));
        }
        let grid = grid(&doc, table);
        for cell in grid.children {
            let run = &cell.children[0].children[0];
            assert_eq!(run.dimensions.content.y - grid.dimensions.content.y, 42.);
        }
    }
}
