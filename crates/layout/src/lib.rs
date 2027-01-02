//! Box-model layout. Turns the styled DOM into a tree of positioned boxes.
//!
//! This file defines the *public contract* (geometry types, the paint-facing [`LayoutBox`],
//! the [`TextMeasurer`] trait, and [`layout_document`]). The block/inline layout algorithm
//! that fills it in is implemented against these types. Consumers (the engine's painter)
//! depend only on the shapes here, never on how layout is computed.

use std::collections::HashMap;

mod anchors;
mod bidi;
mod block;
mod build;
mod flex;
mod float;
mod frameset;
mod geometry;
mod grid;
mod inline;
mod intrinsic;
mod linebreak;
mod sizing;
pub mod svg;
mod table;
mod text_units;
pub use text_units::grapheme_indices;
mod types;

pub(crate) use block::*;
pub(crate) use build::*;
pub(crate) use float::*;

/// Run `f` with a guarantee of at least ~1 MiB of stack headroom, allocating a fresh stack segment
/// if the current one is nearly exhausted. Wrap the per-level recursive call in the two layout
/// descents (box-tree build, block layout) with this so a pathologically deep DOM grows the stack
/// instead of overflowing it — debug frames are large enough that a few hundred levels would
/// otherwise abort. The fast path (plenty of headroom) is just a stack-pointer check.
#[inline]
pub(crate) fn grow_stack<R>(f: impl FnOnce() -> R) -> R {
    // 64 KiB red zone: if less remains, allocate a 1 MiB segment before recursing.
    stacker::maybe_grow(64 * 1024, 1024 * 1024, f)
}
pub(crate) use flex::*;
pub use geometry::{
    client_rects, collect_used_geometry, document_scroll_height, document_scroll_width, node_rects,
    offset_fixed_boxes, offset_sticky_boxes, position_control_caret, translate_layout_subtree,
    viewport_fixed_paths, viewport_sticky_paths, ClientRects, FixedScrollGeometry, HitRegions,
    StickyPath,
};
pub use grid::resolve_unmeasured_grid_tracks;
pub(crate) use grid::*;
pub(crate) use inline::*;
pub(crate) use intrinsic::*;
pub(crate) use sizing::*;
pub(crate) use table::*;
pub use types::*;

/// Intrinsic SVG dimensions are independent of the raster used for painting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VectorSize {
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub ratio: Option<f32>,
}

/// Measure query containers in CSS pixels, including their nesting depth.
pub fn query_sizes(
    root: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> (usize, HashMap<dom::NodeId, (f32, f32)>) {
    let mut depth = 0;
    let mut sizes = HashMap::new();
    let mut pending = vec![(root, 0)];
    while let Some((item, mut level)) = pending.pop() {
        if let Some(id) = item
            .node
            .filter(|id| styles.get(id).is_some_and(style::is_size_container))
        {
            let content = item.dimensions.content;
            sizes.entry(id).or_insert((content.width, content.height));
            level += 1;
            depth = depth.max(level);
        }
        pending.extend(item.children.iter().map(|child| (child, level)));
    }
    (depth, sizes)
}

/// Sample dimensions and intrinsic sizing information for vector images.
pub struct ImageMetrics<'a> {
    pub sizes: &'a HashMap<dom::NodeId, (f32, f32)>,
    pub vector_sizes: &'a HashMap<dom::NodeId, VectorSize>,
    /// Natural sizes of generated content and marker images, independent of DOM replacements.
    pub generated: &'a HashMap<BoxOrigin, (f32, f32)>,
}

/// Lay out `doc` (with its computed `styles`) into a tree of positioned boxes that fits a
/// viewport `viewport_width` pixels wide. Height is driven by content. The returned root box
/// is positioned at (0, 0); the painter walks it.
pub fn layout_document(
    doc: &dom::Document,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    viewport_width: f32,
    viewport_height: f32,
    measurer: &dyn TextMeasurer,
    intrinsic_sizes: &HashMap<dom::NodeId, (f32, f32)>,
    focused: Option<dom::NodeId>,
) -> LayoutBox {
    layout_document_with_images(
        doc,
        styles,
        viewport_width,
        viewport_height,
        measurer,
        ImageMetrics {
            sizes: intrinsic_sizes,
            generated: &HashMap::new(),
            vector_sizes: &HashMap::new(),
        },
        focused,
    )
}

pub fn layout_document_with_images(
    doc: &dom::Document,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    viewport_width: f32,
    viewport_height: f32,
    measurer: &dyn TextMeasurer,
    images: ImageMetrics<'_>,
    focused: Option<dom::NodeId>,
) -> LayoutBox {
    if let Some(root) = frameset::layout(doc, styles, viewport_width, viewport_height) {
        return root;
    }
    let mut root = layout_flow(
        doc,
        styles,
        (viewport_width, viewport_height),
        measurer,
        images,
        focused,
        None,
    );
    geometry::order_for_paint(&mut root, styles, doc);
    root
}

/// Measure a normal-flow block whose size is independent of its ancestors.
/// Keep the real DOM for inheritance and the real viewport for viewport units.
/// The result is local to the block and unsuitable for painting or hit testing.
pub fn measure_block_branch(
    doc: &dom::Document,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    viewport: (f32, f32),
    measurer: &dyn TextMeasurer,
    images: ImageMetrics<'_>,
    block: dom::NodeId,
) -> LayoutBox {
    layout_flow(doc, styles, viewport, measurer, images, None, Some(block))
}

/// HTML's principal flow governs both root layout and viewport scrolling.
/// Return the root separately because its used flow may come from the body.
pub fn principal_style<'a>(
    doc: &dom::Document,
    styles: &'a HashMap<dom::NodeId, style::ComputedStyle>,
) -> (Option<dom::NodeId>, Option<&'a style::ComputedStyle>) {
    // HTML propagates the first body's flow to the root's used style. Leave
    // computed values intact for inheritance, logical properties and CSSOM.
    let document_element =
        doc.get(doc.root()).children.iter().copied().find(
            |&id| matches!(&doc.get(id).data, dom::NodeData::Element(el) if el.tag == "html"),
        );
    let principal = document_element.and_then(|id| {
        let root = styles.get(&id)?;
        let body = doc.get(id).children.iter().find(|&&child| {
            matches!(&doc.get(child).data, dom::NodeData::Element(el) if el.tag == "body")
        });
        body.and_then(|body| styles.get(body))
            .filter(|s| !isolates_layout(s) && !isolates_layout(root))
            .or(Some(root))
    });
    (document_element, principal)
}

fn layout_flow(
    doc: &dom::Document,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    (viewport_width, viewport_height): (f32, f32),
    measurer: &dyn TextMeasurer,
    images: ImageMetrics<'_>,
    focused: Option<dom::NodeId>,
    branch: Option<dom::NodeId>,
) -> LayoutBox {
    // 1. Build the box tree from the DOM (skipping hidden / non-rendered subtrees), inserting
    //    anonymous blocks where block and inline siblings mix. Image boxes are sized from their
    //    intrinsic dimensions (and any CSS width/height) during layout. `focused` is the node id
    //    of the focused text field, which gets a `BoxContent::Caret` bar after its value text.
    // Snapshot every table cell's colspan/rowspan from the DOM so `layout_table` (which only sees
    // the box tree + styles) can honor them without a new threaded parameter.
    capture_table_spans(doc);
    // Measure auto scrollports with their full inline size first. Reserve
    // tracks together in bounded passes, including nested scrollers.
    let layout =
        |columns: &std::collections::HashMap<dom::NodeId, usize>,
         auto_scrollbars: &std::collections::HashMap<dom::NodeId, [bool; 2]>| {
            let mut root = LayoutBox::new(BoxContent::Block, PaintStyle::default(), None);
            let bx_ctx = BuildCtx {
                columns,
                auto_scrollbars,
                slots: Default::default(),
                measurer,
                styles,
                intrinsic_sizes: images.sizes,
                generated_sizes: images.generated,
                vector_sizes: images.vector_sizes,
                focused,
            };
            if let Some(block) = branch {
                build_box(
                    doc,
                    block,
                    doc.get(block).parent,
                    &bx_ctx,
                    &mut root.children,
                );
            } else {
                root.children = build_children(doc, doc.root(), Some(doc.root()), &bx_ctx);
            }

            // 2. The root is the viewport block. Lay it out against a containing block that is the
            //    viewport: origin (0,0), width = viewport_width.
            let gutter = root
                .children
                .iter()
                .find_map(|b| b.node)
                .filter(|&id| doc.get(id).parent == Some(doc.root()))
                .and_then(|id| styles.get(&id))
                .map(|cs| cs.scrollbar_gutters(true, [false; 2]))
                .unwrap_or_default();
            let viewport = Rect {
                x: gutter.left,
                y: gutter.top,
                width: (viewport_width - gutter.left - gutter.right).max(0.),
                height: (viewport_height - gutter.top - gutter.bottom).max(0.),
            };
            let containing = Rect {
                height: 0.,
                ..viewport
            };
            let (document_element, principal) = if branch.is_none() {
                principal_style(doc, styles)
            } else {
                (None, None)
            };
            let principal_flow = principal
                .map(|cs| (cs.writing_mode, cs.used_direction()))
                .unwrap_or((style::WritingMode::HorizontalTb, style::Direction::Ltr));
            let initial_flow = principal
                .or_else(|| root.children.iter().find_map(|b| style_of(b, styles)))
                .map(|s| (s.writing_mode, s.direction))
                .unwrap_or(principal_flow);
            // The initial containing block (for absolutes with no positioned ancestor) is the viewport.
            let ctx = Ctx {
                grid_probes: &Default::default(),
                table_probes: &Default::default(),
                flex_probes: &Default::default(),
                measuring_flex: false,
                document_element,
                orthogonal_height: viewport.height,
                scroll_height_limit: viewport.height,
                measuring_cyclic_padding: false,
                parent_flow: principal_flow,
                clamp: None,
                positioned: viewport,
                positioned_flow: initial_flow,
                fixed_flow: initial_flow,
                min_content_height: false,
                positioned_grid: None,
                fixed: viewport,
                defer_stretch: false,
                query_height: viewport.height,
                quirks_table_basis: None,
                viewport,
                // Sticky offsets use the viewport until a scrolling ancestor replaces it.
                scrollport: Some(viewport),
            };
            root.viewport_reversed_x = principal_flow.0.block_reversed();
            layout_block(&mut root, containing, ctx, styles, measurer);
            root
        };
    let mut auto = std::collections::HashMap::new();
    let mut columns = std::collections::HashMap::new();
    let mut root = layout(&columns, &auto);
    // Measure the second axis after reflow. A horizontal bar may grow
    // an auto-height container, while a fixed height loses client space.
    for _ in 0..2 {
        let mut changed = false;
        let mut pending = vec![&root];
        while let Some(b) = pending.pop() {
            pending.extend(b.children.iter());
            if let Some((id, (count, _))) = b.node.zip(b.column_geometry) {
                if styles.get(&id).is_some_and(|s| s.column_markers.is_some())
                    && columns.insert(id, count) != Some(count)
                {
                    changed = true;
                }
            }
            if !b.style.clips_overflow || (b.children.is_empty() && b.grid_geometry.is_none()) {
                continue;
            }
            let Some((id, cs)) = b.node.and_then(|id| styles.get(&id).map(|s| (id, s))) else {
                continue;
            };
            if !cs.overflow_scrollport
                || cs.scrollbar_tracks([false; 2]) == cs.scrollbar_tracks([true; 2])
            {
                continue;
            }
            let mut axes = b.style.auto_scrollbar;
            let gutter = cs.scrollbar_gutters(false, axes);
            let mut port = b.dimensions.content;
            block::inset_scrollport(&mut port, gutter);
            if port.width <= 0. || port.height <= 0. {
                continue;
            }
            // Grid areas contribute to scrollable overflow even when
            // no item occupies the last track. Track ends are relative
            // to the content edge and stored in logical axis order.
            if let Some(grid) = &b.grid_geometry {
                let [width, height] = grid.physical_track_end();
                axes[0] |= width > port.width + 0.01;
                axes[1] |= height > port.height + 0.01;
            }
            let (block, inline) = cs.writing_mode.start_edges(cs.direction);
            let reverse_x = [block, inline].contains(&style::EdgeSide::Right);
            let reverse_y = [block, inline].contains(&style::EdgeSide::Bottom);
            // Carry the furthest reachable edge through each ancestor's
            // overflow clip. An expanded clip only contributes to scrollable
            // overflow where descendant content actually fills it.
            let ends = |r: Rect| {
                [
                    if reverse_x { -r.x } else { r.x + r.width },
                    if reverse_y { -r.y } else { r.y + r.height },
                ]
            };
            let starts = [ends(port)[0] - port.width, ends(port)[1] - port.height];
            let mut children: Vec<_> = b.children.iter().map(|c| (c, [f32::INFINITY; 2])).collect();
            while let Some((child, mut limit)) = children.pop() {
                let rect = child.dimensions.border_box();
                let border = ends(rect);
                let edge = ends(child.dimensions.margin_box());
                if rect.width > 0.
                    && rect.height > 0.
                    && (0..2).all(|i| limit[i].is_finite() || border[i] > starts[i])
                {
                    for i in 0..2 {
                        axes[i] |= edge[i].min(limit[i]) > ends(port)[i] + 0.01;
                    }
                }
                if axes == [true; 2] {
                    break;
                }
                if child.style.has_overflow_clip() {
                    let clip = ends(child.overflow_clip_geometry().0);
                    for (i, clipped) in child.style.overflow_clip_axes().into_iter().enumerate() {
                        if clipped {
                            limit[i] = limit[i].min(clip[i]);
                        }
                    }
                }
                if (0..2).any(|i| !axes[i] && limit[i] > ends(port)[i] + 0.01) {
                    children.extend(child.children.iter().map(|c| (c, limit)));
                }
            }
            if cs.scrollbar_tracks(axes) != cs.scrollbar_tracks(b.style.auto_scrollbar) {
                auto.insert(id, axes);
                changed = true;
            }
        }
        if !changed {
            break;
        }
        drop(root);
        root = layout(&columns, &auto);
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A stub measurer: each char is `0.6 * px` wide; line height is `1.3 * px`.
    struct Stub;
    impl TextMeasurer for Stub {
        fn text_width(&self, text: &str, px: f32, _weight: f32, _family: Option<&str>) -> f32 {
            text.chars().count() as f32 * px * 0.6
        }
        fn line_height(&self, px: f32, _family: Option<&str>) -> f32 {
            px * 1.3
        }
    }

    /// Build a styled document: returns the doc plus the computed-style map. `setup` populates
    /// the DOM and returns nothing; styles are supplied directly per node id.
    fn block_style(display_block: bool) -> style::ComputedStyle {
        style::ComputedStyle {
            display_block,
            ..Default::default()
        }
    }

    /// Find the first descendant box (DFS) matching `pred`.
    fn find_box<'a>(b: &'a LayoutBox, pred: &dyn Fn(&LayoutBox) -> bool) -> Option<&'a LayoutBox> {
        if pred(b) {
            return Some(b);
        }
        for c in &b.children {
            if let Some(f) = find_box(c, pred) {
                return Some(f);
            }
        }
        None
    }

    /// A floated block of explicit content size.
    fn floated(width: f32, height: f32, side: style::Float) -> style::ComputedStyle {
        style::ComputedStyle {
            display_block: true,
            float: side,
            width: Some(width),
            height: Some(height),
            ..Default::default()
        }
    }

    /// A floated block whose width is a percentage of its containing block.
    fn floated_pct(pct: f32, height: f32, side: style::Float) -> style::ComputedStyle {
        style::ComputedStyle {
            display_block: true,
            float: side,
            width_pct: Some(pct),
            height: Some(height),
            ..Default::default()
        }
    }

    /// An inline-block of explicit content size.
    fn inline_block(width: f32, height: f32) -> style::ComputedStyle {
        style::ComputedStyle {
            display: style::Display::InlineBlock,
            width: Some(width),
            height: Some(height),
            ..Default::default()
        }
    }

    /// The border-box rect of the box whose node id is `n`.
    fn rect_of(root: &LayoutBox, n: dom::NodeId) -> Rect {
        find_box(root, &|b| b.node == Some(n))
            .unwrap_or_else(|| panic!("box for node {n:?} not found"))
            .dimensions
            .border_box()
    }

    fn count_boxes(b: &LayoutBox, pred: &dyn Fn(&LayoutBox) -> bool) -> usize {
        let mut n = if pred(b) { 1 } else { 0 };
        for c in &b.children {
            n += count_boxes(c, pred);
        }
        n
    }

    /// Collect every Text box (DFS) into a flat list.
    fn collect_text_box_list(b: &LayoutBox) -> Vec<&LayoutBox> {
        let mut v = Vec::new();
        fn go<'a>(b: &'a LayoutBox, v: &mut Vec<&'a LayoutBox>) {
            if matches!(b.content, BoxContent::Text(_)) {
                v.push(b);
            }
            for c in &b.children {
                go(c, v);
            }
        }
        go(b, &mut v);
        v
    }

    #[test]
    fn bottom_aligned_text_increases_the_ascent_of_the_line() {
        let mut doc = dom::Document::new();
        let div = doc.append_element(doc.root(), "div");
        doc.append_child(div, dom::NodeData::Text("X".into()));
        let span = doc.append_element(div, "span");
        doc.append_child(span, dom::NodeData::Text("Y".into()));
        set_attr(&mut doc, div, "style", "font:10px/1 sans-serif");
        set_attr(
            &mut doc,
            span,
            "style",
            "font:30px/1 sans-serif;vertical-align:bottom",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        assert_eq!(
            runs[0].dimensions.content.y - runs[1].dimensions.content.y,
            20.
        );
    }

    #[test]
    fn first_line_bottom_aligns_text_alongside_taller_top_aligned_spans() {
        let mut doc = dom::Document::new();
        let div = doc.append_element(doc.root(), "div");
        doc.append_child(div, dom::NodeData::Text("X".into()));
        let span = doc.append_element(div, "span");
        doc.append_child(span, dom::NodeData::Text("p".into()));
        let mut normal = block_style(true);
        normal.font_size = 20.;
        normal.line_height = Some(20.);
        normal.first_line_color = Some(style::Rgba {
            r: 0,
            g: 128,
            b: 0,
            a: 255,
        });
        normal.first_line_align = style::VerticalAlign::Bottom;
        let mut tall = block_style(false);
        tall.font_size = 100.;
        tall.line_height = Some(100.);
        tall.vertical_align = style::VerticalAlign::Top;
        let styles = HashMap::from([(div, normal), (span, tall)]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].dimensions.content.height, 20.);
        assert_eq!(
            runs[0].dimensions.content.y - runs[1].dimensions.content.y,
            80.
        );
    }

    #[test]
    fn floats_inherit_from_the_opening_inline_but_not_directly_from_first_line() {
        for (nested, explicit, expected) in [
            (false, false, (255, 0, 0)),
            (true, false, (0, 128, 0)),
            (true, true, (0, 0, 255)),
        ] {
            let mut doc = dom::Document::new();
            let block = doc.append_element(doc.root(), "div");
            let parent = if nested {
                doc.append_element(block, "span")
            } else {
                block
            };
            let float = doc.append_element(parent, "b");
            doc.append_child(float, dom::NodeData::Text("word".into()));
            set_attr(&mut doc, block, "style", "color:red");
            set_attr(
                &mut doc,
                float,
                "style",
                if explicit {
                    "float:left;color:blue"
                } else {
                    "float:left"
                },
            );
            let mut styles = style::cascade(&doc, &[]);
            styles.get_mut(&block).unwrap().first_line_color = Some(style::Rgba {
                r: 0,
                g: 128,
                b: 0,
                a: 255,
            });
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(collect_text_box_list(&tree)[0].style.color, expected);
        }
    }

    #[test]
    fn only_the_first_wrapped_line_uses_the_pseudo_foreground() {
        let mut doc = dom::Document::new();
        let div = doc.append_element(doc.root(), "div");
        doc.append_child(div, dom::NodeData::Text("aaaa bbbb cccc".into()));
        let mut normal = block_style(true);
        normal.color = (255, 0, 0);
        normal.width = Some(45.);
        normal.first_line_color = Some(style::Rgba {
            r: 0,
            g: 128,
            b: 0,
            a: 255,
        });
        normal.first_line_background = Some(style::Rgba {
            r: 0,
            g: 0,
            b: 255,
            a: 255,
        });
        let styles = HashMap::from([(div, normal)]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        assert!(runs.len() > 1);
        assert_eq!(runs[0].style.background_color, Some((0, 0, 255)));
        assert!(runs[1..].iter().all(|b| b.style.background_color.is_none()));
        assert_eq!(runs[0].style.color, (0, 128, 0));
        assert!(runs[1..].iter().all(|b| b.style.color == (255, 0, 0)));
    }

    #[test]
    fn first_letter_keeps_distinct_paint_runs_after_line_layout() {
        let mut doc = dom::Document::new();
        let div = doc.append_element(doc.root(), "div");
        let node = doc.append_child(div, dom::NodeData::Text(")T)est".into()));
        let mut normal = block_style(true);
        normal.color = (0, 0, 255);
        normal.font_size = 16.;
        normal.first_letter = Some(Box::new(style::ComputedStyle {
            color: (0, 128, 0),
            font_size: 36.,
            ..Default::default()
        }));
        let styles = HashMap::from([(div, normal)]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].content, BoxContent::Text(")T)".into()));
        assert_eq!(runs[0].style.color, (0, 128, 0));
        assert_eq!(runs[0].style.font_size, 36.);
        assert_eq!(runs[1].content, BoxContent::Text("est".into()));
        assert_eq!(runs[1].style.color, (0, 0, 255));
        assert_eq!(runs[1].style.font_size, 16.);
        assert!(runs.iter().all(|b| b.node == Some(node)));
    }

    #[test]
    fn row_locked_placement_reserves_spans_before_auto_in_both_orders() {
        for reverse in [false, true] {
            for (row, span, explicit_col, fixed_row_offset, expected_x, expected_auto_y) in [
                (3, 1, 2, 0, 0.0, 0.0),
                (1, 2, 2, 0, 200.0, 0.0),
                (1, 2, 2, 1, 200.0, 0.0),
                (1, 1, 1, 0, 100.0, 20.0),
            ] {
                let mut doc = dom::Document::new();
                let root = doc.root();
                let g = doc.append_element(root, "div");
                let first = doc.append_element(g, "div");
                let second = doc.append_element(g, "div");
                let fixed = doc.append_element(g, "div");
                let (locked, auto) = if reverse {
                    (second, first)
                } else {
                    (first, second)
                };
                let mut styles = HashMap::new();
                let cols = if explicit_col == 1 { 1 } else { 3 };
                styles.insert(
                    g,
                    style::ComputedStyle {
                        display: style::Display::Grid,
                        display_block: true,
                        width: Some(500.0),
                        grid_template_columns: vec![style::TrackSize::Px(100.0); cols],
                        grid_template_rows: vec![style::TrackSize::Px(20.0); 4],
                        ..Default::default()
                    },
                );
                let line = |n| {
                    Some(style::GridPlacement {
                        start: Some(n),
                        start_span: None,
                        end: style::GridEnd::Auto,
                    })
                };
                styles.insert(
                    fixed,
                    style::ComputedStyle {
                        grid_row: line(row + fixed_row_offset),
                        grid_column: line(explicit_col),
                        ..block_style(true)
                    },
                );
                styles.insert(
                    locked,
                    style::ComputedStyle {
                        grid_row: Some(style::GridPlacement {
                            start: Some(row),
                            start_span: None,
                            end: style::GridEnd::Span(2),
                        }),
                        grid_column: Some(style::GridPlacement {
                            start: None,
                            start_span: None,
                            end: style::GridEnd::Span(span),
                        }),
                        ..block_style(true)
                    },
                );
                styles.insert(auto, block_style(true));
                let tree =
                    layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
                let gr = rect_of(&tree, g);
                let lr = rect_of(&tree, locked);
                let ar = rect_of(&tree, auto);
                assert_eq!(lr.x - gr.x, expected_x, "row={row} span={span}");
                assert_eq!(lr.y - gr.y, (row - 1) as f32 * 20.0);
                assert_eq!(ar.x - gr.x, 0.0);
                assert_eq!(ar.y - gr.y, expected_auto_y);
                assert!(lr.width > 0.0);
            }
        }
    }

    #[test]
    fn grid_area_auto_span_covers_two_rows_three_columns() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let g = doc.append_element(root, "div");
        let a = doc.append_element(g, "div");
        let b = doc.append_element(g, "div");
        let mut styles = HashMap::new();
        styles.insert(
            g,
            style::ComputedStyle {
                display: style::Display::Grid,
                display_block: true,
                width: Some(300.0),
                grid_template_columns: vec![style::TrackSize::Px(100.0); 3],
                grid_template_rows: vec![style::TrackSize::Px(20.0); 3],
                ..Default::default()
            },
        );
        styles.insert(
            a,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                grid_row: Some(style::GridPlacement {
                    start: None,
                    start_span: Some(2),
                    end: style::GridEnd::Auto,
                }),
                grid_column: Some(style::GridPlacement {
                    start: None,
                    start_span: Some(3),
                    end: style::GridEnd::Auto,
                }),
                ..Default::default()
            },
        );
        styles.insert(b, block_style(true));
        let tree = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let ar = rect_of(&tree, a);
        let br = rect_of(&tree, b);
        assert_eq!(ar.width, 300.0);
        assert_eq!(ar.height, 40.0);
        assert_eq!(br.y - ar.y, 40.0);
    }
    #[test]
    fn text_runs_only_keep_flattened_inline_effects() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        doc.append_child(body, dom::NodeData::Text("body".into()));
        let span = doc.append_element(body, "span");
        doc.append_child(span, dom::NodeData::Text("span".into()));
        let mut styles = HashMap::new();
        for (id, block) in [(body, true), (span, false)] {
            let mut cs = block_style(block);
            cs.background_color = Some((20, 30, 40));
            cs.border_radius = 5.;
            cs.opacity = 0.5;
            styles.insert(id, cs);
        }
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&root);
        assert_eq!(runs.len(), 2);
        assert!(runs[0].style.background_color.is_none());
        assert!(runs[0].style.extras.is_none());
        assert_eq!(runs[0].style.opacity, 1.);
        assert_eq!(runs[1].style.background_color, Some((20, 30, 40)));
        assert_eq!(runs[1].style.opacity, 0.5);
    }

    #[test]
    fn single_line_paragraphs_keep_one_slot_per_run() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        let mut styles = HashMap::from([(body, block_style(true))]);
        for _ in 0..128 {
            let p = doc.append_element(body, "p");
            styles.insert(p, block_style(true));
            doc.append_child(p, dom::NodeData::Text("one line".into()));
        }
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let paragraphs = &root.children[0].children;
        assert_eq!(paragraphs.len(), 128);
        for p in paragraphs {
            assert_eq!(p.children.len(), 1);
            assert_eq!(p.children.capacity(), 1);
            assert!(matches!(&p.children[0].content, BoxContent::Text(t) if t == "one line"));
        }
    }

    #[test]
    fn wrapped_runs_preserve_source_style_and_only_interior_spaces() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        let node = doc.append_child(body, dom::NodeData::Text("aa bb cc dd ee ff".into()));
        let mut cs = block_style(true);
        cs.color = (12, 34, 56);
        let styles = HashMap::from([(body, cs)]);
        let root = layout_document(&doc, &styles, 50., 600., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&root);
        assert_eq!(runs.len(), 3);
        for (run, expected) in runs.iter().zip(["aa bb", "cc dd", "ee ff"]) {
            assert!(matches!(&run.content, BoxContent::Text(text) if text == expected));
            assert_eq!(run.node, Some(node));
            assert_eq!(run.style.color, (12, 34, 56));
        }
    }

    #[test]
    fn br_splits_text_onto_two_lines() {
        // body > p > "first" <br> "second"
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let p = doc.append_element(body, "p");
        doc.append_child(p, dom::NodeData::Text("first".into()));
        let br = doc.append_element(p, "br");
        doc.append_child(p, dom::NodeData::Text("second".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(p, block_style(true));
        // <br> is inline; the build path special-cases the tag, so any style works.
        styles.insert(br, style::ComputedStyle::default());

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let texts = collect_text_box_list(&root_box);
        let first = texts
            .iter()
            .find(|b| matches!(&b.content, BoxContent::Text(t) if t == "first"))
            .unwrap();
        let second = texts
            .iter()
            .find(|b| matches!(&b.content, BoxContent::Text(t) if t == "second"))
            .unwrap();
        // The <br> forces "second" onto the next line: strictly greater y.
        assert!(
            second.dimensions.content.y > first.dimensions.content.y,
            "second.y={} should be below first.y={}",
            second.dimensions.content.y,
            first.dimensions.content.y
        );
        // And both start at the same x (left edge), confirming it's a line break, not a wrap mid-line.
        assert_eq!(first.dimensions.content.x, second.dimensions.content.x);
    }

    #[test]
    fn calc_width_uses_the_containing_block_before_box_sizing() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let row = doc.append_element(parent, "div");
        let column = doc.append_element(row, "div");
        let overlay = doc.append_element(parent, "div");
        let reset = doc.append_element(parent, "div");
        set_attr(&mut doc, parent, "style", "position:relative;width:50%");
        set_attr(
            &mut doc,
            row,
            "style",
            "display:flex;box-sizing:border-box;width:calc(100% + 15px);padding-left:15px",
        );
        set_attr(&mut doc, column, "style", "flex:0 0 50%;height:10px");
        set_attr(
            &mut doc,
            overlay,
            "style",
            "position:absolute;right:0;width:calc(50% - 1em);font-size:10px",
        );
        set_attr(
            &mut doc,
            reset,
            "style",
            "width:calc(100% + 30px);width:50%",
        );
        let styles = style::cascade(&doc, &[]);
        for width in [800., 640.] {
            let tree = layout_document(&doc, &styles, width, 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, row).width, width / 2. + 15.);
            assert_eq!(rect_of(&tree, column).width, width / 4.);
            assert_eq!(rect_of(&tree, overlay).width, width / 4. - 10.);
            assert_eq!(rect_of(&tree, reset).width, width / 4.);
        }
    }

    #[test]
    fn balanced_text_keeps_line_count_and_centers_in_the_full_width() {
        for (wrap, widths) in [
            ("text-wrap:wrap", [84., 24.]),
            ("text-wrap:balance", [54., 54.]),
            ("text-wrap-style:balance", [54., 54.]),
        ] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "section");
            set_attr(
                &mut doc,
                parent,
                "style",
                &format!("width:84px;text-align:center;{wrap}"),
            );
            let block = doc.append_element(parent, "div");
            set_attr(&mut doc, block, "style", "font-size:10px;line-height:12px");
            doc.append_child(block, dom::NodeData::Text("aaaa aaaa aaaa aaaa".into()));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 200., 100., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, block).height, 24., "{wrap}");
            let runs = collect_text_box_list(&tree);
            assert_eq!(runs.len(), 2);
            for (run, width) in runs.iter().zip(widths) {
                let r = run.dimensions.content;
                assert!((r.width - width).abs() < 0.001, "{wrap}");
                assert!((r.x - (84. - width) / 2.).abs() < 0.001, "{wrap}");
            }
        }
    }

    #[test]
    fn text_wrap_mode_controls_inherited_line_breaks() {
        for (mode, height) in [("nowrap", 12.), ("wrap", 24.)] {
            let mut doc = dom::Document::new();
            let label = doc.append_element(doc.root(), "div");
            let css = format!(
                "width:32px;font-size:10px;line-height:12px;white-space-collapse:collapse;\
                 text-wrap-mode:{mode};overflow:hidden;text-overflow:ellipsis"
            );
            set_attr(&mut doc, label, "style", &css);
            let span = doc.append_element(label, "span");
            doc.append_child(span, dom::NodeData::Text("Game   name".into()));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 200., 100., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, label).height, height);
        }
    }

    #[test]
    fn adjacent_nowrap_citations_move_with_the_last_word() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            row,
            "style",
            "width:72px;font-size:10px;line-height:12px",
        );
        doc.append_child(row, dom::NodeData::Text("first word.".into()));
        for citation in ["1", "2"] {
            let marker = doc.append_element(row, "span");
            set_attr(&mut doc, marker, "style", "white-space:nowrap");
            for part in ["[", citation, "]"] {
                let span = doc.append_element(marker, "span");
                doc.append_child(span, dom::NodeData::Text(part.into()));
            }
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 200., 100., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        assert_eq!(runs.len(), 8);
        assert_eq!(runs[1].dimensions.content.x, 0.);
        assert_eq!(runs[1].dimensions.content.y, 12.);
        assert_eq!(runs[7].dimensions.content.x, 60.);
    }

    #[test]
    fn wrapping_parent_moves_a_whole_nowrap_label_across_nested_styles() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            row,
            "style",
            "width:60px;font-size:10px;line-height:12px",
        );
        for name in ["one", "two", "six"] {
            let span = doc.append_element(row, "span");
            set_attr(&mut doc, span, "style", "white-space:nowrap");
            doc.append_child(span, dom::NodeData::Text(name.into()));
            let code = doc.append_element(span, "span");
            doc.append_child(code, dom::NodeData::Text(" abc".into()));
            doc.append_child(row, dom::NodeData::Text("\n".into()));
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 200., 100., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        let top = runs[0].dimensions.content.y;
        assert_eq!(runs.len(), 6);
        for (i, run) in runs.iter().enumerate() {
            assert_eq!(run.dimensions.content.y, top + (i / 2) as f32 * 12.);
        }
    }

    #[test]
    fn nowrap_collapses_spaces_and_only_breaks_at_br() {
        let mut doc = dom::Document::new();
        let label = doc.append_element(doc.root(), "div");
        doc.append_child(label, dom::NodeData::Text("More   options".into()));
        let span = doc.append_element(label, "span");
        doc.append_child(span, dom::NodeData::Text("today".into()));
        doc.append_element(label, "br");
        doc.append_child(label, dom::NodeData::Text("Next".into()));
        set_attr(
            &mut doc,
            label,
            "style",
            "width:30px;white-space:nowrap;font-size:10px;line-height:12px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 200., 100., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        assert_eq!(tb_text(runs[0]), "More options");
        assert!(runs[0].dimensions.content.width > 30.);
        assert_eq!(runs[1].dimensions.content.y, runs[0].dimensions.content.y);
        assert_eq!(
            runs[2].dimensions.content.y,
            runs[0].dimensions.content.y + 12.
        );
    }

    #[test]
    fn break_spaces_preserves_spaces_on_both_sides_of_the_line_break() {
        // The stub measures each glyph at 6px, leaving four per line.
        for (mode, text, expected) in [
            ("break-spaces", " XX  XX", [" XX ", " XX"]),
            ("break-spaces", "XX     ", ["XX  ", "   "]),
            ("break-spaces", "XXXX XX", ["XXXX ", "XX"]),
            ("pre-wrap", " XX  XX", [" XX  ", "XX"]),
        ] {
            let mut doc = dom::Document::new();
            let div = doc.append_element(doc.root(), "div");
            doc.append_child(div, dom::NodeData::Text(text.into()));
            set_attr(
                &mut doc,
                div,
                "style",
                &format!("white-space:{mode};font-size:10px;line-height:12px;width:24px"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
            let runs = collect_text_box_list(&tree);
            assert_eq!(runs.len(), 2, "{mode}: {text:?}");
            for (run, want) in runs.iter().zip(expected) {
                assert_eq!(tb_text(run), want);
                assert!((run.dimensions.content.width - want.len() as f32 * 6.).abs() < 0.001);
            }
            assert_eq!(
                runs[1].dimensions.content.y - runs[0].dimensions.content.y,
                12.
            );
        }
    }

    #[test]
    fn break_spaces_intrinsic_width_includes_each_preserved_space_once() {
        let mut parent = LayoutBox::new(BoxContent::Block, PaintStyle::default(), None);
        let style = PaintStyle {
            font_size: 10.,
            white_space: style::WhiteSpace::BreakSpaces,
            ..Default::default()
        };
        parent.children.push(LayoutBox::new(
            BoxContent::Text("XX   X ".into()),
            style,
            None,
        ));
        let styles = HashMap::new();
        assert_eq!(intrinsic_width(&parent, &styles, &Stub), 42.);
        assert_eq!(table::cell_min_content_width(&parent, &styles, &Stub), 18.);
    }

    #[test]
    fn pre_wrap_breaks_after_preserved_spaces_across_spans() {
        let mut doc = dom::Document::new();
        let pre = doc.append_element(doc.root(), "pre");
        let span = doc.append_element(pre, "span");
        doc.append_child(span, dom::NodeData::Text("curl".into()));
        doc.append_child(pre, dom::NodeData::Text("  abc def".into()));
        for (mode, lines) in [("pre-wrap", 2), ("pre", 1)] {
            set_attr(
                &mut doc,
                pre,
                "style",
                &format!("white-space:{mode};font-size:10px;line-height:12px;width:55px"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
            let runs = collect_text_box_list(&tree);
            assert_eq!(
                runs.iter().map(|b| tb_text(b)).collect::<String>(),
                "curl  abc def"
            );
            assert_eq!(
                runs.last().unwrap().dimensions.content.y - runs[0].dimensions.content.y,
                12. * (lines - 1) as f32
            );
            if mode == "pre-wrap" {
                assert_eq!(tb_text(runs.last().unwrap()), "def");
            }
        }
    }

    #[test]
    fn preserved_tab_uses_the_line_origin_across_inline_boundaries() {
        let mut doc = dom::Document::new();
        let pre = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, pre, "style", "white-space:pre;font-size:10px");
        let span = doc.append_element(pre, "span");
        doc.append_child(span, dom::NodeData::Text("XX".into()));
        doc.append_child(pre, dom::NodeData::Text("\tYY".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        let first = runs[0].dimensions.content;
        let last = runs.last().unwrap().dimensions.content;
        assert_eq!(last.x - first.x, first.width * 4.);
    }

    #[test]
    fn tab_stops_use_the_block_grid_for_shrink_to_fit_and_inline_spacing() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let pre = doc.append_element(root, "span");
        set_attr(
            &mut doc,
            pre,
            "style",
            "display:inline-block;white-space:pre;font-size:10px;tab-size:4",
        );
        let span = doc.append_element(pre, "span");
        set_attr(&mut doc, span, "style", "word-spacing:10px");
        doc.append_child(span, dom::NodeData::Text("a\tb".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        assert_eq!(rect_of(&tree, pre).width, 30.);
        assert_eq!(
            runs.last().unwrap().dimensions.content.x - runs[0].dimensions.content.x,
            24.
        );
    }

    #[test]
    fn preservation_does_not_extend_to_a_following_normal_separator() {
        for mode in ["pre", "pre-wrap"] {
            let mut doc = dom::Document::new();
            let div = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, div, "style", "font-size:10px");
            doc.append_child(div, dom::NodeData::Text("X ".into()));
            let span = doc.append_element(div, "span");
            set_attr(&mut doc, span, "style", &format!("white-space:{mode}"));
            doc.append_child(span, dom::NodeData::Text(" X".into()));
            doc.append_child(div, dom::NodeData::Text("\n  ".into()));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
            let runs = collect_text_box_list(&tree);
            let first = runs[0].dimensions.content;
            let last = runs.last().unwrap().dimensions.content;
            assert_eq!(last.x + last.width - first.x, first.width * 4.);
        }
    }

    #[test]
    fn plaintext_lines_follow_each_paragraph_across_an_intervening_block() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            parent,
            "style",
            "unicode-bidi:plaintext;width:200px;font-size:20px",
        );
        doc.append_child(parent, dom::NodeData::Text("abc".into()));
        doc.append_element(parent, "div");
        doc.append_child(parent, dom::NodeData::Text("אבג".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].dimensions.content.x, 0.);
        let last = runs[1].dimensions.content;
        assert_eq!(last.x + last.width, 200.);
    }

    #[test]
    fn preserved_paragraph_breaks_reset_bidi_but_line_separators_do_not() {
        for (separator, expected) in [('\n', "א+"), ('\u{2029}', "א+"), ('\u{2028}', "+א")] {
            let mut doc = dom::Document::new();
            let pre = doc.append_element(doc.root(), "pre");
            doc.append_child(pre, dom::NodeData::Text(format!("א+{separator}ב")));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
            let runs = collect_text_box_list(&tree);
            assert_eq!(tb_text(runs[0]), expected);
            assert!(runs.last().unwrap().dimensions.content.y > runs[0].dimensions.content.y);
        }
    }

    #[test]
    fn out_of_flow_children_do_not_split_words_or_nowrap_runs() {
        for (mode, position, prefix, suffix) in [
            ("normal", "float:right", "abc", "def"),
            ("normal", "position:absolute;right:0;top:0", "abc", "def"),
            ("nowrap", "float:right", "abc ", "def"),
        ] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                root,
                "style",
                "position:relative;width:30px;font-size:10px",
            );
            let span = doc.append_element(root, "span");
            set_attr(&mut doc, span, "style", &format!("white-space:{mode}"));
            let left = doc.append_child(span, dom::NodeData::Text(prefix.into()));
            let intervening = doc.append_element(span, "div");
            set_attr(
                &mut doc,
                intervening,
                "style",
                &format!("{position};width:18px;height:10px"),
            );
            let right = doc.append_child(span, dom::NodeData::Text(suffix.into()));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
            let first = rect_of(&tree, left);
            let last = rect_of(&tree, right);
            assert_eq!(first.y, last.y, "{mode} {position}");
            assert_eq!(last.x - first.x, 6. * prefix.len() as f32);
            if position == "float:right" {
                assert!(rect_of(&tree, intervening).y >= first.y + first.height);
            }
        }
    }

    #[test]
    fn normal_text_inside_pre_wraps_at_a_collapsed_separator() {
        let mut doc = dom::Document::new();
        let pre = doc.append_element(doc.root(), "pre");
        set_attr(&mut doc, pre, "style", "font-size:10px;width:18px");
        let a = doc.append_child(pre, dom::NodeData::Text("abc".into()));
        let span = doc.append_element(pre, "span");
        set_attr(&mut doc, span, "style", "white-space:normal");
        let d = doc.append_child(span, dom::NodeData::Text("d ".into()));
        let e = doc.append_child(pre, dom::NodeData::Text("e".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, a).y, rect_of(&tree, d).y);
        assert!(rect_of(&tree, e).y > rect_of(&tree, d).y);
    }

    #[test]
    fn nested_nowrap_suffix_stays_with_the_word_before_a_normal_break() {
        let mut doc = dom::Document::new();
        let pre = doc.append_element(doc.root(), "pre");
        set_attr(&mut doc, pre, "style", "font-size:10px;width:18px");
        let a = doc.append_child(pre, dom::NodeData::Text("abc".into()));
        let span = doc.append_element(pre, "span");
        set_attr(&mut doc, span, "style", "white-space:normal");
        doc.append_child(span, dom::NodeData::Text("d".into()));
        let nowrap = doc.append_element(span, "span");
        set_attr(&mut doc, nowrap, "style", "white-space:nowrap");
        let suffix = doc.append_child(nowrap, dom::NodeData::Text("e f ".into()));
        doc.append_child(span, dom::NodeData::Text(" ".into()));
        let g = doc.append_child(pre, dom::NodeData::Text("g".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, a).y, rect_of(&tree, suffix).y);
        assert!(rect_of(&tree, g).y > rect_of(&tree, suffix).y);
    }

    #[test]
    fn pre_preserves_spaces_and_newline() {
        // body > pre  with text "a   b\nc": 3 spaces preserved, newline → two lines.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let pre = doc.append_element(body, "pre");
        doc.append_child(pre, dom::NodeData::Text("a   b\nc".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            pre,
            style::ComputedStyle {
                display_block: true,
                white_space: style::WhiteSpace::Pre,
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let texts = collect_text_box_list(&root_box);
        // Two runs: "a   b" (line 1) and "c" (line 2).
        let l1 = texts
            .iter()
            .find(|b| matches!(&b.content, BoxContent::Text(t) if t == "a   b"))
            .expect("first pre line preserved with 3 spaces");
        let l2 = texts
            .iter()
            .find(|b| matches!(&b.content, BoxContent::Text(t) if t == "c"))
            .expect("second pre line after the newline");
        // The newline put them on different lines.
        assert!(
            l2.dimensions.content.y > l1.dimensions.content.y,
            "newline should drop 'c' to a new line"
        );
        // The first run's width reflects the preserved spaces: "a   b" = 5 chars at 0.6*16.
        let expected = Stub.text_width("a   b", 16.0, 400., None);
        assert!(
            (l1.dimensions.content.width - expected).abs() < 0.01,
            "width {} != {}",
            l1.dimensions.content.width,
            expected
        );
    }

    #[test]
    fn outside_markers_stay_at_the_border_edge_before_indented_content() {
        let locations = [
            "",
            "padding-left:50px;border-left:10px solid",
            "text-indent:60px",
        ]
        .map(|css| {
            let mut doc = dom::Document::new();
            let item = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("display:list-item;margin-left:80px;{css}"),
            );
            doc.append_child(item, dom::NodeData::Text("text".into()));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            find_box(&tree, &|b| matches!(b.content, BoxContent::Marker(_)))
                .unwrap()
                .dimensions
                .content
                .x
        });
        assert_eq!(locations, [locations[0]; 3]);
    }

    #[test]
    fn geometric_markers_follow_ascent_instead_of_glyph_width() {
        struct Metrics;
        impl TextMeasurer for Metrics {
            fn text_width(&self, _: &str, _: f32, _: f32, _: Option<&str>) -> f32 {
                50.
            }
            fn line_height(&self, _: f32, _: Option<&str>) -> f32 {
                40.
            }
            fn font_extents(&self, _: f32, _: Option<&str>) -> Option<(f32, f32)> {
                Some((15., 4.))
            }
        }
        for marker in ["•", "◦", "▪"] {
            let mut item = LayoutBox::new(BoxContent::Block, Default::default(), None);
            let bullet =
                LayoutBox::new(BoxContent::Marker(marker.into()), Default::default(), None);
            block::place_marker(&mut item, Box::new(bullet), 90., 0., &Metrics);
            let rect = item.children[0].dimensions.content;
            assert_eq!(
                (rect.x, rect.y, rect.width, rect.height),
                (73., 17., 5., 5.)
            );
        }
    }

    #[test]
    fn ul_generates_bullet_markers_and_ol_numbers() {
        // The ol contains a suppressed li and a div styled as a list item.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let ul = doc.append_element(body, "ul");
        let li1 = doc.append_element(ul, "li");
        doc.append_child(li1, dom::NodeData::Text("one".into()));
        let li2 = doc.append_element(ul, "li");
        doc.append_child(li2, dom::NodeData::Text("two".into()));
        let ol = doc.append_element(body, "ol");
        let oli1 = doc.append_element(ol, "li");
        doc.append_child(oli1, dom::NodeData::Text("x".into()));
        let suppressed = doc.append_element(ol, "li");
        let oli2 = doc.append_element(ol, "div");
        doc.append_child(oli2, dom::NodeData::Text("y".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        // ul: disc markers; padding-left 40 like the UA sheet.
        let mut ul_s = block_style(true);
        ul_s.list_style_type = style::ListStyleType::Disc;
        ul_s.padding = style::Edges {
            left: 40.0,
            ..Default::default()
        };
        styles.insert(ul, ul_s);
        // ol: decimal markers (li inherit list_style_type).
        let mut ol_s = block_style(true);
        ol_s.list_style_type = style::ListStyleType::Decimal;
        ol_s.padding = style::Edges {
            left: 40.0,
            ..Default::default()
        };
        styles.insert(ol, ol_s);
        styles.insert(suppressed, block_style(true));
        for (id, lst) in [
            (li1, style::ListStyleType::Disc),
            (li2, style::ListStyleType::Disc),
            (oli1, style::ListStyleType::Decimal),
            (oli2, style::ListStyleType::Decimal),
        ] {
            let mut s = block_style(true);
            s.display_detail = Some("list-item");
            s.list_style_type = lst;
            styles.insert(id, s);
        }

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        // Collect markers.
        fn markers(b: &LayoutBox, out: &mut Vec<String>) {
            if let BoxContent::Marker(s) = &b.content {
                out.push(s.to_string());
            }
            for c in &b.children {
                markers(c, out);
            }
        }
        let mut ms = Vec::new();
        markers(&root_box, &mut ms);
        let rects = node_rects(&root_box, &doc, &styles);
        for id in [li1, li2, oli1, oli2] {
            let item = find_box(&root_box, &|b| {
                b.node == Some(id) && matches!(b.content, BoxContent::Block)
            })
            .unwrap();
            let border = item.dimensions.border_box();
            assert_eq!(rects[&id.0].x, border.x);
            assert_eq!(rects[&id.0].width, border.width);
        }
        // Two bullets (•) for the ul, then "1." and "2." for the ol.
        assert!(
            ms.iter().filter(|m| *m == "\u{2022}").count() == 2,
            "expected two disc bullets, got {ms:?}"
        );
        assert!(
            ms.len() == 4 && ms.contains(&"1.".to_string()) && ms.contains(&"2.".to_string()),
            "expected 1. and 2. ol markers, got {ms:?}"
        );
        // The first ul li's marker sits to the LEFT of the li content (in the 40px padding).
        let li1_box = find_box(&root_box, &|x| {
            x.node == Some(li1) && matches!(x.content, BoxContent::Block)
        })
        .unwrap();
        let marker_box = find_box(&root_box, &|x| {
            matches!(x.content, BoxContent::Marker(_)) && x.node == Some(li1)
        })
        .unwrap();
        assert!(
            marker_box.dimensions.content.x < li1_box.dimensions.content.x,
            "marker should be left of li content"
        );
    }

    #[test]
    fn inline_block_with_block_children_stays_beside_icon_button() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        let field = doc.append_element(body, "div");
        let label = doc.append_element(field, "label");
        let button = doc.append_element(body, "button");
        let icon = doc.append_element(button, "i");
        doc.append_child(icon, dom::NodeData::Text("Search".into()));
        let styles = HashMap::from([
            (body, block_style(true)),
            (field, inline_block(394., 44.)),
            (label, block_style(true)),
            (
                button,
                style::ComputedStyle {
                    display: style::Display::InlineBlock,
                    padding: style::Edges::all(8.),
                    box_sizing: style::BoxSizing::BorderBox,
                    min_height: Some(style::SizeConstraint::Px(44.)),
                    ..Default::default()
                },
            ),
            (icon, inline_block(22., 22.)),
        ]);
        let root = layout_document(&doc, &styles, 450., 600., &Stub, &HashMap::new(), None);
        let rect = rect_of(&root, button);
        assert_eq!((rect.x, rect.y), (394., 0.));
        assert_eq!((rect.width, rect.height), (38., 44.));
    }

    #[test]
    fn border_box_constraints_include_padding_on_both_axes() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        let styles = HashMap::from([(
            body,
            style::ComputedStyle {
                display_block: true,
                padding: style::Edges::all(5.),
                box_sizing: style::BoxSizing::BorderBox,
                min_width: Some(style::SizeConstraint::Px(80.)),
                max_height: Some(style::SizeConstraint::Px(60.)),
                width: Some(20.),
                height: Some(120.),
                ..Default::default()
            },
        )]);
        let root = layout_document(&doc, &styles, 450., 600., &Stub, &HashMap::new(), None);
        let rect = rect_of(&root, body);
        assert_eq!((rect.width, rect.height), (80., 60.));
    }
    #[test]
    fn percentage_padding_uses_container_width_before_inline_shrink_to_fit() {
        for (display, rule, expected) in [
            ("inline-block", "padding:3%", (50., 40.)),
            ("block", "padding:1% 2% 3%;padding-left:5px", (35., 30.)),
            (
                "inline-block",
                "padding:5%;padding-inline:2px 1%;padding-bottom:0",
                (27., 35.),
            ),
        ] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, parent, "style", "width:500px");
            let item = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("display:{display};height:10px;{rule}"),
            );
            let inner = doc.append_element(item, "div");
            set_attr(&mut doc, inner, "style", "width:20px;height:10px");
            if display == "block" {
                set_attr(
                    &mut doc,
                    item,
                    "style",
                    &format!("width:20px;height:10px;{rule}"),
                );
            }
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let rect = rect_of(&root, item);
            assert_eq!((rect.width, rect.height), expected, "{rule}");
        }
    }

    #[test]
    fn inline_block_auto_margins_do_not_consume_line_space() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        let first = doc.append_element(body, "a");
        let second = doc.append_element(body, "a");
        let mut centered = inline_block(40., 20.);
        centered.margin_auto = [false, true, false, true];
        let mut mixed = inline_block(40., 20.);
        mixed.margin_auto[1] = true;
        mixed.margin.left = 5.;
        let styles = HashMap::from([
            (body, block_style(true)),
            (first, centered),
            (second, mixed),
        ]);
        let root = layout_document(&doc, &styles, 100., 100., &Stub, &HashMap::new(), None);
        for (node, x, left) in [(first, 0., 0.), (second, 45., 5.)] {
            let item = find_box(&root, &|b| b.node == Some(node)).unwrap();
            assert_eq!(
                (item.dimensions.content.x, item.dimensions.content.y),
                (x, 0.)
            );
            assert_eq!(item.used_margins, Some([0., 0., 0., left]));
        }
    }

    #[test]
    fn block_buttons_fit_their_contents_without_losing_width_constraints() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "width:300px");
        let mut button = |extra: &str| {
            let node = doc.append_element(parent, "button");
            set_attr(
                &mut doc,
                node,
                "style",
                &format!("display:block; font-size:10px; padding:0 4px; border:1px solid; {extra}"),
            );
            doc.append_child(node, dom::NodeData::Text("Close".into()));
            node
        };
        let centered = button("margin:0 auto");
        let full = button("width:100%");
        let minimum = button("min-width:70px");
        let capped = button("max-width:34px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let close = rect_of(&tree, centered);
        assert_eq!((close.width, close.x), (40., 130.));
        assert_eq!(rect_of(&tree, full).width, 300.);
        assert_eq!(rect_of(&tree, minimum).width, 70.);
        assert_eq!(rect_of(&tree, capped).width, 34.);

        set_attr(&mut doc, parent, "style", "width:25px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, centered).width, 40.);
        assert_eq!(rect_of(&tree, full).width, 25.);
    }

    #[test]
    fn generated_icon_stays_inside_an_absolute_button() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let button = doc.append_element(parent, "button");
        set_attr(
            &mut doc,
            button,
            "style",
            "position:absolute;top:5px;right:0;width:44px;height:32px;padding:6px 12px;box-sizing:border-box",
        );
        let mut styles = style::cascade(&doc, &[]);
        let mut icon = pseudo_style("Q");
        icon.display = style::Display::InlineBlock;
        styles.get_mut(&button).unwrap().before = Some(Box::new(icon));
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let bounds = rect_of(&tree, button);
        let glyph = collect_text_boxes(&tree)[0].dimensions.content;
        assert!(
            glyph.x >= bounds.x
                && glyph.x + glyph.width <= bounds.x + bounds.width
                && glyph.y >= bounds.y
                && glyph.y + glyph.height <= bounds.y + bounds.height,
            "{glyph:?} outside {bounds:?}"
        );
    }

    #[test]
    fn shrink_to_fit_includes_space_before_nested_atomic_icon() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let label = doc.append_element(parent, "span");
        set_attr(
            &mut doc,
            label,
            "style",
            "display:inline-block;font-size:10px",
        );
        doc.append_child(label, dom::NodeData::Text("Menu ".into()));
        let wrapper = doc.append_element(label, "i");
        let icon = doc.append_element(wrapper, "span");
        set_attr(
            &mut doc,
            icon,
            "style",
            "display:inline-block;width:12px;height:6px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let bounds = rect_of(&tree, label);
        assert_eq!(bounds.width, 42.);
        assert_eq!(rect_of(&tree, icon).x - bounds.x, 30.);
    }

    #[test]
    fn shrink_to_fit_counts_only_interior_spaces_between_atomic_inlines() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "font-size:10px");
        let heading = doc.append_element(parent, "span");
        set_attr(
            &mut doc,
            heading,
            "style",
            "display:inline-block;width:20px;height:10px",
        );
        doc.append_child(parent, dom::NodeData::Text("  ".into()));
        let list = doc.append_element(parent, "span");
        set_attr(&mut doc, list, "style", "display:inline-block");
        let mut tags = Vec::new();
        for _ in 0..2 {
            let item = doc.append_element(list, "span");
            set_attr(&mut doc, item, "style", "display:inline-block");
            let tag = doc.append_element(item, "a");
            set_attr(&mut doc, tag, "style", "border:1px solid;padding:0 2px");
            doc.append_child(tag, dom::NodeData::Text("ab".into()));
            doc.append_child(list, dom::NodeData::Text("  ".into()));
            tags.push(item);
        }
        // The following block forces an anonymous inline container.
        doc.append_element(parent, "div");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let bounds = rect_of(&tree, list);
        assert_eq!(bounds.x - rect_of(&tree, heading).x, 26.);
        assert_eq!(bounds.width, 42.); // two 18px tags and one 6px space
        assert_eq!(rect_of(&tree, tags[0]).y, rect_of(&tree, tags[1]).y);
    }

    #[test]
    fn collapsed_space_before_inline_block_is_measured_and_wraps() {
        for (text, width, expected_x) in [("a", 100., 12.), ("a   ", 100., 24.), ("a ", 33., 0.)] {
            let mut doc = dom::Document::new();
            let body = doc.append_element(doc.root(), "body");
            let span = doc.append_element(body, "span");
            doc.append_child(span, dom::NodeData::Text(text.into()));
            let link = doc.append_element(body, "a");
            let mut source = block_style(false);
            source.font_size = 20.;
            let styles = HashMap::from([
                (body, block_style(true)),
                (span, source),
                (link, inline_block(10., 10.)),
            ]);
            let root = layout_document(&doc, &styles, width, 100., &Stub, &HashMap::new(), None);
            let rect = find_box(&root, &|b| b.node == Some(link))
                .unwrap()
                .dimensions
                .content;
            assert_eq!(rect.x, expected_x, "{text:?} at {width}");
            // The 10px inline-block aligns its bottom to the text baseline
            // (16px), so a first-line box already has a positive y offset.
            if width == 33. {
                assert!(rect.y >= Stub.line_height(20., None));
            } else {
                assert_eq!(rect.y + rect.height, 16.);
            }
        }
    }

    #[test]
    fn underline_extends_across_a_surviving_space_before_an_atomic_inline() {
        for (width, expected) in [(50., "lazy "), (40., "lazy")] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, root, "style", "font-size:10px");
            let label = doc.append_element(root, "u");
            doc.append_child(label, dom::NodeData::Text("lazy ".into()));
            let atom = doc.append_element(root, "span");
            set_attr(&mut doc, atom, "style", "display:inline-block;width:12px");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, width, 100., &Stub, &HashMap::new(), None);
            let runs = collect_text_box_list(&tree);
            assert_eq!(tb_text(runs[0]), expected);
            assert!(runs[0].style.underline);
        }
    }

    #[test]
    fn min_content_charges_inline_margins_to_the_first_and_last_word() {
        for (side, expected) in [("left", 48.), ("right", 30.)] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            let atom = doc.append_element(root, "span");
            set_attr(
                &mut doc,
                atom,
                "style",
                "display:inline-block;width:min-content;font-size:10px",
            );
            let inner = doc.append_element(atom, "span");
            set_attr(&mut doc, inner, "style", &format!("margin-{side}:-12px"));
            if side == "left" {
                let start = doc.append_element(inner, "u");
                doc.append_child(start, dom::NodeData::Text("supercali-".into()));
                doc.append_child(inner, dom::NodeData::Text("frag-i-lis-tic".into()));
            } else {
                doc.append_child(
                    inner,
                    dom::NodeData::Text("su-per-cal-i-frag-i-lis-tic-ex-pi-a-li-".into()),
                );
                let end = doc.append_element(inner, "u");
                doc.append_child(end, dom::NodeData::Text("docious".into()));
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert!(
                (rect_of(&tree, atom).width - expected).abs() < 0.001,
                "{side}"
            );
        }
    }

    #[test]
    fn word_spacing_affects_collapsed_separators_and_line_breaks() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        doc.append_child(body, dom::NodeData::Text("a   b c".into()));
        let mut cs = block_style(true);
        cs.font_size = 20.;
        cs.word_spacing = 8.;
        let styles = HashMap::from([(body, cs)]);
        let root = layout_document(&doc, &styles, 64., 600., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&root);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].dimensions.content.width, 44.);
        assert_eq!(runs[1].dimensions.content.width, 12.);
    }

    #[test]
    fn space_between_styled_runs_uses_the_same_spacing_as_text() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        doc.append_child(body, dom::NodeData::Text("a b ".into()));
        let span = doc.append_element(body, "span");
        doc.append_child(span, dom::NodeData::Text("c".into()));
        let mut styles = HashMap::new();
        for (id, block) in [(body, true), (span, false)] {
            let mut cs = block_style(block);
            cs.font_size = 20.;
            cs.letter_spacing = -2.;
            styles.insert(id, cs);
        }
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&root);
        // Four characters before c, each with 12px advance and -2px spacing.
        assert_eq!(
            runs[1].dimensions.content.x - runs[0].dimensions.content.x,
            40.
        );
    }

    #[test]
    fn two_stacked_blocks_increasing_y_and_heights() {
        // body > div#a (height 30), div#b (height 50)
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let a = doc.append_element(body, "div");
        let b = doc.append_element(body, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            a,
            style::ComputedStyle {
                display_block: true,
                height: Some(30.0),
                ..Default::default()
            },
        );
        styles.insert(
            b,
            style::ComputedStyle {
                display_block: true,
                height: Some(50.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();
        let bbox = find_box(&root_box, &|x| x.node == Some(b)).unwrap();
        assert_eq!(abox.dimensions.content.y, 0.0);
        assert_eq!(abox.dimensions.content.height, 30.0);
        // b stacks below a (a's margin box height = 30).
        assert_eq!(bbox.dimensions.content.y, 30.0);
        assert_eq!(bbox.dimensions.content.height, 50.0);
    }

    #[test]
    fn adjacent_block_margins_collapse_to_the_larger_margin() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let a = doc.append_element(body, "div");
        let b = doc.append_element(body, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            a,
            style::ComputedStyle {
                display_block: true,
                height: Some(20.0),
                margin: style::Edges {
                    bottom: 30.0,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        styles.insert(
            b,
            style::ComputedStyle {
                display_block: true,
                height: Some(20.0),
                margin: style::Edges {
                    top: 50.0,
                    ..Default::default()
                },
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let a_bottom = rect_of(&root_box, a).y + rect_of(&root_box, a).height;
        let b_top = rect_of(&root_box, b).y;
        assert_eq!(b_top - a_bottom, 50.0);
    }

    #[test]
    fn leading_percentage_margins_join_the_preceding_sibling_before_cancellation() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let previous = doc.append_element(root, "div");
        set_attr(
            &mut doc,
            previous,
            "style",
            "height:20px;margin-bottom:16px",
        );
        let parent = doc.append_element(root, "div");
        set_attr(&mut doc, parent, "style", "width:192px");
        let empty = doc.append_element(parent, "div");
        set_attr(&mut doc, empty, "style", "margin-bottom:50%");
        let child = doc.append_element(parent, "div");
        set_attr(
            &mut doc,
            child,
            "style",
            "margin-top:-96px;border-bottom:3px solid",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, parent).y, 20.);
        assert_eq!(rect_of(&tree, child).y, 20.);
    }

    #[test]
    fn a_binding_max_height_separates_the_last_childs_margin() {
        for (child_height, next_y) in [(49, 59.), (50, 60.), (51, 50.)] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            let parent = doc.append_element(root, "div");
            set_attr(&mut doc, parent, "style", "max-height:50px");
            let child = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                child,
                "style",
                &format!("height:{child_height}px;margin-bottom:10px"),
            );
            let next = doc.append_element(root, "div");
            set_attr(&mut doc, next, "style", "height:50px");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, next).y, next_y);
        }
    }

    #[test]
    fn nested_empty_blocks_combine_each_signed_extreme_only_once() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let parent = doc.append_element(root, "div");
        let outer = doc.append_element(parent, "div");
        set_attr(&mut doc, outer, "style", "margin:2px");
        let inner = doc.append_element(outer, "div");
        set_attr(&mut doc, inner, "style", "margin:-4px");
        let empty = doc.append_element(inner, "div");
        set_attr(&mut doc, empty, "style", "margin-bottom:14px");
        let fixed = doc.append_element(parent, "div");
        set_attr(&mut doc, fixed, "style", "position:fixed;height:30px");
        let next = doc.append_element(parent, "div");
        set_attr(&mut doc, next, "style", "height:30px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, fixed).y, 10.);
        assert_eq!(rect_of(&tree, next).y, 10.);
    }

    #[test]
    fn an_empty_leaf_adjoins_the_last_nonempty_siblings_margin() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let parent = doc.append_element(root, "div");
        let previous = doc.append_element(parent, "div");
        set_attr(
            &mut doc,
            previous,
            "style",
            "height:20px;margin-bottom:30px",
        );
        let empty = doc.append_element(parent, "div");
        set_attr(&mut doc, empty, "style", "margin:15px 0");
        let next = doc.append_element(root, "div");
        set_attr(&mut doc, next, "style", "height:20px;margin-top:10px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, parent).height, 20.);
        assert_eq!(rect_of(&tree, next).y, 50.);
    }

    #[test]
    fn a_preceding_margin_still_positions_out_of_flow_content_in_an_empty_sibling() {
        for placement in ["float:left", "position:absolute;top:0"] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            let parent = doc.append_element(root, "div");
            let previous = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                previous,
                "style",
                "height:20px;margin-bottom:16px",
            );
            let empty = doc.append_element(parent, "div");
            set_attr(&mut doc, empty, "style", "position:relative");
            let child = doc.append_element(empty, "div");
            set_attr(
                &mut doc,
                child,
                "style",
                &format!("{placement};width:20px;height:20px"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, child).y, 36., "{placement}");
        }
    }

    #[test]
    fn adjoining_margins_cross_a_chain_of_nested_empty_blocks() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let outer = doc.append_element(root, "div");
        let first = doc.append_element(outer, "div");
        set_attr(&mut doc, first, "style", "margin-bottom:20px");
        let second = doc.append_element(outer, "div");
        let nested = doc.append_element(second, "div");
        set_attr(&mut doc, nested, "style", "margin-top:30px");
        let content = doc.append_element(outer, "div");
        set_attr(&mut doc, content, "style", "margin-top:25px;height:10px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, outer).y, 30.);
        assert_eq!(rect_of(&tree, content).y, 30.);
        assert_eq!(rect_of(&tree, outer).height, 10.);
    }

    #[test]
    fn absolute_descendants_do_not_separate_adjoining_margins() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let outer = doc.append_element(root, "div");
        let first = doc.append_element(outer, "div");
        set_attr(
            &mut doc,
            first,
            "style",
            "position:relative;margin-bottom:50px",
        );
        let abs = doc.append_element(first, "div");
        set_attr(
            &mut doc,
            abs,
            "style",
            "position:absolute;top:0;height:10px",
        );
        let end = doc.append_element(outer, "div");
        set_attr(&mut doc, end, "style", "margin-top:20px;height:10px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, abs).y, 50.);
        assert_eq!(rect_of(&tree, end).y, 50.);
    }

    #[test]
    fn first_empty_child_passes_both_adjoining_margins_to_parent() {
        let mut doc = dom::Document::new();
        doc.quirks_mode = false;
        let outer = doc.append_element(doc.root(), "div");
        let header = doc.append_element(outer, "div");
        let content = doc.append_element(outer, "div");
        let empty = doc.append_element(content, "div");
        doc.append_child(empty, dom::NodeData::Text("\n \n ".into()));
        let column = doc.append_element(content, "div");
        let footer = doc.append_element(content, "div");
        set_attr(&mut doc, header, "style", "height:60px");
        set_attr(
            &mut doc,
            column,
            "style",
            "float:left;height:20px;width:100px",
        );
        set_attr(&mut doc, footer, "style", "clear:both;height:1px");
        for (rule, expected) in [
            ("margin:15px 0 20px", 80.),
            ("margin:20px 0 15px", 80.),
            ("margin:20px 0;padding-top:1px", 101.),
            ("margin:20px 0;height:5px", 105.),
        ] {
            set_attr(&mut doc, empty, "style", rule);
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, column).y, expected, "{rule}");
        }
    }

    #[test]
    fn empty_rule_only_collapses_through_with_visible_overflow() {
        let mut doc = dom::Document::new();
        doc.quirks_mode = false;
        let root = doc.append_element(doc.root(), "div");
        let first = doc.append_element(root, "div");
        set_attr(&mut doc, first, "style", "height:10px");
        let rule = doc.append_element(root, "hr");
        let next = doc.append_element(root, "div");
        set_attr(&mut doc, next, "style", "height:1px");
        for (overflow, expected) in [("", 106.), ("overflow:visible", 58.)] {
            set_attr(
                &mut doc,
                rule,
                "style",
                &format!("height:auto;border:none;margin:48px 0;{overflow}"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, next).y, expected);
        }
    }

    #[test]
    fn clipped_last_block_leaves_room_for_parent_descent() {
        let mut doc = dom::Document::new();
        doc.quirks_mode = false;
        let root = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, root, "style", "font-size:20px;line-height:24px");
        let link = doc.append_element(root, "a");
        set_attr(&mut doc, link, "style", "display:inline-block;width:100px");
        let child = doc.append_element(link, "div");
        set_attr(&mut doc, child, "style", "overflow:hidden;height:40px");
        doc.append_child(child, dom::NodeData::Text("label".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, root).height, 46.);
    }

    #[test]
    fn margins_collapse_through_an_empty_block() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let a = doc.append_element(body, "div");
        let empty = doc.append_element(body, "div");
        let b = doc.append_element(body, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            a,
            style::ComputedStyle {
                display_block: true,
                height: Some(20.0),
                margin: style::Edges {
                    bottom: 10.0,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        styles.insert(
            empty,
            style::ComputedStyle {
                display_block: true,
                margin: style::Edges {
                    top: 30.0,
                    bottom: 40.0,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        styles.insert(
            b,
            style::ComputedStyle {
                display_block: true,
                height: Some(20.0),
                margin: style::Edges {
                    top: 25.0,
                    ..Default::default()
                },
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let a_bottom = rect_of(&root_box, a).y + rect_of(&root_box, a).height;
        let b_top = rect_of(&root_box, b).y;
        assert_eq!(b_top - a_bottom, 40.0);
    }

    #[test]
    fn padding_and_border_offset_content_rect() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let a = doc.append_element(body, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            a,
            style::ComputedStyle {
                display_block: true,
                height: Some(20.0),
                padding: style::Edges::all(5.0),
                border: style::Edges::all(2.0),
                margin: style::Edges::all(10.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();
        let c = abox.dimensions.content;
        // content x = 0 (containing) + margin.left 10 + border.left 2 + padding.left 5 = 17.
        assert_eq!(c.x, 17.0);
        assert_eq!(c.y, 17.0);
        // border box = content expanded by padding (5) + border (2): origin shifts by 7.
        let bb = abox.dimensions.border_box();
        assert_eq!(bb.x, 10.0); // content.x 17 - padding 5 - border 2
                                // margin box origin is at the containing origin.
        let mb = abox.dimensions.margin_box();
        assert_eq!(mb.x, 0.0);
        assert_eq!(mb.y, 0.0);
        // content width = 800 - (margin 20 + border 4 + padding 10) = 766.
        assert_eq!(c.width, 766.0);
    }

    #[test]
    fn max_width_clamps_box_in_wide_container() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let a = doc.append_element(body, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            a,
            style::ComputedStyle {
                display_block: true,
                max_width: Some(style::SizeConstraint::Px(200.0)),
                ..Default::default()
            },
        );

        // Container is 1000 wide; the box must be clamped to 200.
        let root_box = layout_document(&doc, &styles, 1000.0, 600.0, &Stub, &HashMap::new(), None);
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();
        assert_eq!(abox.dimensions.content.width, 200.0);
    }

    #[test]
    fn min_width_raises_small_box() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let a = doc.append_element(body, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            a,
            style::ComputedStyle {
                display_block: true,
                width: Some(50.0),
                min_width: Some(style::SizeConstraint::Px(120.0)),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();
        // min-width raises the 50px width to 120.
        assert_eq!(abox.dimensions.content.width, 120.0);
    }

    #[test]
    fn max_height_clamps_box_height() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let a = doc.append_element(body, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            a,
            style::ComputedStyle {
                display_block: true,
                height: Some(300.0),
                max_height: Some(style::SizeConstraint::Px(100.0)),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();
        assert_eq!(abox.dimensions.content.height, 100.0);
    }

    #[test]
    fn text_transform_uppercases_text_box_content() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let p = doc.append_element(body, "p");
        doc.append_child(p, dom::NodeData::Text("hello world".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            p,
            style::ComputedStyle {
                display_block: true,
                text_transform: style::TextTransform::Uppercase,
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let pbox = find_box(&root_box, &|x| x.node == Some(p)).unwrap();
        let texts = collect_text_boxes(pbox);
        let joined: String = texts
            .iter()
            .filter_map(|b| match &b.content {
                BoxContent::Text(t) => Some(t.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(joined.contains("HELLO"), "got {joined:?}");
        assert!(joined.contains("WORLD"), "got {joined:?}");
    }

    #[test]
    fn line_height_changes_line_advance() {
        // A single line of text with line-height 40px → the block's content height is 40 (one
        // line), versus the default ~20.8 font metric.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let p = doc.append_element(body, "p");
        doc.append_child(p, dom::NodeData::Text("one".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            p,
            style::ComputedStyle {
                display_block: true,
                line_height: Some(40.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let pbox = find_box(&root_box, &|x| x.node == Some(p)).unwrap();
        assert!(
            (pbox.dimensions.content.height - 40.0).abs() < 0.01,
            "expected line advance 40, got {}",
            pbox.dimensions.content.height
        );
    }

    #[test]
    fn cyclic_percentage_height_uses_ratio_in_an_intrinsic_subgrid_row() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid-lanes;grid-template-columns:50px 100px;fit-tolerance:0",
        );
        let first = doc.append_element(grid, "div");
        set_attr(&mut doc, first, "style", "grid-column:1;height:100px");
        let sub = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            sub,
            "style",
            "display:grid;writing-mode:vertical-rl;grid:subgrid / auto;overflow:hidden",
        );
        let item = doc.append_element(sub, "div");
        set_attr(&mut doc, item, "style", "height:100%;aspect-ratio:1");
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let rect = rect_of(&root, item);
        assert_eq!((rect.width, rect.height), (100., 100.));
    }

    #[test]
    fn inline_lane_width_accounts_for_every_possible_column_and_gaps() {
        for template in ["repeat(4,auto)", "repeat(4,2ch)"] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(&mut doc,grid,"style",&format!("display:inline grid-lanes;grid-template-columns:{template};gap:2px;font-size:20px"));
            let item = doc.append_element(grid, "div");
            set_attr(&mut doc, item, "style", "width:2ch;height:10px");
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 1280., 900., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&root, grid).width, 102., "{template}");
        }
    }

    #[test]
    fn ch_width_and_margins_use_the_actual_zero_advance() {
        let mut doc = dom::Document::new();
        let term = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            term,
            "style",
            "width:80ch;height:3ch;font-size:20px;margin:0 auto",
        );
        let item = doc.append_element(term, "span");
        set_attr(
            &mut doc,
            item,
            "style",
            "display:inline-block;width:20ch;margin:0 1ch 0 7ch;height:24px",
        );
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 1280., 900., &Stub, &HashMap::new(), None);
        let r = rect_of(&root, term);
        assert_eq!((r.x, r.width, r.height), (160., 960., 36.));
        let r = rect_of(&root, item);
        assert_eq!((r.x, r.width), (244., 240.));
    }

    #[test]
    fn max_width_uses_the_font_advance_before_border_box_and_min_width_clamps() {
        for (minimum, expected) in [(0, 696.), (710, 710.)] {
            let mut doc = dom::Document::new();
            let block = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                block,
                "style",
                &format!(
                    "width:880px;max-width:58ch;font-size:20px;box-sizing:border-box;padding:10px;min-width:{minimum}px"
                ),
            );
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 1280., 900., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&root, block).width, expected);
        }
    }

    #[test]
    fn character_width_overrides_intrinsic_text_control_columns() {
        for (tag, attr) in [("input", "size"), ("textarea", "cols")] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            let field = doc.append_element(parent, tag);
            set_attr(&mut doc, field, attr, "5");
            set_attr(
                &mut doc,
                field,
                "style",
                "display:inline-block;width:51ch;margin-left:2ch;font-size:20px;padding:0;border:0",
            );
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 1280., 900., &Stub, &HashMap::new(), None);
            let r = rect_of(&root, field);
            assert_eq!((r.x, r.width), (24., 612.), "{tag}");
        }
    }

    #[test]
    fn nowrap_keeps_a_wide_field_beside_text_and_preserves_cursor_space() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            parent,
            "style",
            "position:relative;width:80ch;white-space:nowrap;font-size:20px;line-height:24px",
        );
        doc.append_child(
            parent,
            dom::NodeData::Text("Type a number to follow the selected link: ".into()),
        );
        let input = doc.append_element(parent, "input");
        set_attr(
            &mut doc,
            input,
            "style",
            "display:inline-block;width:51ch;font:inherit;padding:0;border:0",
        );
        let cursor = doc.append_element(parent, "span");
        set_attr(&mut doc, cursor, "style", "position:absolute;left:0;top:0");
        doc.append_child(cursor, dom::NodeData::Text("\u{a0}".into()));
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 1280., 900., &Stub, &HashMap::new(), None);
        let field = rect_of(&root, input);
        assert_eq!(field.y, 0.);
        assert!(field.x + field.width > rect_of(&root, parent).width);
        assert_eq!(rect_of(&root, cursor).width, 12.);
    }

    #[test]
    fn explicit_width_is_respected() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let a = doc.append_element(body, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            a,
            style::ComputedStyle {
                display_block: true,
                width: Some(200.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();
        assert_eq!(abox.dimensions.content.width, 200.0);
    }

    #[test]
    fn flex_row_transfers_final_width_to_positioned_thumbnail_container() {
        for (width, expected) in [(460., 96.), (300., 90.), (240., 0.)] {
            let mut doc = dom::Document::new();
            let row = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                row,
                "style",
                &format!("display:flex;align-items:flex-start;width:{width}px"),
            );
            let item = doc.append_element(row, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                "position:relative;width:min(30%,calc((30% - 80px) * 100000));max-width:96px;aspect-ratio:3/2;margin-top:8px",
            );
            let child = doc.append_element(item, "div");
            set_attr(
                &mut doc,
                child,
                "style",
                "position:absolute;width:100%;height:100%",
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            for id in [item, child] {
                let r = rect_of(&tree, id);
                assert!(
                    (r.width - expected).abs() < 0.01 && (r.height - expected / 1.5).abs() < 0.01,
                    "{width} {r:?}"
                );
            }
        }
    }

    #[test]
    fn flex_cards_resolve_rounded_width_and_transfer_media_ratio() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        let card = doc.append_element(row, "div");
        let link = doc.append_element(card, "a");
        let media = doc.append_element(link, "div");
        set_attr(
            &mut doc,
            row,
            "style",
            "display:flex;box-sizing:border-box;width:100%;padding:0 32px;--count:4;--gap:16px;--card:calc((100% - (var(--count)*var(--gap)))/(var(--count) + .2))",
        );
        set_attr(
            &mut doc,
            card,
            "style",
            "display:flex;flex:none;flex-direction:column;box-sizing:inherit;width:round(down,var(--card),1px);border:1px solid",
        );
        set_attr(
            &mut doc,
            link,
            "style",
            "display:flex;flex-direction:column;min-width:0",
        );
        set_attr(
            &mut doc,
            media,
            "style",
            "display:flex;width:100%;aspect-ratio:16/9;overflow:hidden;flex-shrink:0",
        );
        let styles = style::cascade(&doc, &[]);
        assert_eq!(styles[&card].get_property("box-sizing"), "border-box");
        for (width, expected) in [(1265., 270.), (1280., 274.)] {
            let tree = layout_document(&doc, &styles, width, 800., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, row).width, width);
            assert_eq!(rect_of(&tree, card).width, expected);
            assert_eq!(rect_of(&tree, media).height, (expected - 2.) * 9. / 16.);
        }
    }

    #[test]
    fn aspect_ratio_derives_auto_height_from_width() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let item = doc.append_element(body, "div");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            item,
            style::ComputedStyle {
                display_block: true,
                width: Some(120.0),
                aspect_ratio_set: true,
                aspect_ratio: Some(2.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let rect = rect_of(&root_box, item);
        assert_eq!((rect.width, rect.height), (120.0, 60.0));
    }

    #[test]
    fn floated_label_reserves_the_space_after_an_inline_icon() {
        for (text, width) in [(" Label", 50.), ("   Label", 50.), ("Label", 44.)] {
            let mut doc = dom::Document::new();
            let label = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, label, "style", "float:left;font-size:10px");
            let icon = doc.append_element(label, "span");
            set_attr(
                &mut doc,
                icon,
                "style",
                "display:inline-block;width:14px;height:14px",
            );
            doc.append_child(label, dom::NodeData::Text(text.into()));
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&root, label).width, width);
        }
    }

    #[test]
    fn relative_float_keeps_its_offset_without_moving_the_next_slot() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let slides = ["", "position:relative;left:-100px;top:5px", ""].map(|extra| {
            let slide = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                slide,
                "style",
                &format!("float:left;width:100px;height:40px;{extra}"),
            );
            slide
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let [a, b, c] = slides.map(|slide| rect_of(&tree, slide));
        assert_eq!((b.x, b.y), (a.x, a.y + 5.));
        assert_eq!(c.x, a.x + 200.);
    }

    #[test]
    fn fractional_float_widths_fill_the_row_without_spurious_wrapping() {
        // The sum rounds to 100.1 in f32, but subtracting 80 again can
        // leave slightly less than 20.1 for the last item.
        for side in [style::Float::Left, style::Float::Right] {
            for (width, y) in [(20.1, 0.), (20.11, 50.)] {
                let mut row = crate::float::FloatCtx::new(0., 100.1);
                row.place(80., 50., 0., style::Float::Left);
                assert_eq!(row.place(width, 50., 0., side).1, y);
            }
        }
    }

    #[test]
    fn shrink_to_fit_float_reserves_the_full_row_of_floated_links() {
        let mut doc = dom::Document::new();
        let nav = doc.append_element(doc.root(), "ul");
        let first = doc.append_element(nav, "li");
        doc.append_child(nav, dom::NodeData::Text("  ".into()));
        let second = doc.append_element(nav, "li");
        let third = doc.append_element(nav, "li");
        set_attr(
            &mut doc,
            nav,
            "style",
            "float:left;margin:0 0 0 -80px;padding:0",
        );
        set_attr(
            &mut doc,
            first,
            "style",
            "float:left;width:75px;margin-right:5px;height:20px",
        );
        set_attr(
            &mut doc,
            second,
            "style",
            "float:left;width:90px;height:20px",
        );
        set_attr(
            &mut doc,
            third,
            "style",
            "float:left;clear:both;width:120px;height:20px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, nav).width, 170.);
        assert_eq!(rect_of(&tree, second).x, 0.);
        assert_eq!(rect_of(&tree, first).y, rect_of(&tree, second).y);
        assert_eq!(rect_of(&tree, third).y, rect_of(&tree, first).y + 20.);
    }

    #[test]
    fn cell_link_keeps_title_beside_floated_image() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "table");
        set_attr(&mut doc, table, "style", "width:400px");
        let row = doc.append_element(table, "tr");
        let cell = doc.append_element(row, "td");
        let link = doc.append_element(cell, "a");
        let image = doc.append_element(link, "img");
        set_attr(
            &mut doc,
            image,
            "style",
            "float:left;width:48px;height:48px",
        );
        let title = doc.append_element(link, "span");
        doc.append_child(title, dom::NodeData::Text("Article".into()));
        let author = doc.append_element(cell, "span");
        set_attr(
            &mut doc,
            author,
            "style",
            "float:right;width:64px;height:20px",
        );
        let category = doc.append_element(cell, "div");
        doc.append_child(category, dom::NodeData::Text("Category".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let icon = rect_of(&tree, image);
        let text = collect_text_box_list(&tree)[0].dimensions.content;
        assert!(text.width > 0. && text.x >= icon.x + icon.width);
        assert!(text.y < icon.y + icon.height);
        assert!(text.x + text.width <= rect_of(&tree, author).x);
        assert!(rect_of(&tree, category).y < icon.y + icon.height);
    }

    #[test]
    fn floated_anchors_in_plain_inline_wrappers_share_the_parent_float_band() {
        let mut doc = dom::Document::new();
        let menu = doc.append_element(doc.root(), "ul");
        set_attr(
            &mut doc,
            menu,
            "style",
            "width:200px;padding:0;margin:0;list-style-type:none",
        );
        let links = ["One", "Two", "Three"].map(|text| {
            doc.append_child(menu, dom::NodeData::Text("\n  ".into()));
            let item = doc.append_element(menu, "li");
            set_attr(&mut doc, item, "style", "display:inline");
            let link = doc.append_element(item, "a");
            set_attr(
                &mut doc,
                link,
                "style",
                "display:block;float:right;width:80px;height:25px",
            );
            doc.append_child(link, dom::NodeData::Text(text.into()));
            link
        });
        let styles = style::cascade(&doc, &[]);
        let layout = |w| layout_document(&doc, &styles, w, 500., &Stub, &HashMap::new(), None);
        let tree = layout(800.);
        let [a, b, c] = links.map(|id| rect_of(&tree, id));
        assert_eq!((a.x, b.x, c.x), (120., 40., 120.));
        assert_eq!(b.y, a.y);
        assert_eq!(c.y, a.y + 25.);
    }

    #[test]
    fn floats_pack_left_to_right_then_wrap() {
        // Three float:left divs of width 300 in an 800px body: two fit on the first row, the third
        // wraps below. The container grows to contain them. (wikipedia.org footer project grid.)
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let wrap = doc.append_element(body, "div");
        let a = doc.append_element(wrap, "div");
        let b = doc.append_element(wrap, "div");
        let c = doc.append_element(wrap, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            wrap,
            style::ComputedStyle {
                display_detail: Some("flow-root"),
                ..block_style(true)
            },
        );
        let fl = |w: f32| style::ComputedStyle {
            display: style::Display::Block,
            display_block: true,
            float: style::Float::Left,
            width: Some(w),
            height: Some(50.0),
            ..Default::default()
        };
        styles.insert(a, fl(300.0));
        styles.insert(b, fl(300.0));
        styles.insert(c, fl(300.0));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let ab = find_box(&root_box, &|x| x.node == Some(a))
            .unwrap()
            .dimensions
            .content;
        let bb = find_box(&root_box, &|x| x.node == Some(b))
            .unwrap()
            .dimensions
            .content;
        let cb = find_box(&root_box, &|x| x.node == Some(c))
            .unwrap()
            .dimensions
            .content;
        let wb = find_box(&root_box, &|x| x.node == Some(wrap))
            .unwrap()
            .dimensions
            .content;

        // a and b share the first row, packed left to right.
        assert!((ab.y - bb.y).abs() < 0.01, "a.y={} b.y={}", ab.y, bb.y);
        assert!(
            bb.x > ab.x + 0.01,
            "b should sit right of a: a.x={} b.x={}",
            ab.x,
            bb.x
        );
        // c doesn't fit (900 > 800) so it wraps to the next row, back at the left.
        assert!(
            cb.y > ab.y + 0.01,
            "c should wrap below: a.y={} c.y={}",
            ab.y,
            cb.y
        );
        assert!(
            (cb.x - ab.x).abs() < 0.01,
            "c should align under a: a.x={} c.x={}",
            ab.x,
            cb.x
        );
        // The wrapper grew to contain both float rows (2 × 50).
        assert!(wb.height >= 100.0 - 0.01, "wrapper height = {}", wb.height);
    }

    #[test]
    fn direct_table_cells_form_an_anonymous_row() {
        let mut doc = dom::Document::new();
        let tabs = doc.append_element(doc.root(), "ul");
        set_attr(
            &mut doc,
            tabs,
            "style",
            "display:block;width:300px;padding:0",
        );
        doc.append_element(tabs, "div");
        let cells = ["Boot", "Stages", "Links"].map(|label| {
            doc.append_child(tabs, dom::NodeData::Text("\n  ".into()));
            let cell = doc.append_element(tabs, "li");
            set_attr(
                &mut doc,
                cell,
                "style",
                "display:table-cell;width:1%;height:30px",
            );
            doc.append_child(cell, dom::NodeData::Text(label.into()));
            cell
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 600., 600., &Stub, &HashMap::new(), None);
        let [a, b, c] = cells.map(|cell| rect_of(&tree, cell));
        assert_eq!((a.y, b.y), (c.y, c.y));
        assert_eq!((a.width, b.width, c.width), (100., 100., 100.));
        assert_eq!(c.x, a.x + 200.);
    }

    #[test]
    fn nested_absolute_stretches_clip_and_percentage_child_after_auto_height() {
        for position in ["relative", "absolute"] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            let banner = doc.append_element(root, "div");
            set_attr(
                &mut doc,
                banner,
                "style",
                &format!("position:{position};width:400px;padding-bottom:20px"),
            );
            let wrapper = doc.append_element(banner, "div");
            set_attr(&mut doc, wrapper, "style", "height:100px");
            let clip = doc.append_element(wrapper, "div");
            set_attr(
                &mut doc,
                clip,
                "style",
                "position:absolute;inset:10px 0;overflow:hidden",
            );
            let art = doc.append_element(clip, "div");
            set_attr(
                &mut doc,
                art,
                "style",
                "position:absolute;bottom:0;height:50%;width:100%",
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, clip).height, 100., "{position}");
            assert_eq!(rect_of(&tree, art).height, 50., "{position}");
            assert_eq!(rect_of(&tree, art).y, 60., "{position}");
        }
    }

    #[test]
    fn nested_absolute_uses_final_height_through_static_flex_item() {
        for position in ["absolute", "relative"] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            let menu = doc.append_element(root, "div");
            set_attr(
                &mut doc,
                menu,
                "style",
                &format!(
                    "position:{position};display:flex;flex-direction:column;width:200px;padding-bottom:20px"
                ),
            );
            let list = doc.append_element(menu, "div");
            set_attr(&mut doc, list, "style", "height:100px");
            let footer = doc.append_element(list, "div");
            set_attr(
                &mut doc,
                footer,
                "style",
                "position:absolute;bottom:0;height:20px;width:100%",
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, footer).y, 100., "{position}");
        }
    }

    #[test]
    fn independent_blocks_avoid_floats_without_rebasing_percentage_widths() {
        for (css, x, y, width) in [
            ("overflow:hidden", 60., 0., 260.),
            ("display:flex;flex-wrap:wrap", 60., 0., 260.),
            ("display:grid", 60., 0., 260.),
            ("display:flex;width:50%", 60., 0., 200.),
            ("display:grid;min-width:75%", 60., 40., 340.),
            ("display:flow-root;width:50%", 60., 0., 200.),
            ("overflow:auto;min-width:75%", 60., 40., 340.),
            ("overflow:hidden;width:100%", 0., 60., 400.),
        ] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, root, "style", "width:400px");
            for style in [
                "float:left;width:60px;height:60px",
                "float:right;width:80px;height:40px",
            ] {
                let f = doc.append_element(root, "div");
                set_attr(&mut doc, f, "style", style);
            }
            let item = doc.append_element(root, "div");
            set_attr(&mut doc, item, "style", &format!("height:20px;{css}"));
            let next = doc.append_element(root, "div");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let r = rect_of(&tree, item);
            assert_eq!((r.x, r.y, r.width), (x, y, width), "{css}");
            assert_eq!(rect_of(&tree, next).y, y + 20., "{css}");
        }
    }

    #[test]
    fn mixed_block_exports_protruding_float_to_following_siblings() {
        for isolated in [false, true] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            let wrap = doc.append_element(root, "div");
            let icon = doc.append_element(wrap, "div");
            let intro = doc.append_element(wrap, "div");
            let next = doc.append_element(root, "div");
            doc.append_child(next, dom::NodeData::Text("Text".into()));
            let clear = doc.append_element(root, "div");
            set_attr(
                &mut doc,
                wrap,
                "style",
                if isolated {
                    "display:flow-root"
                } else {
                    "position:relative"
                },
            );
            set_attr(&mut doc, icon, "style", "float:left;width:60px;height:90px");
            set_attr(&mut doc, intro, "style", "height:25px");
            set_attr(&mut doc, clear, "style", "clear:both;height:10px");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 400., 300., &Stub, &HashMap::new(), None);
            let height = if isolated { 90. } else { 25. };
            assert_eq!(rect_of(&tree, wrap).height, height);
            assert_eq!(rect_of(&tree, next).y, height);
            assert_eq!(
                collect_text_box_list(&tree)[0].dimensions.content.x,
                if isolated { 0. } else { 60. }
            );
            assert!(rect_of(&tree, clear).y >= 90.);
        }
    }

    #[test]
    fn definite_zero_width_fits_between_touching_floats() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        let left = doc.append_element(body, "div");
        let right = doc.append_element(body, "div");
        let box_id = doc.append_element(body, "div");
        let mut block = block_style(true);
        block.display_detail = Some("flow-root");
        block.width = Some(0.);
        let styles = HashMap::from([
            (body, block_style(true)),
            (left, floated(60., 48., style::Float::Left)),
            (right, floated(60., 48., style::Float::Right)),
            (box_id, block),
        ]);
        let tree = layout_document(&doc, &styles, 120., 600., &Stub, &HashMap::new(), None);
        let rect = rect_of(&tree, box_id);
        assert_eq!((rect.x, rect.y, rect.width), (60., 0., 0.));
    }

    #[test]
    fn float_only_paragraph_shares_its_band_unless_it_establishes_a_flow_root() {
        for isolated in [false, true] {
            let mut doc = dom::Document::new();
            let body = doc.append_element(doc.root(), "body");
            let wrapper = doc.append_element(body, "p");
            let image = doc.append_element(wrapper, "a");
            let para = doc.append_element(body, "p");
            doc.append_child(para, dom::NodeData::Text("abc abc abc".into()));
            let mut style = block_style(true);
            if isolated {
                style.display_detail = Some("flow-root");
            }
            let styles = HashMap::from([
                (body, block_style(true)),
                (wrapper, style),
                (image, floated(60., 48., style::Float::Left)),
                (para, block_style(true)),
            ]);
            let root = layout_document(&doc, &styles, 120., 600., &Stub, &HashMap::new(), None);
            let w = find_box(&root, &|b| b.node == Some(wrapper)).unwrap();
            let p = find_box(&root, &|b| b.node == Some(para)).unwrap();
            assert_eq!(w.dimensions.content.height, if isolated { 48. } else { 0. });
            assert_eq!(
                p.dimensions.content.y,
                w.dimensions.content.y + w.dimensions.content.height
            );
            assert_eq!(
                p.children[0].dimensions.content.x,
                if isolated { 0. } else { 60. }
            );
        }
    }

    #[test]
    fn paragraph_lines_expand_after_a_sibling_float() {
        for side in [style::Float::Left, style::Float::Right] {
            let mut doc = dom::Document::new();
            let body = doc.append_element(doc.root(), "body");
            let image = doc.append_element(body, "div");
            let para = doc.append_element(body, "p");
            doc.append_child(para, dom::NodeData::Text("abc abc abc abc abc abc".into()));
            let styles = HashMap::from([
                (body, block_style(true)),
                (image, floated(60., 24., side)),
                (
                    para,
                    style::ComputedStyle {
                        font_size: 16.,
                        ..block_style(true)
                    },
                ),
            ]);
            let root = layout_document(&doc, &styles, 120., 600., &Stub, &HashMap::new(), None);
            let p = find_box(&root, &|b| b.node == Some(para)).unwrap();
            assert_eq!(p.dimensions.content.width, 120.);
            let lines = &p.children;
            assert!(lines.len() >= 3);
            for line in &lines[..2] {
                let r = line.dimensions.content;
                if side == style::Float::Left {
                    assert!(r.x >= 60.);
                } else {
                    assert!(r.x + r.width <= 60.);
                }
            }
            assert_eq!(lines[2].dimensions.content.x, 0.);
            assert!(lines[2].dimensions.content.width > 60.);
        }
    }

    #[test]
    fn cleared_empty_blocks_collapse_with_each_other_inside_the_parent() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let parent = doc.append_element(root, "div");
        let float = doc.append_element(parent, "div");
        set_attr(
            &mut doc,
            float,
            "style",
            "float:left;width:10px;height:100px",
        );
        let clear = doc.append_element(parent, "div");
        set_attr(&mut doc, clear, "style", "clear:left;margin:40px 0 80px");
        let trailing = doc.append_element(parent, "div");
        set_attr(&mut doc, trailing, "style", "margin-bottom:140px");
        let next = doc.append_element(root, "div");
        set_attr(&mut doc, next, "style", "height:20px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, clear).y, 100.);
        assert_eq!(rect_of(&tree, parent).height, 200.);
        assert_eq!(rect_of(&tree, next).y, 200.);
    }

    #[test]
    fn clearance_applies_to_the_border_edge_after_collapsing_margins() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let float = doc.append_element(parent, "div");
        let clear = doc.append_element(parent, "div");
        set_attr(
            &mut doc,
            float,
            "style",
            "float:left;width:40px;height:80px",
        );
        set_attr(
            &mut doc,
            clear,
            "style",
            "clear:both;margin-top:20px;height:10px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, clear).y, rect_of(&tree, float).y + 80.);
    }

    #[test]
    fn out_of_flow_sibling_preserves_zero_height_in_anonymous_text_block() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "font-size:20px;line-height:0");
        let positioned = doc.append_element(parent, "span");
        set_attr(&mut doc, positioned, "style", "position:absolute");
        doc.append_child(parent, dom::NodeData::Text("text".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, parent).height, 0.);
    }

    #[test]
    fn wrapped_text_with_zero_line_height_does_not_advance() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            parent,
            "style",
            "font-size:20px;line-height:0;width:20px",
        );
        doc.append_child(parent, dom::NodeData::Text("X X".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].dimensions.content.y, runs[1].dimensions.content.y);
        assert_eq!(rect_of(&tree, parent).height, 0.);
    }

    #[test]
    fn text_edges_follow_parent_font_with_tall_line_siblings() {
        for (edge, expected) in [("top", 5.), ("bottom", 35.), ("baseline", 44.)] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, parent, "style", "font-size:20px;line-height:30px");
            let tall = doc.append_element(parent, "div");
            let target = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                tall,
                "style",
                &format!("display:inline-block;width:20px;height:60px;vertical-align:{edge}"),
            );
            set_attr(
                &mut doc,
                target,
                "style",
                "display:inline-block;width:20px;height:20px;vertical-align:text-top",
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, target).y, expected, "{edge}");
        }
    }

    #[test]
    fn nested_baseline_offsets_accumulate_inside_an_aligned_subtree() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "font-size:0;line-height:0");
        let outer = doc.append_element(parent, "span");
        let inner = doc.append_element(outer, "span");
        let target = doc.append_element(inner, "div");
        set_attr(&mut doc, outer, "style", "vertical-align:bottom");
        set_attr(&mut doc, inner, "style", "vertical-align:-20px");
        set_attr(
            &mut doc,
            target,
            "style",
            "display:inline-block;width:10px;height:10px;vertical-align:-30px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, parent).height, 50.);
        assert_eq!(rect_of(&tree, target).y, 40.);
    }

    #[test]
    fn positioned_inline_uses_fragment_width_around_a_block() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let inline = doc.append_element(parent, "span");
        set_attr(&mut doc, inline, "style", "position:relative");
        let item = doc.append_element(inline, "span");
        set_attr(
            &mut doc,
            item,
            "style",
            "display:inline-block;width:100px;height:10px",
        );
        doc.append_element(inline, "div");
        let abs = doc.append_element(inline, "span");
        set_attr(
            &mut doc,
            abs,
            "style",
            "position:absolute;inset:0;width:100%",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, abs).width, 100.);
    }

    #[test]
    fn nested_text_edges_align_to_the_immediate_inline_font() {
        for (align, delta) in [("text-top", 0.), ("text-bottom", 15.)] {
            let mut doc = dom::Document::new();
            let block = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, block, "style", "font:15px/1 serif");
            let big = doc.append_element(block, "span");
            set_attr(&mut doc, big, "style", "font-size:30px");
            let small = doc.append_element(big, "span");
            set_attr(
                &mut doc,
                small,
                "style",
                &format!("font-size:15px;vertical-align:{align}"),
            );
            doc.append_child(small, dom::NodeData::Text("a".into()));
            doc.append_child(big, dom::NodeData::Text("b".into()));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
            let runs = collect_text_box_list(&tree);
            assert_eq!(
                runs[0].dimensions.content.y - runs[1].dimensions.content.y,
                delta,
                "{align}"
            );
        }
    }

    #[test]
    fn middle_text_centers_on_the_parent_x_height() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "font:40px/1 serif");
        let span = doc.append_element(parent, "span");
        set_attr(
            &mut doc,
            span,
            "style",
            "vertical-align:middle;font-size:20px",
        );
        let text = doc.append_child(span, dom::NodeData::Text("X".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, text).y, 12.);
    }

    #[test]
    fn natural_and_explicit_inline_heights_share_the_same_content_baseline() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "font-size:20px");
        let [normal, explicit] = ["normal", "60px"].map(|height| {
            let item = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("display:inline-block;line-height:{height}"),
            );
            let span = doc.append_element(item, "span");
            set_attr(&mut doc, span, "style", "background:blue");
            doc.append_child(span, dom::NodeData::Text("AB".into()))
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let normal_y = rect_of(&tree, normal).y;
        let explicit_y = rect_of(&tree, explicit).y;
        // The painter centers the em box inside the explicit line.
        assert_eq!(normal_y, explicit_y + (60. - 20.) * 0.5);
    }

    #[test]
    fn empty_inline_insertion_point_does_not_supply_a_baseline() {
        let mut doc = dom::Document::new();
        doc.quirks_mode = false;
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "font-size:0;line-height:0");
        let empty = doc.append_element(parent, "div");
        set_attr(
            &mut doc,
            empty,
            "style",
            "display:inline-block;width:40px;height:50px",
        );
        let nested = doc.append_element(parent, "div");
        set_attr(&mut doc, nested, "style", "display:inline-block;width:40px");
        let span = doc.append_element(nested, "span");
        let block = doc.append_element(nested, "div");
        set_attr(&mut doc, block, "style", "height:50px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, span).height, 0.);
        assert_eq!(rect_of(&tree, empty).y, rect_of(&tree, block).y);
        assert_eq!(rect_of(&tree, parent).height, 50.);
    }

    #[test]
    fn a_preserved_newline_provides_an_inline_block_baseline() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "font:10px/1 serif");
        let [a, b] = ["X", "\n"].map(|text| {
            let item = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                "display:inline-block;width:30px;height:80px;white-space:pre",
            );
            doc.append_child(item, dom::NodeData::Text(text.into()));
            item
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, a).y, rect_of(&tree, b).y);
        assert_eq!(rect_of(&tree, parent).height, 80.);
    }

    #[test]
    fn negative_leading_can_put_the_baseline_below_the_line() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "font:30px/10px serif");
        for align in ["top", "baseline", "bottom"] {
            let span = doc.append_element(parent, "span");
            set_attr(&mut doc, span, "style", &format!("vertical-align:{align}"));
            doc.append_child(span, dom::NodeData::Text("X".into()));
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, parent).height, 10.);
    }

    #[test]
    fn inherited_font_kerning_reaches_measurement_and_paint() {
        struct Pairs;
        impl TextMeasurer for Pairs {
            fn text_width(&self, text: &str, _: f32, _: f32, _: Option<&str>) -> f32 {
                text.len() as f32 * 10. - text.matches("AV").count() as f32 * 2.
            }
            fn unkerned_width(&self, text: &str, _: f32, _: f32, _: Option<&str>) -> f32 {
                text.len() as f32 * 10.
            }
            fn line_height(&self, _: f32, _: Option<&str>) -> f32 {
                20.
            }
        }
        for (setting, expected, width) in [
            ("", "none", 20.),
            ("font-kerning:invalid", "none", 20.),
            ("font-kerning:initial", "auto", 20.),
            ("font:16px serif", "auto", 20.),
            ("font:20px serif", "auto", 18.),
            ("font:inherit", "none", 20.),
            ("font-kerning:normal", "normal", 18.),
        ] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, parent, "style", "font-kerning:none");
            let span = doc.append_element(parent, "span");
            set_attr(&mut doc, span, "style", setting);
            doc.append_child(span, dom::NodeData::Text("AV".into()));
            let styles = style::cascade(&doc, &[]);
            assert_eq!(styles[&span].get_property("font-kerning"), expected);
            let tree = layout_document(&doc, &styles, 300., 200., &Pairs, &HashMap::new(), None);
            let run = collect_text_box_list(&tree)[0];
            assert_eq!(run.dimensions.content.width, width, "{setting}");
            assert_eq!(run.style.kerning, width == 18.);
        }
    }

    #[test]
    fn normal_line_height_includes_the_used_fallback_descent() {
        struct Faces;
        impl TextMeasurer for Faces {
            fn text_width(&self, text: &str, _: f32, _: f32, _: Option<&str>) -> f32 {
                text.len() as f32 * 10.
            }
            fn line_height(&self, _: f32, _: Option<&str>) -> f32 {
                20.
            }
            fn normal_font_extents(
                &self,
                text: &str,
                _: f32,
                _: f32,
                family: &str,
            ) -> Option<(f32, f32)> {
                let fallback = family.contains(',') && text.contains('b');
                Some((18., if fallback { 8. } else { 2. }))
            }
        }
        for (height, text, expected) in [
            ("normal", "aa", 20.),
            ("normal", "ab", 26.),
            ("20px", "ab", 20.),
        ] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                parent,
                "style",
                &format!("font-family:high,low;font-size:20px;line-height:{height}"),
            );
            doc.append_child(parent, dom::NodeData::Text(text.into()));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 200., &Faces, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, parent).height, expected, "{height} {text}");
        }
    }

    #[test]
    fn shorter_line_height_aligns_to_the_taller_parent_strut() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "font:10px/12px serif");
        let span = doc.append_element(parent, "span");
        set_attr(&mut doc, span, "style", "line-height:10px");
        doc.append_child(span, dom::NodeData::Text("x".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let run = collect_text_box_list(&tree)[0];
        assert_eq!(run.dimensions.content.y - rect_of(&tree, parent).y, 1.);
        assert_eq!(rect_of(&tree, parent).height, 12.);
    }

    #[test]
    fn anonymous_text_shares_the_baseline_inside_an_aligned_subtree() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let outer = doc.append_element(parent, "span");
        set_attr(
            &mut doc,
            outer,
            "style",
            "vertical-align:top;font-size:10px",
        );
        let inner = doc.append_element(outer, "span");
        set_attr(&mut doc, inner, "style", "font-size:30px");
        let large = doc.append_child(inner, dom::NodeData::Text("A".into()));
        let small = doc.append_child(outer, dom::NodeData::Text("x".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, small).y - rect_of(&tree, large).y, 16.);
    }

    #[test]
    fn mixed_size_inline_text_aligns_on_a_shared_baseline() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "font-size:10px");
        let small = doc.append_child(parent, dom::NodeData::Text("Aa".into()));
        let span = doc.append_element(parent, "span");
        set_attr(&mut doc, span, "style", "font-size:30px");
        let large = doc.append_child(span, dom::NodeData::Text("Bb".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, small).y - rect_of(&tree, large).y, 16.);
    }

    #[test]
    fn zero_flex_basis_preserves_nonwrapping_text_minimum() {
        let mut doc = dom::Document::new();
        let view = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            view,
            "style",
            "display:flex;width:48px;font-size:10px",
        );
        let strip = doc.append_element(view, "div");
        set_attr(
            &mut doc,
            strip,
            "style",
            "display:flex;gap:4px;white-space:nowrap",
        );
        let label = doc.append_element(strip, "span");
        set_attr(&mut doc, label, "style", "flex:1 1 0%;overflow:hidden");
        doc.append_child(label, dom::NodeData::Text("Publisher".into()));
        let time = doc.append_element(strip, "span");
        set_attr(&mut doc, time, "style", "flex:0 1 0%");
        doc.append_child(time, dom::NodeData::Text("11m".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, strip).width, 76.);
        assert_eq!(rect_of(&tree, time).width, 18.);
        assert_eq!(rect_of(&tree, time).x - rect_of(&tree, label).x, 58.);
    }

    #[test]
    fn centered_absolute_flex_items_overflow_symmetrically_on_both_axes() {
        let mut doc = dom::Document::new();
        let card = doc.append_element(doc.root(), "section");
        set_attr(&mut doc, card, "style", "display:flex;position:relative;align-items:center;justify-content:center;width:30px;height:0");
        let overlay = doc.append_element(card, "div");
        set_attr(&mut doc, overlay, "style", "display:flex;position:absolute;align-items:center;justify-content:center;padding:6px;box-sizing:border-box;width:100%;height:100%");
        let button = doc.append_element(overlay, "i");
        set_attr(
            &mut doc,
            button,
            "style",
            "position:absolute;width:40px;height:40px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let card = rect_of(&tree, card);
        let button = rect_of(&tree, button);
        assert_eq!((button.x - card.x, button.y - card.y), (-5., -20.));
    }

    #[test]
    fn centered_percentage_item_fills_stretched_inline_flex() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "section");
        set_attr(
            &mut doc,
            row,
            "style",
            "display:flex;font-size:10px;line-height:20px",
        );
        let view = doc.append_element(row, "div");
        set_attr(&mut doc, view, "style", "overflow:auto;padding-bottom:10px");
        let strip = doc.append_element(view, "i");
        set_attr(
            &mut doc,
            strip,
            "style",
            "display:inline-flex;align-items:center;height:100%",
        );
        let card = doc.append_element(strip, "b");
        set_attr(&mut doc, card, "style", "width:200px;height:246px");
        let contained = doc.append_element(card, "strong");
        set_attr(
            &mut doc,
            contained,
            "style",
            "display:flex;contain:content;height:100%",
        );
        doc.append_child(contained, dom::NodeData::Text("Title".into()));
        let last = doc.append_element(strip, "span");
        set_attr(&mut doc, last, "style", "width:240px;height:100%");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        // The stub baseline is 13px into the 20px strut.
        assert_eq!(rect_of(&tree, row).height, 263.);
        assert_eq!(rect_of(&tree, last).height, 253.);
        assert_eq!(rect_of(&tree, card).y - rect_of(&tree, last).y, 3.5);
    }

    #[test]
    fn fit_content_does_not_stretch_a_nested_grid_across_the_track() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;width:200px;font-size:10px",
        );
        let badge = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            badge,
            "style",
            "display:grid;grid-auto-flow:column;width:fit-content;margin-left:16px",
        );
        let label = doc.append_element(badge, "div");
        set_attr(&mut doc, label, "style", "padding:0 4px");
        doc.append_child(label, dom::NodeData::Text("15:01".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, badge).width, 38.);
        assert_eq!(rect_of(&tree, badge).x - rect_of(&tree, grid).x, 16.);
    }

    #[test]
    fn intrinsic_column_grid_includes_control_minimum_width() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:inline-grid;grid-auto-flow:column;column-gap:8px",
        );
        let label = doc.append_element(grid, "div");
        set_attr(&mut doc, label, "style", "width:60px");
        let control = doc.append_element(grid, "div");
        set_attr(&mut doc, control, "style", "min-width:32px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, grid).width, 100.);
    }

    #[test]
    fn column_auto_flow_fills_rows_then_creates_implicit_columns() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc,grid,"style","display:grid;grid-auto-flow:column;grid-template-rows:32px 32px;column-gap:8px;justify-content:start");
        let items = [60, 50, 32].map(|width| {
            let item = doc.append_element(grid, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("width:{width}px;height:32px"),
            );
            item
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let [a, b, c] = items.map(|id| rect_of(&tree, id));
        assert_eq!((b.x - a.x, b.y - a.y), (0., 32.));
        assert_eq!((c.x - a.x, c.y - a.y), (68., 0.));
    }

    #[test]
    fn vertical_positioned_text_keeps_the_grid_area_percentage_width() {
        let rects = grid_item_rects(
            "display:grid;position:relative;width:300px;height:100px;grid:100px / 120px 180px",
            &[(
                "position:absolute;writing-mode:vertical-lr;grid-column:2/3;width:100%;height:100%",
                "text",
            )],
        );
        assert_eq!(rects[0].width, 180.);
    }

    #[test]
    fn rtl_positioned_grid_resolves_overconstraint_from_the_right() {
        let rects=grid_item_rects("display:grid;position:relative;direction:rtl;width:200px;grid-template-columns:100px 100px",&[
            ("position:absolute;grid-column:1/2;left:10px;right:20px;width:100%;height:10px","")
        ]);
        assert_eq!(rects[0].x, 80.);
    }

    #[test]
    fn absolute_grid_overlay_uses_one_track_at_coincident_lines() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc,grid,"style","display:grid;position:relative;width:200px;height:246px;grid-template-rows:126px 106px 14px");
        let items = ["1/1", "2/2", "2"].map(|placement| {
            let item = doc.append_element(grid, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("position:absolute;inset:0;grid-row:{placement}"),
            );
            item
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(
            items.map(|id| rect_of(&tree, id).height),
            [126., 106., 120.]
        );
    }

    #[test]
    fn centered_grid_tracks_and_implicit_named_column() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;width:268px;grid-template-columns:auto;justify-content:center",
        );
        let button = doc.append_element(grid, "div");
        set_attr(&mut doc, button, "style", "width:123px;height:24px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, button).x - rect_of(&tree, grid).x, 72.5);
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;width:268px;grid-template-columns:auto 1fr",
        );
        let link = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            link,
            "style",
            "grid-column:tail;width:67px;height:24px",
        );
        let styles = style::cascade(&doc, &[]);
        assert_eq!(styles[&link].grid_column.unwrap().start, Some(4));
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, link).x - rect_of(&tree, grid).x, 201.);
    }

    #[test]
    fn nested_middle_inline_keeps_the_inner_line_baseline() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "font-size:18px");
        let wrapper = doc.append_element(parent, "span");
        set_attr(&mut doc, wrapper, "style", "display:inline-block");
        let inner = doc.append_element(wrapper, "i");
        let outer = doc.append_element(parent, "i");
        for (id, height) in [(inner, 36), (outer, 46)] {
            set_attr(
                &mut doc,
                id,
                "style",
                &format!("display:inline-block;vertical-align:middle;width:36px;height:{height}px"),
            );
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, inner).y - rect_of(&tree, outer).y, 5.);
        assert_eq!(rect_of(&tree, parent).height, 46.);
    }

    #[test]
    fn text_edges_exclude_parent_line_leading() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "font-size:20px;line-height:40px");
        doc.append_child(parent, dom::NodeData::Text("abc".into()));
        let [top, bottom] = ["text-top", "text-bottom"].map(|align| {
            let id = doc.append_element(parent, "span");
            set_attr(
                &mut doc,
                id,
                "style",
                &format!("display:inline-block;vertical-align:{align};width:10px;height:10px"),
            );
            id
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let y = rect_of(&tree, parent).y;
        assert_eq!(rect_of(&tree, top).y - y, 10.);
        assert_eq!(rect_of(&tree, bottom).y - y, 20.);
    }

    #[test]
    fn raised_inline_blocks_share_a_baseline_and_expand_the_line() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "font-size:0;line-height:0");
        let [first, second] = [10, 20].map(|n| {
            let item = doc.append_element(parent, "span");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("display:inline-block;width:20px;height:{n}px;vertical-align:{n}px"),
            );
            item
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, first).y - rect_of(&tree, second).y, 20.);
        assert_eq!(rect_of(&tree, parent).height, 40.);
    }

    #[test]
    fn table_minimum_uses_the_outer_width_of_a_float() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "table");
        let tr = doc.append_element(table, "tr");
        let td = doc.append_element(tr, "td");
        set_attr(&mut doc, td, "style", "padding:0");
        let float = doc.append_element(td, "div");
        set_attr(&mut doc, float, "style", "float:right;margin-left:-100px");
        doc.append_child(float, dom::NodeData::Text("word".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, td).width, 0.);
        assert!(rect_of(&tree, float).width > 0.);
    }

    #[test]
    fn large_clear_margin_collapses_through_an_unobstructed_parent() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let float = doc.append_element(root, "div");
        set_attr(
            &mut doc,
            float,
            "style",
            "float:left;width:30px;height:60px",
        );
        let barrier = doc.append_element(root, "div");
        set_attr(&mut doc, barrier, "style", "padding-top:1px");
        let wrapper = doc.append_element(barrier, "div");
        let clear = doc.append_element(wrapper, "div");
        set_attr(
            &mut doc,
            clear,
            "style",
            "clear:left;margin-top:90px;height:10px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, wrapper).height, 10.);
        assert_eq!(rect_of(&tree, wrapper).y, rect_of(&tree, float).y + 91.);
    }

    #[test]
    fn static_block_position_accounts_for_empty_decorated_inline() {
        for (decoration, delta) in [("", 0.), ("border-left:20px solid;margin-left:-20px", 40.)] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            let span = doc.append_element(root, "span");
            set_attr(
                &mut doc,
                span,
                "style",
                &format!("line-height:40px;{decoration}"),
            );
            let positioned = doc.append_element(span, "div");
            set_attr(
                &mut doc,
                positioned,
                "style",
                "position:absolute;width:5px;height:5px",
            );
            doc.append_child(span, dom::NodeData::Text("X".into()));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, positioned).y, rect_of(&tree, root).y + delta);
        }
    }

    #[test]
    fn auto_table_checks_float_exclusions_across_its_measured_height() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, root, "style", "width:250px");
        for w in [50, 200] {
            let float = doc.append_element(root, "div");
            set_attr(
                &mut doc,
                float,
                "style",
                &format!("float:right;clear:right;width:{w}px;height:50px"),
            );
        }
        let table = doc.append_element(root, "table");
        set_attr(&mut doc, table, "style", "border-spacing:0");
        let row = doc.append_element(table, "tr");
        let cell = doc.append_element(row, "td");
        set_attr(
            &mut doc,
            cell,
            "style",
            "width:100px;height:100px;padding:0",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        // With no unbreakable content the requested cell width is a
        // preference. The lower float leaves just 50px for the grid.
        assert_eq!(rect_of(&tree, table).y, rect_of(&tree, root).y);
        assert_eq!(rect_of(&tree, table).width, 50.);
        assert_eq!(rect_of(&tree, cell).width, 50.);
    }

    #[test]
    fn avoiding_a_float_does_not_consume_an_outer_ancestors_margin() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let parent = doc.append_element(root, "div");
        set_attr(&mut doc, parent, "style", "margin-left:12px");
        let wrapper = doc.append_element(parent, "div");
        set_attr(&mut doc, wrapper, "style", "width:125px");
        let float = doc.append_element(wrapper, "div");
        set_attr(
            &mut doc,
            float,
            "style",
            "float:right;width:25px;height:50px",
        );
        let child = doc.append_element(wrapper, "div");
        set_attr(
            &mut doc,
            child,
            "style",
            "overflow:hidden;height:50px;margin-left:-50px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, child).x, rect_of(&tree, parent).x);
        assert_eq!(rect_of(&tree, child).width, 100.);
    }

    #[test]
    fn negative_margin_can_use_the_space_outside_an_indented_block() {
        for width in ["auto", "75px"] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, root, "style", "width:100px");
            let wrapper = doc.append_element(root, "div");
            set_attr(&mut doc, wrapper, "style", "width:50px;margin-left:50px");
            let float = doc.append_element(wrapper, "div");
            set_attr(
                &mut doc,
                float,
                "style",
                "float:right;width:25px;height:50px",
            );
            let child = doc.append_element(wrapper, "div");
            set_attr(
                &mut doc,
                child,
                "style",
                &format!("overflow:hidden;width:{width};height:50px;margin-left:-50px"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let b = rect_of(&tree, child);
            assert_eq!(b.x, rect_of(&tree, root).x);
            assert_eq!(b.y, rect_of(&tree, float).y);
            assert_eq!(b.x + b.width, rect_of(&tree, float).x);
        }
    }

    #[test]
    fn a_negative_margin_float_cannot_precede_a_forced_break() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "line-height:15px");
        doc.append_element(parent, "br");
        let float = doc.append_element(parent, "div");
        set_attr(
            &mut doc,
            float,
            "style",
            "float:left;width:20px;height:10px;margin-left:-40px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, float).y, rect_of(&tree, parent).y + 15.);
    }

    #[test]
    fn quirks_float_percentage_uses_nearest_definite_ancestor() {
        for quirks in [false, true] {
            let mut doc = dom::Document::new();
            doc.quirks_mode = quirks;
            let html = doc.append_element(doc.root(), "html");
            let body = doc.append_element(html, "body");
            let sized = doc.append_element(body, "div");
            set_attr(&mut doc, sized, "style", "height:120px");
            let auto = doc.append_element(sized, "div");
            let float = doc.append_element(auto, "div");
            set_attr(&mut doc, float, "style", "float:left;width:20px;height:50%");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, float).height, if quirks { 60. } else { 0. });
        }
    }

    #[test]
    fn unobstructed_empty_clear_does_not_enlarge_the_parent() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let parent = doc.append_element(root, "div");
        let bar = doc.append_element(parent, "div");
        set_attr(&mut doc, bar, "style", "height:12px");
        let clear = doc.append_element(parent, "div");
        set_attr(&mut doc, clear, "style", "clear:both;margin-top:40px");
        let after = doc.append_element(root, "div");
        set_attr(&mut doc, after, "style", "height:12px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, parent).height, 12.);
        assert_eq!(rect_of(&tree, after).y - rect_of(&tree, parent).y, 52.);
    }

    #[test]
    fn inherited_clearance_keeps_the_margin_inside_the_parent() {
        let mut doc = dom::Document::new();
        doc.quirks_mode = false;
        let root = doc.append_element(doc.root(), "div");
        let float = doc.append_element(root, "div");
        set_attr(
            &mut doc,
            float,
            "style",
            "float:left;width:40px;height:100px",
        );
        let wrapper = doc.append_element(root, "div");
        set_attr(&mut doc, wrapper, "style", "padding-top:1px");
        let parent = doc.append_element(wrapper, "div");
        let spacer = doc.append_element(parent, "div");
        set_attr(&mut doc, spacer, "style", "margin-bottom:49px");
        let clear = doc.append_element(parent, "div");
        set_attr(&mut doc, clear, "style", "clear:left;margin-top:98px");
        let after = doc.append_element(wrapper, "div");
        set_attr(&mut doc, after, "style", "height:50px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, parent).height, 50.);
        assert_eq!(rect_of(&tree, after).y - rect_of(&tree, float).y, 100.);
    }

    #[test]
    fn adjoining_clearance_can_be_negative() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let parent = doc.append_element(root, "div");
        let float = doc.append_element(parent, "div");
        let clear = doc.append_element(parent, "div");
        set_attr(
            &mut doc,
            float,
            "style",
            "float:left;width:50px;height:50px",
        );
        set_attr(
            &mut doc,
            clear,
            "style",
            "clear:left;margin-top:200px;height:50px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, clear).y - rect_of(&tree, float).y, 50.);
    }

    #[test]
    fn clear_after_a_fragmented_float_uses_its_final_column() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            parent,
            "style",
            "width:300px;height:100px;column-width:100px;column-gap:0",
        );
        let wrapper = doc.append_element(parent, "div");
        let float = doc.append_element(wrapper, "div");
        let clear = doc.append_element(parent, "div");
        set_attr(
            &mut doc,
            float,
            "style",
            "float:left;width:10px;height:250px",
        );
        set_attr(&mut doc, clear, "style", "clear:left;height:3px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let origin = rect_of(&tree, parent);
        let last = rect_of(&tree, clear);
        assert_eq!((last.x - origin.x, last.y - origin.y), (200., 50.));
    }

    #[test]
    fn lower_float_constrains_the_whole_line_or_independent_block() {
        for display in ["inline-block", "flow-root"] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, parent, "style", "width:400px");
            for width in [50, 100] {
                let id = doc.append_element(parent, "div");
                set_attr(
                    &mut doc,
                    id,
                    "style",
                    &format!("float:left;clear:left;width:{width}px;height:75px"),
                );
            }
            let first = doc.append_element(parent, "span");
            let second = doc.append_element(parent, "span");
            for id in [first, second] {
                set_attr(
                    &mut doc,
                    id,
                    "style",
                    &format!("display:{display};width:200px;height:50px;vertical-align:top"),
                );
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(
                rect_of(&tree, second).x - rect_of(&tree, first).x,
                50.,
                "{display}"
            );
        }
    }

    #[test]
    fn inline_edges_are_sliced_at_a_forced_break_in_inline_direction() {
        for (dir, left, right) in [("ltr", 2., 0.), ("rtl", 0., 2.)] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            let span = doc.append_element(parent, "span");
            set_attr(
                &mut doc,
                span,
                "style",
                &format!("direction:{dir};border:2px solid"),
            );
            doc.append_child(span, dom::NodeData::Text("one".into()));
            doc.append_element(span, "br");
            doc.append_child(span, dom::NodeData::Text("two".into()));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
            let runs = collect_text_box_list(&tree);
            assert_eq!(runs.len(), 2);
            let first = runs[0].dimensions.border;
            let second = runs[1].dimensions.border;
            assert_eq!((first.left, first.right), (left, right));
            assert_eq!((second.left, second.right), (right, left));
        }
    }

    #[test]
    fn html_break_clear_all_advances_the_following_line() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let float = doc.append_element(parent, "div");
        let br = doc.append_element(parent, "br");
        let text = doc.append_child(parent, dom::NodeData::Text("after".into()));
        set_attr(
            &mut doc,
            float,
            "style",
            "float:right;width:40px;height:70px",
        );
        set_attr(&mut doc, br, "clear", "ALL");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, text).y - rect_of(&tree, float).y, 70.);
    }

    #[test]
    fn percent_vertical_align_uses_final_line_height() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let first = doc.append_element(parent, "span");
        set_attr(
            &mut doc,
            first,
            "style",
            "vertical-align:+50%;line-height:40px",
        );
        let raised = doc.append_child(first, dom::NodeData::Text("a".into()));
        let next = doc.append_child(parent, dom::NodeData::Text("b".into()));
        let styles = style::cascade(&doc, &[]);
        assert_eq!(
            styles[&first].vertical_align,
            style::VerticalAlign::Percent(50.)
        );
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let baseline = |id| {
            let run = find_box(&tree, &|b| b.node == Some(id)).unwrap();
            run.dimensions.content.y + crate::flex::text_baseline(run)
        };
        assert_eq!(baseline(next) - baseline(raised), 20.);
    }

    #[test]
    fn clearing_break_ends_the_float_band_in_an_anonymous_block() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let first = doc.append_element(parent, "div");
        let br = doc.append_element(parent, "br");
        let next = doc.append_element(parent, "div");
        for id in [first, next] {
            set_attr(&mut doc, id, "style", "float:left;width:40px;height:70px");
        }
        set_attr(&mut doc, br, "style", "clear:both");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, next).y - rect_of(&tree, first).y, 70.);
        assert_eq!(rect_of(&tree, next).x, rect_of(&tree, first).x);
    }

    #[test]
    fn positioned_rtl_uses_containing_direction_and_static_parent_separately() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            parent,
            "style",
            "direction:rtl;position:relative;width:200px",
        );
        let [overflow, centered, automatic] =
            ["left:100px;right:100px;margin:auto", "left:0;right:0", ""].map(|insets| {
                let child = doc.append_element(parent, "div");
                set_attr(
                    &mut doc,
                    child,
                    "style",
                    &format!("position:absolute;direction:ltr;width:100px;{insets}"),
                );
                child
            });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let x = rect_of(&tree, parent).x;
        assert_eq!(rect_of(&tree, overflow).x, x);
        assert_eq!(rect_of(&tree, centered).x, x + 100.);
        assert_eq!(rect_of(&tree, automatic).x, x + 100.);
    }

    #[test]
    fn clear_drops_block_below_floats() {
        // A float:left followed by a clear:left block: the cleared block starts below the float.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let wrap = doc.append_element(body, "div");
        let f = doc.append_element(wrap, "div");
        let cleared = doc.append_element(wrap, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(wrap, block_style(true));
        styles.insert(
            f,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                float: style::Float::Left,
                width: Some(100.0),
                height: Some(80.0),
                ..Default::default()
            },
        );
        styles.insert(
            cleared,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                clear: style::Clear::Left,
                height: Some(20.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let fb = find_box(&root_box, &|x| x.node == Some(f))
            .unwrap()
            .dimensions
            .content;
        let cb = find_box(&root_box, &|x| x.node == Some(cleared))
            .unwrap()
            .dimensions
            .content;
        // The cleared block sits at or below the float's bottom edge.
        assert!(
            cb.y >= fb.y + fb.height - 0.01,
            "cleared.y={} float.bottom={}",
            cb.y,
            fb.y + fb.height
        );
    }

    #[test]
    fn text_wraps_to_multiple_lines_at_narrow_width() {
        // A paragraph with several words; narrow width forces wrapping.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let p = doc.append_element(body, "p");
        doc.append_child(p, dom::NodeData::Text("one two three four five six".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(p, block_style(true)); // font_size 16 default

        // word "three" = 5 chars * 16 * 0.6 = 48px. Width 60 fits ~one word per line.
        let root_box = layout_document(&doc, &styles, 60.0, 600.0, &Stub, &HashMap::new(), None);
        let pbox = find_box(&root_box, &|x| x.node == Some(p)).unwrap();
        let lines = count_boxes(pbox, &|x| matches!(x.content, BoxContent::Text(_)));
        assert!(lines > 1, "expected multiple wrapped lines, got {lines}");
        // Total height = lines * line_height(16) = lines * 20.8.
        let expected_h = lines as f32 * 16.0 * 1.3;
        assert!((pbox.dimensions.content.height - expected_h).abs() < 0.01);
    }

    #[test]
    fn ideographic_segments_are_placed_without_gaps() {
        // Breaking a CJK run into per-character segments must not insert an inter-word space
        // between them: an ideographic break is a break *opportunity*, not a separator, so on a
        // single line the run has to paint exactly as if it were never split.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let p = doc.append_element(body, "p");
        doc.append_child(p, dom::NodeData::Text("日本語".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(p, block_style(true));

        fn texts(b: &LayoutBox, out: &mut Vec<(String, f32)>) {
            if let BoxContent::Text(t) = &b.content {
                out.push((t.clone(), b.dimensions.content.width));
            }
            for c in &b.children {
                texts(c, out);
            }
        }

        // Wide enough that everything fits on one line, so only the spacing is under test. The
        // segments share a DOM node and are contiguous, so they are rejoined into a single painted
        // run — and that rejoin must not introduce separators.
        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let pbox = find_box(&root_box, &|x| x.node == Some(p)).unwrap();
        let mut boxes = Vec::new();
        texts(pbox, &mut boxes);
        assert_eq!(boxes.len(), 1, "one line, so one painted run: {boxes:?}");
        assert_eq!(
            boxes[0].0, "日本語",
            "no space may be inserted at a break opportunity"
        );
        // 3 chars * 16 * 0.6 = 28.8px. Two inserted spaces would measure 48.0.
        assert!(
            (boxes[0].1 - 28.8).abs() < 0.01,
            "run measured {}, expected 28.8 — inserted spaces widen it",
            boxes[0].1,
        );

        // Narrow enough to force wrapping: the run now breaks between ideographs, and no line may
        // pick up a space from the split either.
        let root_box = layout_document(&doc, &styles, 20.0, 600.0, &Stub, &HashMap::new(), None);
        let pbox = find_box(&root_box, &|x| x.node == Some(p)).unwrap();
        let mut boxes = Vec::new();
        texts(pbox, &mut boxes);
        assert!(boxes.len() > 1, "expected wrapping at 20px, got {boxes:?}");
        for (t, _) in &boxes {
            assert!(!t.contains(' '), "wrapped line {t:?} gained a space");
        }
        let joined: String = boxes.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(joined, "日本語", "wrapping must not drop or add characters");
    }

    #[test]
    fn a_run_that_exactly_fills_the_line_does_not_wrap() {
        // Only a segmentable run can expose this: an atomic word is placed on the line whatever its
        // width, so the fits-exactly comparison is never consulted. Once `break-all` gives every
        // character its own break opportunity, an off-by-a-hair `>=` test wraps text that measures
        // exactly the content width, and the block lays out taller than the single line it needs.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let p = doc.append_element(body, "p");
        doc.append_child(p, dom::NodeData::Text("XXXXX".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            p,
            style::ComputedStyle {
                display_block: true,
                word_break: style::WordBreak::BreakAll,
                ..Default::default()
            },
        );

        // 5 chars * 16 * 0.6 = 48.0px, so 48.0 is exactly the width the run needs.
        let root_box = layout_document(&doc, &styles, 48.0, 600.0, &Stub, &HashMap::new(), None);
        let pbox = find_box(&root_box, &|x| x.node == Some(p)).unwrap();
        let lines = count_boxes(pbox, &|x| matches!(x.content, BoxContent::Text(_)));
        assert_eq!(lines, 1, "a run that exactly fits must stay on one line");
        assert!(
            (pbox.dimensions.content.height - 16.0 * 1.3).abs() < 0.01,
            "height {} should be one line",
            pbox.dimensions.content.height,
        );

        // One pixel narrower genuinely does not fit, so it must wrap — otherwise a fix for the above
        // would just be "never wrap".
        let root_box = layout_document(&doc, &styles, 47.0, 600.0, &Stub, &HashMap::new(), None);
        let pbox = find_box(&root_box, &|x| x.node == Some(p)).unwrap();
        let lines = count_boxes(pbox, &|x| matches!(x.content, BoxContent::Text(_)));
        assert_eq!(lines, 2, "a run one pixel too wide must wrap");
    }

    #[test]
    fn zero_font_link_text_does_not_expand_the_line_bounds() {
        let mut doc = dom::Document::new();
        let p = doc.append_element(doc.root(), "p");
        doc.append_child(p, dom::NodeData::Text("icon".into()));
        let link = doc.append_element(p, "a");
        let label = doc.append_child(link, dom::NodeData::Text("hidden label".into()));
        let mut normal = block_style(true);
        normal.font_size = 16.;
        let mut hidden = block_style(false);
        hidden.font_size = 0.;
        let styles = HashMap::from([(p, normal), (link, hidden)]);
        let tree = layout_document(&doc, &styles, 80., 100., &Stub, &HashMap::new(), None);
        let run = find_box(&tree, &|b| b.node == Some(label)).unwrap();
        assert_eq!(run.dimensions.content.width, 0.);
        assert!(run.dimensions.content.x > 0.);
    }

    #[test]
    fn inline_anchor_text_box_carries_node() {
        // p > "foo " <a>"bar baz qux"</a> " end"  — the <a> wraps; its emitted line Text box(es)
        // must carry the <a>'s text node id so clicks map back to the link.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let p = doc.append_element(body, "p");
        doc.append_child(p, dom::NodeData::Text("foo ".into()));
        let a = doc.append_element(p, "a");
        let a_text = doc.append_child(a, dom::NodeData::Text("bar baz qux".into()));
        doc.append_child(p, dom::NodeData::Text(" end".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(p, block_style(true));
        // <a> is inline by default.
        styles.insert(a, style::ComputedStyle::default());

        // Narrow width forces wrapping so we exercise multi-line runs.
        let root_box = layout_document(&doc, &styles, 80.0, 600.0, &Stub, &HashMap::new(), None);
        let pbox = find_box(&root_box, &|x| x.node == Some(p)).unwrap();

        let rects = node_rects(&root_box, &doc, &styles);
        let anchor_rect = rects.get(&a.0).expect("inline anchor has geometry");
        assert!(anchor_rect.width > 0.0 && anchor_rect.height > 20.8);
        for fragment in collect_text_boxes(pbox)
            .into_iter()
            .filter(|b| b.node == Some(a_text))
        {
            let r = fragment.dimensions.border_box();
            assert!(anchor_rect.x <= r.x && anchor_rect.y <= r.y);
            assert!(anchor_rect.x + anchor_rect.width + 0.01 >= r.x + r.width);
            assert!(anchor_rect.y + anchor_rect.height + 0.01 >= r.y + r.height);
        }

        // Some emitted Text box must carry the <a>'s text node.
        let carries_a_text = count_boxes(pbox, &|x| {
            matches!(x.content, BoxContent::Text(_)) && x.node == Some(a_text)
        });
        assert!(
            carries_a_text >= 1,
            "expected at least one Text box carrying the <a>'s text node id"
        );

        // The <a>'s text boxes only contain the anchor's words (no "foo"/"end" leakage).
        for tb in collect_text_boxes(pbox) {
            if tb.node == Some(a_text) {
                if let BoxContent::Text(t) = &tb.content {
                    for w in t.split_whitespace() {
                        assert!(
                            ["bar", "baz", "qux"].contains(&w),
                            "anchor text run leaked non-anchor word: {w}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn inline_geometry_crosses_anonymous_wrappers_but_excludes_hidden_content() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let paragraph = doc.append_element(body, "p");
        doc.append_child(paragraph, dom::NodeData::Text("Before the link".into()));
        let link = doc.append_element(body, "a");
        let span = doc.append_element(link, "span");
        doc.append_child(span, dom::NodeData::Text("Visible link".into()));
        let hidden = doc.append_element(link, "span");
        doc.append_child(hidden, dom::NodeData::Text("Hidden content".into()));
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(paragraph, block_style(true));
        styles.insert(link, style::ComputedStyle::default());
        styles.insert(span, style::ComputedStyle::default());
        styles.insert(hidden, disp(style::Display::None));
        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let rects = node_rects(&root_box, &doc, &styles);
        assert_eq!(rects[&link.0], rects[&span.0]);
        assert!(rects[&link.0].width > 0.0);
        assert!(rects[&link.0].y >= rects[&paragraph.0].y + rects[&paragraph.0].height);
        assert!(!rects.contains_key(&hidden.0));
    }

    #[test]
    fn inline_link_bounds_exclude_positioned_popup_descendants() {
        for position in [style::Position::Absolute, style::Position::Fixed] {
            let mut doc = dom::Document::new();
            let body = doc.append_element(doc.root(), "body");
            let link = doc.append_element(body, "a");
            let text = doc.append_child(link, dom::NodeData::Text("Link".into()));
            let popup = doc.append_element(link, "span");
            doc.append_child(popup, dom::NodeData::Text("Popup".into()));
            let mut styles = HashMap::new();
            styles.insert(body, block_style(true));
            styles.insert(link, style::ComputedStyle::default());
            styles.insert(
                popup,
                style::ComputedStyle {
                    position,
                    left: Some(1000.0),
                    top: Some(500.0),
                    width: Some(100.0),
                    height: Some(50.0),
                    ..Default::default()
                },
            );
            let tree = layout_document(&doc, &styles, 1280.0, 900.0, &Stub, &HashMap::new(), None);
            let rects = node_rects(&tree, &doc, &styles);
            assert_eq!(rects[&link.0], rects[&text.0], "{position:?}");
            assert!(rects[&popup.0].x >= 1000.0);
        }
    }

    #[test]
    fn vertical_align_sub_super_offsets_the_run() {
        // p > "base" <sup>"hi"</sup> <sub>"lo"</sub> — the superscript run sits above the base
        // run's y, the subscript run below it.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let p = doc.append_element(body, "p");
        doc.append_child(p, dom::NodeData::Text("base".into()));
        let sup = doc.append_element(p, "sup");
        let sup_text = doc.append_child(sup, dom::NodeData::Text("hi".into()));
        let sub = doc.append_element(p, "sub");
        let sub_text = doc.append_child(sub, dom::NodeData::Text("lo".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(p, block_style(true));
        let sup_cs = style::ComputedStyle {
            vertical_align: style::VerticalAlign::Super,
            ..Default::default()
        };
        let sub_cs = style::ComputedStyle {
            vertical_align: style::VerticalAlign::Sub,
            ..Default::default()
        };
        styles.insert(sup, sup_cs);
        styles.insert(sub, sub_cs);

        let root_box = layout_document(&doc, &styles, 400.0, 600.0, &Stub, &HashMap::new(), None);
        let pbox = find_box(&root_box, &|x| x.node == Some(p)).unwrap();

        let y_of = |node: dom::NodeId| -> f32 {
            find_box(pbox, &|x| {
                matches!(x.content, BoxContent::Text(_)) && x.node == Some(node)
            })
            .unwrap()
            .dimensions
            .content
            .y
        };
        let base_y = find_box(
            pbox,
            &|x| matches!(&x.content, BoxContent::Text(t) if t == "base"),
        )
        .unwrap()
        .dimensions
        .content
        .y;
        let sup_y = y_of(sup_text);
        let sub_y = y_of(sub_text);
        assert!(
            sup_y < base_y,
            "sup run ({sup_y}) should sit above base ({base_y})"
        );
        assert!(
            sub_y > base_y,
            "sub run ({sub_y}) should sit below base ({base_y})"
        );
    }

    /// Collect references to all `Text` boxes in a subtree (DFS).
    fn collect_text_boxes(b: &LayoutBox) -> Vec<&LayoutBox> {
        let mut out = Vec::new();
        fn go<'a>(b: &'a LayoutBox, out: &mut Vec<&'a LayoutBox>) {
            if matches!(b.content, BoxContent::Text(_)) {
                out.push(b);
            }
            for c in &b.children {
                go(c, out);
            }
        }
        go(b, &mut out);
        out
    }

    #[test]
    fn display_none_produces_no_box() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let hidden = doc.append_element(body, "div");
        let shown = doc.append_element(body, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            hidden,
            style::ComputedStyle {
                display_block: true,
                display_none: true,
                ..Default::default()
            },
        );
        styles.insert(shown, block_style(true));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        assert!(find_box(&root_box, &|x| x.node == Some(hidden)).is_none());
        assert!(find_box(&root_box, &|x| x.node == Some(shown)).is_some());
    }

    #[test]
    fn anonymous_box_wraps_mixed_inline_among_blocks() {
        // body > [ text, div ] : the leading text must be wrapped in an anonymous block.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        doc.append_child(body, dom::NodeData::Text("hello".into()));
        let d = doc.append_element(body, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(d, block_style(true));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let anon = count_boxes(&root_box, &|x| matches!(x.content, BoxContent::Anonymous));
        assert_eq!(anon, 1);
    }

    #[test]
    fn deeply_nested_does_not_panic() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let mut styles = HashMap::new();
        let mut parent = doc.append_element(root, "body");
        styles.insert(parent, block_style(true));
        // A few hundred levels of nesting (more than any reasonable page) on a normal stack.
        for _ in 0..400 {
            let child = doc.append_element(parent, "div");
            styles.insert(child, block_style(true));
            parent = child;
        }
        doc.append_child(parent, dom::NodeData::Text("deep".into()));
        let _ = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
    }

    #[test]
    fn border_box_expands_content_by_padding_and_border() {
        let d = Dimensions {
            content: Rect {
                x: 10.0,
                y: 10.0,
                width: 100.0,
                height: 20.0,
            },
            padding: Edges {
                top: 5.0,
                right: 5.0,
                bottom: 5.0,
                left: 5.0,
            },
            border: Edges {
                top: 2.0,
                right: 2.0,
                bottom: 2.0,
                left: 2.0,
            },
            margin: Edges::default(),
        };
        let b = d.border_box();
        assert_eq!(b.x, 3.0);
        assert_eq!(b.width, 100.0 + 14.0);
    }

    // ----------------------------------------------------------------------------------------
    // Flex / positioning / inline-block / grid
    // ----------------------------------------------------------------------------------------

    /// A flex-container style with the given direction.
    fn flex_container(dir: style::FlexDirection) -> style::ComputedStyle {
        style::ComputedStyle {
            display: style::Display::Flex,
            display_block: true,
            flex_direction: dir,
            ..Default::default()
        }
    }

    #[test]
    fn contents_passes_flex_items_through_nested_wrappers() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        let first = doc.append_element(row, "div");
        let outer = doc.append_element(row, "div");
        let inner = doc.append_element(outer, "span");
        let item = doc.append_element(inner, "span");
        let image = doc.append_element(inner, "img");
        let last = doc.append_element(row, "div");
        set_attr(&mut doc, row, "style", "display:flex;gap:5px");
        set_attr(
            &mut doc,
            outer,
            "style",
            "display:contents;width:900px;height:800px;font-size:23px",
        );
        set_attr(&mut doc, inner, "style", "display:contents;padding:100px");
        set_attr(&mut doc, image, "style", "display:contents;width:50px");
        for id in [first, item, last] {
            set_attr(&mut doc, id, "style", "width:40px;height:20px");
        }
        let styles = style::cascade(&doc, &[]);
        assert_eq!(styles[&outer].get_property("display"), "contents");
        assert_eq!(styles[&item].display, style::Display::Block);
        assert_eq!(styles[&item].font_size, 23.);
        assert_eq!(styles[&image].display, style::Display::None);
        let tree = layout_document(&doc, &styles, 400., 300., &Stub, &HashMap::new(), None);
        for id in [outer, inner, image] {
            assert!(find_box(&tree, &|b| b.node == Some(id)).is_none());
        }
        assert_eq!(rect_of(&tree, row).height, 20.);
        assert_eq!(rect_of(&tree, item).x, 45.);
        assert_eq!(rect_of(&tree, last).x, 90.);
    }

    struct CountingMeasurer(std::cell::Cell<usize>);
    impl TextMeasurer for CountingMeasurer {
        fn text_width(&self, text: &str, px: f32, weight: f32, family: Option<&str>) -> f32 {
            self.0.set(self.0.get() + 1);
            Stub.text_width(text, px, weight, family)
        }
        fn line_height(&self, px: f32, family: Option<&str>) -> f32 {
            Stub.line_height(px, family)
        }
    }
    #[test]
    fn nested_grid_measurements_bound_table_work_and_keep_final_positions() {
        let mut doc = dom::Document::new();
        let mut styles = HashMap::new();
        let mut parent = doc.root();
        for _ in 0..9 {
            parent = doc.append_element(parent, "div");
            let mut grid = disp(style::Display::Grid);
            grid.grid_template_columns = vec![style::TrackSize::Px(200.)];
            grid.padding.left = 1.;
            styles.insert(parent, grid);
        }
        let table = doc.append_element(parent, "table");
        styles.insert(table, disp(style::Display::Table));
        let first = build_row(&mut doc, &mut styles, table, "td", &["first", "second"]);
        let next = build_row(&mut doc, &mut styles, table, "td", &["next", "last"]);
        let measure = CountingMeasurer(std::cell::Cell::new(0));
        let tree = layout_document(&doc, &styles, 600., 400., &measure, &HashMap::new(), None);
        let top = rect_of(&tree, first[0]);
        let bottom = rect_of(&tree, next[0]);
        assert!(top.x >= 9. && top.height > 0.);
        assert_eq!(top.x, bottom.x);
        assert!(bottom.y >= top.y + top.height);
        assert_eq!(rect_of(&tree, first[1]).x, rect_of(&tree, next[1]).x);
        let calls = measure.0.get();
        assert!((1..300).contains(&calls), "measured text {calls} times");
    }

    #[test]
    fn nested_flex_probes_bound_measurements_and_preserve_final_placement() {
        for wrapped in [false, true] {
            let mut doc = dom::Document::new();
            let mut parent = doc.root();
            for _ in 0..10 {
                // Block wrappers prevent adjacent flex containers from sharing a probe.
                if wrapped {
                    parent = doc.append_element(parent, "div");
                    set_attr(&mut doc, parent, "style", "width:210px;height:32px");
                }
                parent = doc.append_element(parent, "div");
                set_attr(
                    &mut doc,
                    parent,
                    "style",
                    "display:flex;width:200px;height:32px;margin-left:2px;flex-shrink:0",
                );
            }
            let leaf = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                leaf,
                "style",
                "width:100px;font-size:10px;line-height:15px",
            );
            doc.append_child(leaf, dom::NodeData::Text("hello".into()));
            let measurer = CountingMeasurer(std::cell::Cell::new(0));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 600., 400., &measurer, &HashMap::new(), None);
            let r = rect_of(&tree, leaf);
            assert_eq!((r.x, r.width, r.height), (20., 100., 32.));
            let calls = measurer.0.get();
            assert!((1..100).contains(&calls), "text measured {calls} times");
        }
    }

    #[test]
    fn flex_auto_basis_column_reserves_width_for_widest_nowrap_control() {
        for extra in ["", "min-width:0", "overflow:auto"] {
            let mut doc = dom::Document::new();
            let row = doc.append_element(doc.root(), "div");
            let copy = doc.append_element(row, "div");
            let column = doc.append_element(row, "div");
            set_attr(&mut doc, row, "style", "display:flex;width:240px");
            doc.append_child(copy, dom::NodeData::Text("word ".repeat(40)));
            set_attr(
                &mut doc,
                column,
                "style",
                &format!("display:flex;flex-direction:column;{extra}"),
            );
            for label in ["Customize", "Reject"] {
                let wrapper = doc.append_element(column, "div");
                set_attr(&mut doc, wrapper, "style", "width:100%");
                let group = doc.append_element(wrapper, "div");
                set_attr(&mut doc, group, "style", "min-width:0");
                let control = doc.append_element(group, "button");
                set_attr(
                    &mut doc,
                    control,
                    "style",
                    "display:inline-flex;white-space-collapse:collapse;text-wrap-mode:nowrap;width:100%;overflow:hidden;padding:0;border:0",
                );
                let inner = doc.append_element(control, "div");
                set_attr(
                    &mut doc,
                    inner,
                    "style",
                    "display:flex;padding:0 8px;font-size:16px",
                );
                doc.append_child(inner, dom::NodeData::Text(label.into()));
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 400., 300., &Stub, &HashMap::new(), None);
            let width = rect_of(&tree, column).width;
            let widest = Stub.text_width("Customize", 16., 400., None) + 16.;
            if extra.is_empty() {
                assert!((width - widest).abs() < 0.01, "width={width}");
            } else {
                assert!(width < widest, "{extra} width={width}");
            }
            assert!((rect_of(&tree, copy).width + width - 240.).abs() < 0.01);
        }
    }

    #[test]
    fn flex_auto_minimum_reserves_fixed_width_block_content() {
        for (extra, expected) in [
            ("", 240.),
            ("min-width:0", 1280. * 240. / 1520.),
            ("overflow:auto", 1280. * 240. / 1520.),
            ("max-width:220px", 220.),
        ] {
            let mut doc = dom::Document::new();
            let row = doc.append_element(doc.root(), "div");
            let wrapper = doc.append_element(row, "div");
            let sidebar = doc.append_element(wrapper, "div");
            let main = doc.append_element(row, "main");
            set_attr(&mut doc, row, "style", "display:flex");
            set_attr(&mut doc, wrapper, "style", extra);
            set_attr(&mut doc, sidebar, "style", "width:240px");
            set_attr(&mut doc, main, "style", "width:100%;overflow:hidden");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 1280., 800., &Stub, &HashMap::new(), None);
            let rect = rect_of(&tree, main);
            assert!((rect.x - expected).abs() < 0.01, "{extra} {rect:?}");
            assert!((rect.x + rect.width - 1280.).abs() < 0.01);
        }
    }

    #[test]
    fn zero_basis_sidebar_reserves_its_content_up_to_the_specified_width() {
        for (width, extra, expected) in [
            (250, "", 250.),
            (300, "", 252.),
            (250, "min-width:0", 0.),
            (250, "overflow:auto", 0.),
        ] {
            let mut doc = dom::Document::new();
            let row = doc.append_element(doc.root(), "div");
            let main = doc.append_element(row, "main");
            let nav = doc.append_element(row, "nav");
            let panel = doc.append_element(nav, "div");
            set_attr(
                &mut doc,
                row,
                "style",
                "display:flex;flex-direction:row-reverse",
            );
            set_attr(&mut doc, main, "style", "flex:1 1 0;min-width:0");
            set_attr(
                &mut doc,
                nav,
                "style",
                &format!("flex-basis:0;width:{width}px;{extra}"),
            );
            set_attr(
                &mut doc,
                panel,
                "style",
                "width:225px;border:1px solid;margin-right:25px",
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 1100., 800., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, nav).width, expected);
            assert_eq!(rect_of(&tree, main).x, expected);
            assert_eq!(rect_of(&tree, main).width, 1100. - expected);
        }
    }

    #[test]
    fn flex_intrinsic_text_width_includes_every_fractional_advance() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            row,
            "style",
            "display:flex;justify-content:space-between;font-size:11px;line-height:16.5px",
        );
        let label = doc.append_element(row, "span");
        doc.append_child(label, dom::NodeData::Text("stack".into()));
        let value = doc.append_element(row, "span");
        doc.append_child(
            value,
            dom::NodeData::Text("typescript · react · tailwind".into()),
        );
        let styles = style::cascade(&doc, &[]);
        for (width, lines) in [(286., 1.), (148., 2.)] {
            let root = layout_document(&doc, &styles, width, 100., &Stub, &HashMap::new(), None);
            assert_eq!(
                rect_of(&root, value).height,
                16.5 * lines,
                "row width {width}"
            );
        }
    }

    #[test]
    fn flex_track_minimum_respects_specified_width_and_shrink_opt_outs() {
        for (width, extra, expected) in [
            (400, "", 300.),
            (240, "", 240.),
            (400, "min-width:0", 180.),
            (400, "overflow:auto", 180.),
        ] {
            let mut doc = dom::Document::new();
            let outer = doc.append_element(doc.root(), "div");
            let track = doc.append_element(outer, "div");
            set_attr(
                &mut doc,
                outer,
                "style",
                "display:flex;width:180px;overflow:auto",
            );
            set_attr(
                &mut doc,
                track,
                "style",
                &format!("display:flex;width:{width}px;{extra}"),
            );
            for _ in 0..3 {
                let item = doc.append_element(track, "div");
                set_attr(&mut doc, item, "style", "width:100px;min-width:100px");
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 400., 300., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, track).width, expected, "{width} {extra}");
        }
    }

    #[test]
    fn flex_auto_minimum_keeps_nested_single_line_items_apart() {
        for (extra, expected) in [
            ("", 110.),
            ("min-width:0", 16.),
            ("overflow:auto", 16.),
            ("max-width:80px", 80.),
        ] {
            let mut doc = dom::Document::new();
            let header = doc.append_element(doc.root(), "header");
            let nav = doc.append_element(header, "nav");
            let row = doc.append_element(nav, "div");
            let first = doc.append_element(row, "div");
            let last = doc.append_element(row, "div");
            set_attr(&mut doc, header, "style", "display:flex");
            set_attr(&mut doc, nav, "style", &format!("flex:0 0 16px;{extra}"));
            set_attr(&mut doc, row, "style", "display:flex;gap:10px");
            for item in [first, last] {
                set_attr(&mut doc, item, "style", "width:50px");
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 400., 300., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, nav).width, expected, "{extra}");
            if extra.is_empty() {
                assert_eq!(rect_of(&tree, last).x - rect_of(&tree, first).x, 60.);
            }
        }
    }

    #[test]
    fn flex_list_items_keep_nonwrapping_block_links_readable() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "ul");
        set_attr(&mut doc, row, "style", "display:flex;width:80px;padding:0");
        let mut items = Vec::new();
        for label in ["About Us", "Download"] {
            let item = doc.append_element(row, "li");
            set_attr(&mut doc, item, "style", "display:list-item;list-style:none");
            let link = doc.append_element(item, "a");
            set_attr(
                &mut doc,
                link,
                "style",
                "display:block;white-space:nowrap;font-size:10px;padding:0 6px",
            );
            doc.append_child(link, dom::NodeData::Text(label.into()));
            items.push(item);
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 400., 300., &Stub, &HashMap::new(), None);
        for item in items {
            let rect = rect_of(&tree, item);
            assert!(rect.width >= 60., "{rect:?}");
        }
    }

    #[test]
    fn flex_auto_minimum_includes_nowrap_links_beside_positioned_menus() {
        let mut doc = dom::Document::new();
        let header = doc.append_element(doc.root(), "header");
        let nav = doc.append_element(header, "nav");
        let row = doc.append_element(nav, "div");
        set_attr(&mut doc, header, "style", "display:flex");
        set_attr(&mut doc, nav, "style", "flex:0 0 16px");
        set_attr(&mut doc, row, "style", "display:flex");
        let mut links = Vec::new();
        for label in ["Play", "Learn", "Watch"] {
            let item = doc.append_element(row, "div");
            let link = doc.append_element(item, "a");
            doc.append_child(link, dom::NodeData::Text(label.into()));
            let menu = doc.append_element(item, "div");
            set_attr(&mut doc, item, "style", "position:relative;margin-left:8px");
            set_attr(
                &mut doc,
                link,
                "style",
                "display:inline-flex;white-space:nowrap;padding:0 8px",
            );
            set_attr(
                &mut doc,
                menu,
                "style",
                "position:absolute;display:flex;width:500px",
            );
            links.push(link);
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 400., 300., &Stub, &HashMap::new(), None);
        for pair in links.windows(2) {
            let a = rect_of(&tree, pair[0]);
            let b = rect_of(&tree, pair[1]);
            assert!(a.width > 0. && b.x >= a.x + a.width, "{a:?} {b:?}");
        }
        assert!(rect_of(&tree, nav).width < 400.);
    }

    #[test]
    fn row_intrinsic_widths_use_item_contributions_before_flexing() {
        // At 10px the stub measures each character at 6px. The first item
        // contributes 18px or 36px, while the second cannot shrink below 40px.
        for (width, wrap, expected) in [
            ("min-content", "nowrap", 63.),
            ("max-content", "nowrap", 81.),
            ("min-content", "wrap", 40.),
            ("max-content", "wrap", 81.),
        ] {
            let mut doc = dom::Document::new();
            let row = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                row,
                "style",
                &format!(
                    "display:flex;width:{width};font-size:10px;column-gap:5px;flex-wrap:{wrap}"
                ),
            );
            let first = doc.append_element(row, "div");
            doc.append_child(first, dom::NodeData::Text("abc de".into()));
            let second = doc.append_element(row, "div");
            set_attr(&mut doc, second, "style", "flex:1 0 40px");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 500., 300., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, row).width, expected, "{width} {wrap}");
        }
    }

    #[test]
    fn floated_flex_and_static_position_share_the_preceding_block_margin() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "margin-left:8px");
        let before = doc.append_element(parent, "div");
        set_attr(&mut doc, before, "style", "height:20px;margin-bottom:15px");
        let abs = doc.append_element(parent, "div");
        set_attr(
            &mut doc,
            abs,
            "style",
            "position:absolute;width:100px;height:100px",
        );
        let row = doc.append_element(parent, "div");
        set_attr(
            &mut doc,
            row,
            "style",
            "display:flex;float:left;height:100px",
        );
        let item = doc.append_element(row, "div");
        set_attr(&mut doc, item, "style", "flex:1 0 100px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 500., 300., &Stub, &HashMap::new(), None);
        let r = rect_of(&tree, row);
        assert_eq!((r.x, r.y, r.width), (8., 35., 100.));
        assert_eq!(r, rect_of(&tree, abs));
    }

    #[test]
    fn shrink_to_fit_flex_row_respects_basis_and_minimum() {
        for (item_style, child_style, expected) in [
            ("flex:0 0 auto", "float:left;width:100px", 100.),
            ("flex:1 0 100px", "width:0", 100.),
            ("flex:0 1 100px;min-width:0", "width:200px", 100.),
            ("flex:0 0 0px;border:10px solid", "width:80px", 100.),
            (
                "flex:0 0 200px;border:10px solid;box-sizing:border-box;max-width:100px",
                "width:0",
                100.,
            ),
        ] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, parent, "style", "width:0");
            let row = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                row,
                "style",
                "display:flex;float:left;height:100px",
            );
            let item = doc.append_element(row, "div");
            set_attr(&mut doc, item, "style", item_style);
            for _ in 0..2 {
                let child = doc.append_element(item, "div");
                set_attr(&mut doc, child, "style", child_style);
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 500., 300., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, row).width, expected, "{item_style}");
        }
    }

    #[test]
    fn nested_flex_row_counts_in_flow_siblings_and_gaps() {
        let mut doc = dom::Document::new();
        let header = doc.append_element(doc.root(), "header");
        let nav = doc.append_element(header, "nav");
        let first = doc.append_element(nav, "div");
        let overlay = doc.append_element(nav, "div");
        let last = doc.append_element(nav, "div");
        set_attr(&mut doc, header, "style", "display:flex");
        set_attr(
            &mut doc,
            nav,
            "style",
            "display:flex;gap:20px;padding:0 5px",
        );
        set_attr(&mut doc, first, "style", "width:60px;margin-right:4px");
        set_attr(&mut doc, overlay, "style", "position:absolute;width:500px");
        set_attr(&mut doc, last, "style", "width:80px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 400., 300., &Stub, &HashMap::new(), None);
        let rect = |id| {
            find_box(&tree, &|b| b.node == Some(id))
                .unwrap()
                .dimensions
                .content
        };
        assert_eq!(rect(nav).width, 164.);
        assert_eq!(rect(first).width, 60.);
        assert_eq!(rect(last).x, 89.);
        assert_eq!(rect(last).width, 80.);
    }

    #[test]
    fn flex_reverse_and_safe_overflow_use_the_correct_edge() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        let child = doc.append_element(row, "div");
        for (width, alignment, css, x) in [
            (30., style::JustifyContent::FlexStart, "normal", 70.),
            (30., style::JustifyContent::FlexEnd, "flex-end", 0.),
            (130., style::JustifyContent::Center, "safe center", 0.),
        ] {
            let styles = HashMap::from([
                (
                    row,
                    style::ComputedStyle {
                        display: style::Display::Flex,
                        width: Some(100.),
                        flex_direction: style::FlexDirection::RowReverse,
                        justify_content: alignment,
                        justify_content_css: css.into(),
                        ..block_style(true)
                    },
                ),
                (
                    child,
                    style::ComputedStyle {
                        width: Some(width),
                        flex_shrink: 0.,
                        ..block_style(true)
                    },
                ),
            ]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&root, child).x - rect_of(&root, row).x, x);
        }
    }

    #[test]
    fn flex_overflow_keeps_alignment_offsets_but_not_negative_gaps() {
        use style::JustifyContent::*;
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        let first = doc.append_element(row, "div");
        let second = doc.append_element(row, "div");
        let mut styles = HashMap::new();
        for id in [first, second] {
            styles.insert(
                id,
                style::ComputedStyle {
                    width: Some(26.0),
                    height: Some(20.0),
                    flex_shrink: 0.0,
                    ..block_style(true)
                },
            );
        }
        // 56px of content in a 24px wrapper, including the explicit 4px gap.
        for (alignment, start) in [
            (Center, -16.0),
            (FlexEnd, -32.0),
            (FlexStart, 0.0),
            (SpaceBetween, 0.0),
            (SpaceAround, 0.0),
            (SpaceEvenly, 0.0),
        ] {
            styles.insert(
                row,
                style::ComputedStyle {
                    display: style::Display::Flex,
                    width: Some(24.0),
                    column_gap: 4.0,
                    justify_content: alignment,
                    ..block_style(true)
                },
            );
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let x = rect_of(&root, row).x;
            assert_eq!(rect_of(&root, first).x - x, start, "{alignment:?}");
            assert_eq!(rect_of(&root, second).x - x, start + 30., "{alignment:?}");
        }
    }

    #[test]
    fn column_auto_margin_reserves_nested_content_before_pushing_footer() {
        let mut doc = dom::Document::new();
        let page = doc.append_element(doc.root(), "div");
        let panel = doc.append_element(page, "div");
        let card = doc.append_element(panel, "div");
        let body = doc.append_element(card, "div");
        let content = doc.append_element(body, "div");
        let footer = doc.append_element(page, "footer");
        set_attr(&mut doc, panel, "style", "display:flex;margin-bottom:auto");
        set_attr(&mut doc, card, "style", "width:200px;padding:10px");
        set_attr(&mut doc, body, "style", "height:100%");
        set_attr(&mut doc, content, "style", "height:180px");
        set_attr(&mut doc, footer, "style", "height:40px;flex:none");
        for (height, footer_y) in [(400, 360.), (210, 200.)] {
            set_attr(
                &mut doc,
                page,
                "style",
                &format!("display:flex;flex-direction:column;height:{height}px"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 500., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, panel).height, 200.);
            assert_eq!(rect_of(&tree, body).height, 180.);
            assert_eq!(rect_of(&tree, footer).y, footer_y);
        }
    }

    #[test]
    fn column_auto_margins_share_space_after_sizing_and_before_justification() {
        let mut doc = dom::Document::new();
        let column = doc.append_element(doc.root(), "div");
        let panel = doc.append_element(column, "main");
        let footer = doc.append_element(column, "footer");
        set_attr(&mut doc, footer, "style", "height:40px;flex:none");
        for (height, margin, top, bottom, footer_y) in [
            (400, "100px auto auto", 100., 170., 360.),
            (400, "auto", 135., 135., 360.),
            (130, "auto", 0., 0., 90.),
            (110, "auto", 0., 0., 80.),
        ] {
            set_attr(
                &mut doc,
                column,
                "style",
                &format!(
                    "display:flex;flex-direction:column;gap:10px;height:{height}px;justify-content:center"
                ),
            );
            set_attr(
                &mut doc,
                panel,
                "style",
                &format!("width:100px;height:80px;flex:none;margin:{margin}"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 500., &Stub, &HashMap::new(), None);
            let item = find_box(&tree, &|b| b.node == Some(panel)).unwrap();
            assert_eq!(item.used_margins, Some([top, 100., bottom, 100.]));
            let offset = if height < 130 { -10. } else { 0. };
            assert_eq!(rect_of(&tree, panel).y, top + offset);
            assert_eq!(rect_of(&tree, footer).y, footer_y);
        }
    }

    #[test]
    fn row_auto_margins_absorb_positive_space_before_justification() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        let a = doc.append_element(row, "div");
        let b = doc.append_element(row, "div");
        let c = doc.append_element(row, "div");
        set_attr(
            &mut doc,
            row,
            "style",
            "display:flex;justify-content:center;gap:10px",
        );
        for id in [a, c] {
            set_attr(&mut doc, id, "style", "width:40px;flex-shrink:0");
        }
        for (rule, x) in [("margin-left:auto", 210.), ("margin:0 auto", 130.)] {
            set_attr(
                &mut doc,
                b,
                "style",
                &format!("width:40px;flex-shrink:0;{rule}"),
            );
            let styles = style::cascade(&doc, &[]);
            let wide = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&wide, a).x, 0.);
            assert_eq!(rect_of(&wide, b).x, x);
            assert_eq!(rect_of(&wide, c).x, 260.);
            let narrow = layout_document(&doc, &styles, 120., 200., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&narrow, b).x, 40.);
        }
    }

    #[test]
    fn flex_row_space_between_anchors_first_and_last() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let c = doc.append_element(body, "div");
        let a = doc.append_element(c, "div");
        let b = doc.append_element(c, "div");
        let d = doc.append_element(c, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            c,
            style::ComputedStyle {
                display: style::Display::Flex,
                display_block: true,
                width: Some(300.0),
                justify_content: style::JustifyContent::SpaceBetween,
                ..Default::default()
            },
        );
        let item = |w: f32| style::ComputedStyle {
            display: style::Display::Block,
            display_block: true,
            width: Some(w),
            height: Some(20.0),
            ..Default::default()
        };
        styles.insert(a, item(50.0));
        styles.insert(b, item(50.0));
        styles.insert(d, item(50.0));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();
        let dbox = find_box(&root_box, &|x| x.node == Some(d)).unwrap();
        let cbox = find_box(&root_box, &|x| x.node == Some(c)).unwrap();
        // First item at the container's left content edge.
        assert!((abox.dimensions.content.x - cbox.dimensions.content.x).abs() < 0.01);
        // Last item's right edge flush with the container's right content edge.
        let last_right = dbox.dimensions.content.x + dbox.dimensions.content.width;
        let cont_right = cbox.dimensions.content.x + 300.0;
        assert!(
            (last_right - cont_right).abs() < 0.01,
            "last_right={last_right} cont_right={cont_right}"
        );
    }

    #[test]
    fn nested_flex_image_percentage_height_transfers_to_auto_width() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        let brand = doc.append_element(row, "div");
        let logo = doc.append_element(brand, "img");
        let next = doc.append_element(row, "div");
        set_attr(&mut doc, row, "style", "display:flex;align-items:center");
        set_attr(
            &mut doc,
            brand,
            "style",
            "display:flex;box-sizing:border-box;height:64px;padding:8px 0;align-items:center",
        );
        set_attr(
            &mut doc,
            logo,
            "style",
            "height:100%;width:auto;max-width:100%",
        );
        set_attr(&mut doc, next, "style", "width:40px");
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(
            &doc,
            &styles,
            800.,
            600.,
            &Stub,
            &HashMap::from([(logo, (512., 256.))]),
            None,
        );
        let r = rect_of(&root, logo);
        assert_eq!((r.width, r.height, r.y), (96., 48., 8.));
        assert_eq!(rect_of(&root, next).x, 96.);
    }

    #[test]
    fn flex_row_respects_button_minimum_and_border_box_height() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        let button = doc.append_element(row, "button");
        doc.append_child(button, dom::NodeData::Text("Install".into()));
        let link = doc.append_element(row, "a");
        set_attr(&mut doc, row, "style", "display:flex;align-items:center");
        set_attr(
            &mut doc,
            button,
            "style",
            "min-height:44px;border:0;padding:0;line-height:20px",
        );
        set_attr(
            &mut doc,
            link,
            "style",
            "box-sizing:border-box;height:52px;border:1px solid; padding:3px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 400., 300., &Stub, &HashMap::new(), None);
        let get = |id| find_box(&tree, &|b| b.node == Some(id)).unwrap();
        assert_eq!(get(link).dimensions.border_box().height, 52.);
        assert_eq!(get(button).dimensions.content.height, 44.);
        assert_eq!(
            collect_text_box_list(get(button))[0].dimensions.content.y,
            16.
        );
    }

    #[test]
    fn flex_grow_expands_middle_child() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let c = doc.append_element(body, "div");
        let a = doc.append_element(c, "div");
        let b = doc.append_element(c, "div");
        let d = doc.append_element(c, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            c,
            style::ComputedStyle {
                display: style::Display::Flex,
                display_block: true,
                width: Some(300.0),
                ..Default::default()
            },
        );
        let fixed = style::ComputedStyle {
            display: style::Display::Block,
            display_block: true,
            width: Some(50.0),
            ..Default::default()
        };
        styles.insert(a, fixed.clone());
        styles.insert(
            b,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                flex_grow: 1.0,
                flex_basis: Some(0.0),
                ..Default::default()
            },
        );
        styles.insert(d, fixed);

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let bbox = find_box(&root_box, &|x| x.node == Some(b)).unwrap();
        // free = 300 - 50 - 50 - 0(basis) = 200, all goes to b.
        assert!(
            (bbox.dimensions.content.width - 200.0).abs() < 0.01,
            "got {}",
            bbox.dimensions.content.width
        );
    }

    #[test]
    fn logical_auto_margins_center_in_blocks_and_columns() {
        for display in ["block", "flex"] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            let child = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                parent,
                "style",
                &format!("display:{display};flex-direction:column;width:400px"),
            );
            for (margin, x) in [
                ("auto", 100.),
                ("auto 20px", 180.),
                ("auto; margin-inline:12px", 12.),
            ] {
                set_attr(
                    &mut doc,
                    child,
                    "style",
                    &format!("width:50%;margin-inline:{margin}"),
                );
                let styles = style::cascade(&doc, &[]);
                let tree = layout_document(&doc, &styles, 400., 300., &Stub, &HashMap::new(), None);
                let rect = find_box(&tree, &|b| b.node == Some(child))
                    .unwrap()
                    .dimensions
                    .content;
                assert_eq!((rect.x, rect.width), (x, 200.), "{display} {margin}");
            }
        }
    }

    #[test]
    fn column_flex_constrains_width_before_alignment_and_wrapping() {
        for (rule, x, width) in [
            ("width:100%;max-width:160px;align-self:center", 70., 160.),
            ("max-width:50%", 0., 150.),
            ("width:30px;min-width:100px;align-self:flex-end", 200., 100.),
            ("width:100%;max-width:120px;margin-inline:auto", 90., 120.),
        ] {
            let mut doc = dom::Document::new();
            let col = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                col,
                "style",
                "display:flex;flex-direction:column;width:300px",
            );
            let item = doc.append_element(col, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("box-sizing:border-box;padding:0 10px;font-size:10px;{rule}"),
            );
            doc.append_child(
                item,
                dom::NodeData::Text("one two three four five six seven eight".into()),
            );
            let next = doc.append_element(col, "div");
            set_attr(&mut doc, next, "style", "height:10px");
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let r = rect_of(&root, item);
            assert_eq!((r.x, r.width), (x, width), "{rule}");
            assert!(
                r.height > 12. && rect_of(&root, next).y >= r.y + r.height,
                "{rule} {r:?}"
            );
        }
    }

    #[test]
    fn measured_column_header_leaves_remaining_height_for_scrollports() {
        let mut doc = dom::Document::new();
        let column = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            column,
            "style",
            "display:flex;flex-direction:column;height:200px",
        );
        let header = doc.append_element(column, "div");
        set_attr(
            &mut doc,
            header,
            "style",
            "display:flex;flex-direction:column;flex-shrink:0;max-height:100px",
        );
        let label = doc.append_element(header, "div");
        set_attr(&mut doc, label, "style", "height:30px;flex-shrink:0");
        let results = doc.append_element(header, "div");
        let contents = doc.append_element(column, "div");
        for id in [results, contents] {
            set_attr(&mut doc, id, "style", "overflow:auto;flex-grow:1");
            let list = doc.append_element(id, "div");
            set_attr(&mut doc, list, "style", "height:500px");
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, header).height, 100.);
        assert_eq!(rect_of(&tree, results).height, 70.);
        assert_eq!(rect_of(&tree, contents).y, 100.);
        assert_eq!(rect_of(&tree, contents).height, 100.);
    }

    #[test]
    fn column_image_ratio_is_an_automatic_minimum_until_overridden() {
        for (extra, height) in [("", 150.), ("min-height:0", 100.), ("overflow:auto", 100.)] {
            let mut doc = dom::Document::new();
            let col = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                col,
                "style",
                "display:flex;flex-direction:column;width:300px;height:300px",
            );
            let img = doc.append_element(col, "img");
            set_attr(
                &mut doc,
                img,
                "style",
                &format!("width:100%;aspect-ratio:2;{extra}"),
            );
            let body = doc.append_element(col, "article");
            set_attr(&mut doc, body, "style", "height:100%");
            let styles = style::cascade(&doc, &[]);
            let images = HashMap::from([(img, (300., 150.))]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &images, None);
            assert_eq!(rect_of(&root, img).height, height, "{extra}");
            assert_eq!(rect_of(&root, body).height, 300. - height, "{extra}");
        }
    }

    #[test]
    fn column_scrollport_counts_preserved_lines_before_flex_shrink() {
        for (text, height, expected) in [
            ("one\ntwo\nthree\n", 100, 60.),
            ("one\n\nthree", 100, 60.),
            ("one\ntwo\nthree", 40, 40.),
        ] {
            let mut doc = dom::Document::new();
            let col = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                col,
                "style",
                &format!("display:flex;flex-direction:column;height:{height}px"),
            );
            let item = doc.append_element(col, "pre");
            set_attr(
                &mut doc,
                item,
                "style",
                "margin:0;overflow:auto;line-height:20px",
            );
            let span = doc.append_element(item, "span");
            doc.append_child(span, dom::NodeData::Text(text.into()));
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&root, item).height, expected, "{text:?}");
        }
    }

    #[test]
    fn auto_height_flex_row_measures_percentage_wrapper_from_content() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        let item = doc.append_element(row, "div");
        let wrapper = doc.append_element(item, "div");
        let card = doc.append_element(wrapper, "article");
        doc.append_child(card, dom::NodeData::Text("Preview".into()));
        let sibling = doc.append_element(row, "div");
        let fill = doc.append_element(sibling, "div");
        set_attr(&mut doc, sibling, "style", "width:50%");
        set_attr(&mut doc, fill, "style", "height:100%");
        let next = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, row, "style", "display:flex;flex-wrap:wrap");
        set_attr(&mut doc, item, "style", "width:50%");
        set_attr(&mut doc, wrapper, "style", "height:100%");
        set_attr(&mut doc, card, "style", "height:280px");
        set_attr(&mut doc, next, "style", "height:30px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, row).height, 280.);
        assert_eq!(rect_of(&tree, wrapper).height, 280.);
        assert_eq!(rect_of(&tree, fill).height, 280.);
        assert_eq!(rect_of(&tree, next).y, 280.);
    }

    #[test]
    fn flex_column_stacks_vertically() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let c = doc.append_element(body, "div");
        let a = doc.append_element(c, "div");
        let b = doc.append_element(c, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(c, flex_container(style::FlexDirection::Column));
        let item = |h: f32| style::ComputedStyle {
            display: style::Display::Block,
            display_block: true,
            height: Some(h),
            width: Some(40.0),
            ..Default::default()
        };
        styles.insert(a, item(30.0));
        styles.insert(b, item(50.0));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();
        let bbox = find_box(&root_box, &|x| x.node == Some(b)).unwrap();
        assert!(bbox.dimensions.content.y > abox.dimensions.content.y);
        // b stacks directly below a (a height 30).
        assert!((bbox.dimensions.content.y - (abox.dimensions.content.y + 30.0)).abs() < 0.01);
    }

    #[test]
    fn responsive_iframes_use_the_authored_ratio_after_percentage_sizing() {
        for display in ["inline", "block"] {
            for (css, expected) in [
                ("width:100%;aspect-ratio:var(--video)", (640., 360.)),
                ("width:100%;aspect-ratio:auto 16/9", (640., 360.)),
                ("width:100%;max-width:320px;aspect-ratio:16/9", (320., 180.)),
                ("width:100%;height:210px;aspect-ratio:16/9", (640., 210.)),
                ("width:100%", (640., 150.)),
                ("height:50%;aspect-ratio:16/9", (320., 180.)),
                (
                    "width:100%;box-sizing:border-box;border:4px solid;aspect-ratio:16/9",
                    (632., 352.),
                ),
            ] {
                let mut doc = dom::Document::new();
                let host = doc.append_element(doc.root(), "div");
                set_attr(
                    &mut doc,
                    host,
                    "style",
                    "width:640px;height:360px;--video:16 / 9",
                );
                let frame = doc.append_element(host, "iframe");
                set_attr(
                    &mut doc,
                    frame,
                    "style",
                    &format!("display:{display};border:0;{css}"),
                );
                let styles = style::cascade(&doc, &[]);
                let tree =
                    layout_document(&doc, &styles, 1280., 800., &Stub, &HashMap::new(), None);
                let rect = find_box(&tree, &|b| b.node == Some(frame))
                    .unwrap()
                    .dimensions
                    .content;
                assert_eq!((rect.width, rect.height), expected, "{display} {css}");
            }
        }
    }

    #[test]
    fn responsive_frame_constrains_its_viewport_without_scaling_the_height() {
        for display in ["inline", "block"] {
            let mut doc = dom::Document::new();
            let host = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, host, "style", "width:416px");
            let frame = doc.append_element(host, "iframe");
            set_attr(&mut doc, frame, "width", "0");
            set_attr(&mut doc, frame, "height", "544");
            set_attr(
                &mut doc,
                frame,
                "style",
                &format!("display:{display};width:0;border:0;min-width:100%!important"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 1280., 800., &Stub, &HashMap::new(), None);
            let rect = find_box(&tree, &|b| b.node == Some(frame))
                .unwrap()
                .dimensions
                .content;
            assert_eq!((rect.width, rect.height), (416., 544.), "{display}");
        }
    }

    #[test]
    fn flex_item_reserves_space_for_wrapped_svg() {
        for nested in [false, true] {
            let mut doc = dom::Document::new();
            let bar = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, bar, "style", "display:flex;gap:8px");
            let logo = doc.append_element(bar, "div");
            let host = if nested {
                doc.append_element(logo, "span")
            } else {
                logo
            };
            let svg = doc.append_element(host, "svg");
            let label = doc.append_element(bar, "div");
            doc.append_child(label, dom::NodeData::Text("Company".into()));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(
                &doc,
                &styles,
                400.,
                100.,
                &Stub,
                &HashMap::from([(svg, (90., 20.))]),
                None,
            );
            let rect = |id| {
                find_box(&tree, &|b| b.node == Some(id))
                    .unwrap()
                    .dimensions
                    .content
            };
            assert_eq!(rect(logo).width, 90., "nested={nested}");
            assert_eq!(rect(label).x, rect(svg).x + 98., "nested={nested}");
        }
    }

    #[test]
    fn size_contained_image_has_independent_intrinsic_dimensions() {
        for (width, expected) in [("auto", 80.), ("120px", 120.), ("50%", 200.)] {
            let mut doc = dom::Document::new();
            let img = doc.append_element(doc.root(), "img");
            set_attr(
                &mut doc,
                img,
                "style",
                &format!(
                    "display:block;contain:size;contain-intrinsic-size:80px 60px;width:{width}"
                ),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(
                &doc,
                &styles,
                400.,
                100.,
                &Stub,
                &HashMap::from([(img, (320., 180.))]),
                None,
            );
            let item = find_box(&tree, &|b| b.node == Some(img)).unwrap();
            assert_eq!(
                (
                    item.dimensions.content.width,
                    item.dimensions.content.height
                ),
                (expected, 60.)
            );
        }
    }

    #[test]
    fn image_contributions_follow_flow_and_include_margins() {
        for (display, expected) in [("inline", 58.), ("inline-block", 58.), ("block", 29.)] {
            let mut doc = dom::Document::new();
            let bar = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, bar, "style", "display:flex");
            let group = doc.append_element(bar, "div");
            let mut sizes = HashMap::new();
            for position in ["static", "static", "absolute"] {
                let img = doc.append_element(group, "img");
                set_attr(
                    &mut doc,
                    img,
                    "style",
                    &format!("display:{display};position:{position};margin-right:5px"),
                );
                sizes.insert(img, (24., 24.));
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 400., 100., &Stub, &sizes, None);
            let item = find_box(&tree, &|b| b.node == Some(group)).unwrap();
            assert_eq!(item.dimensions.content.width, expected, "{display}");
        }
    }

    #[test]
    fn flex_button_centers_text_and_intrinsic_icon_as_separate_items() {
        let mut doc = dom::Document::new();
        let link = doc.append_element(doc.root(), "a");
        set_attr(
            &mut doc,
            link,
            "style",
            "display:flex;width:120px;height:40px;justify-content:center;align-items:center;gap:10px;font-size:10px",
        );
        doc.append_child(link, dom::NodeData::Text(" ".into()));
        let icon = doc.append_element(link, "svg");
        doc.append_child(link, dom::NodeData::Text("Quickstart".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(
            &doc,
            &styles,
            400.,
            300.,
            &Stub,
            &HashMap::from([(icon, (20., 20.))]),
            None,
        );
        let link = find_box(&tree, &|b| b.node == Some(link)).unwrap();
        assert_eq!(link.children.len(), 2);
        let image = link.children[0].dimensions.content;
        assert_eq!(
            (image.x, image.y, image.width, image.height),
            (15., 10., 20., 20.)
        );
        let label = collect_text_box_list(link)[0].dimensions.content;
        assert!((label.x - 45.).abs() < 0.01);
        assert!((label.width - 60.).abs() < 0.01);
    }

    #[test]
    fn flex_align_items_center_centers_cross_axis() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let c = doc.append_element(body, "div");
        let a = doc.append_element(c, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            c,
            style::ComputedStyle {
                display: style::Display::Flex,
                display_block: true,
                width: Some(300.0),
                height: Some(100.0),
                align_items: style::AlignItems::Center,
                ..Default::default()
            },
        );
        styles.insert(
            a,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                width: Some(50.0),
                height: Some(20.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let cbox = find_box(&root_box, &|x| x.node == Some(c)).unwrap();
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();
        // Centered: a.y should be container.y + (100 - 20)/2 = +40.
        let expected_y = cbox.dimensions.content.y + 40.0;
        assert!(
            (abox.dimensions.content.y - expected_y).abs() < 0.01,
            "a.y={} expected {}",
            abox.dimensions.content.y,
            expected_y
        );
    }

    #[test]
    fn relative_inline_positions_absolute_descendants_of_atomic_children() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            parent,
            "style",
            "font:10px/1 serif;position:relative",
        );
        doc.append_child(parent, dom::NodeData::Text("AB".into()));
        let span = doc.append_element(parent, "span");
        set_attr(
            &mut doc,
            span,
            "style",
            "position:relative;border:1px solid",
        );
        doc.append_child(span, dom::NodeData::Text("C".into()));
        let item = doc.append_element(span, "span");
        set_attr(
            &mut doc,
            item,
            "style",
            "display:inline-block;width:30px;height:5px",
        );
        let abs = doc.append_element(item, "div");
        set_attr(
            &mut doc,
            abs,
            "style",
            "position:absolute;left:0;top:0;width:5px;height:5px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, abs).x, rect_of(&tree, span).x + 1.);
        assert_eq!(rect_of(&tree, abs).y, rect_of(&tree, span).y + 1.);
    }

    #[test]
    fn positioned_image_does_not_split_text_from_an_atomic_inline() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "font:20px/1 serif");
        let first = doc.append_element(parent, "span");
        set_attr(
            &mut doc,
            first,
            "style",
            "display:inline-block;width:30px;height:40px;margin-bottom:10px",
        );
        let image = doc.append_element(parent, "img");
        set_attr(
            &mut doc,
            image,
            "style",
            "position:absolute;top:4px;width:5px;height:80px",
        );
        let text = doc.append_child(parent, dom::NodeData::Text("abc".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, image).x, 30.);
        assert_eq!(rect_of(&tree, text).x, 30.);
        assert_eq!(rect_of(&tree, parent).height, 54.);
    }

    #[test]
    fn body_flow_sets_the_viewport_edge_and_collapses_horizontal_margins() {
        use style::WritingMode::{VerticalLr, VerticalRl};
        for (flow, first_x, next_x) in [(VerticalLr, 16., 72.), (VerticalRl, 744., 628.)] {
            let mut doc = dom::Document::new();
            let html = doc.append_element(doc.root(), "html");
            let body = doc.append_element(html, "body");
            let first = doc.append_element(body, "p");
            let next = doc.append_element(body, "div");
            let vertical = |width| style::ComputedStyle {
                writing_mode: flow,
                display: style::Display::Block,
                width,
                ..block_style(true)
            };
            let mut body_style = vertical(None);
            body_style.margin.left = 8.;
            body_style.margin.right = 8.;
            let mut paragraph = vertical(Some(40.));
            paragraph.margin.left = 16.;
            paragraph.margin.right = 16.;
            let styles = HashMap::from([
                (
                    html,
                    style::ComputedStyle {
                        display: style::Display::Block,
                        ..block_style(true)
                    },
                ),
                (body, body_style),
                (first, paragraph),
                (next, vertical(Some(100.))),
            ]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&root, first).x, first_x, "{flow:?}");
            assert_eq!(rect_of(&root, next).x, next_x, "{flow:?}");
        }
    }

    #[test]
    fn vertical_floats_pack_then_wrap_toward_block_end() {
        for (mode, delta) in [("vertical-rl", -40.), ("vertical-lr", 40.)] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                parent,
                "style",
                &format!("width:100px;height:90px;writing-mode:{mode}"),
            );
            let children: Vec<_> = (0..3)
                .map(|_| {
                    let child = doc.append_element(parent, "div");
                    set_attr(
                        &mut doc,
                        child,
                        "style",
                        "float:left;width:40px;height:40px",
                    );
                    child
                })
                .collect();
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let first = rect_of(&root, children[0]);
            let second = rect_of(&root, children[1]);
            let third = rect_of(&root, children[2]);
            assert_eq!((second.x, second.y), (first.x, first.y + 40.));
            assert_eq!((third.x, third.y), (first.x + delta, first.y));
        }
    }

    #[test]
    fn vertical_table_progression_uses_the_table_axes() {
        for (mode, direction, row_delta, col_delta) in [
            ("vertical-rl", "ltr", -30., 20.),
            ("vertical-lr", "rtl", 30., -20.),
            ("sideways-lr", "ltr", 30., -20.),
        ] {
            let mut doc = dom::Document::new();
            let table = doc.append_element(doc.root(), "table");
            set_attr(
                &mut doc,
                table,
                "style",
                &format!("writing-mode:{mode};direction:{direction};border-spacing:0"),
            );
            let mut cells = Vec::new();
            for _ in 0..2 {
                let row = doc.append_element(table, "tr");
                for _ in 0..2 {
                    let cell = doc.append_element(row, "td");
                    set_attr(&mut doc, cell, "style", "width:30px;height:20px;padding:0");
                    cells.push(cell);
                }
            }
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let origin = rect_of(&root, cells[0]);
            assert_eq!(rect_of(&root, cells[1]).y - origin.y, col_delta, "{mode}");
            assert_eq!(rect_of(&root, cells[2]).x - origin.x, row_delta, "{mode}");
        }
    }

    #[test]
    fn vertical_table_caption_sits_on_the_logical_block_edge() {
        for (flow, side, offset) in [
            ("vertical-rl", "top", 30.),
            ("vertical-lr", "bottom", 30.),
            ("vertical-rl", "bottom", -20.),
            ("vertical-lr", "top", -20.),
        ] {
            let mut doc = dom::Document::new();
            let table = doc.append_element(doc.root(), "table");
            set_attr(
                &mut doc,
                table,
                "style",
                &format!("writing-mode:{flow};caption-side:{side};border-spacing:0"),
            );
            let caption = doc.append_element(table, "caption");
            set_attr(&mut doc, caption, "style", "width:20px;height:40px");
            let row = doc.append_element(table, "tr");
            let cell = doc.append_element(row, "td");
            set_attr(&mut doc, cell, "style", "width:30px;height:40px;padding:0");
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let cap = rect_of(&root, caption);
            let td = rect_of(&root, cell);
            assert_eq!((cap.x - td.x, cap.y - td.y), (offset, 0.), "{flow} {side}");
        }
    }

    #[test]
    fn vertical_ch_uses_zero_advance_or_upright_em() {
        for (orientation, expected) in [("mixed", 60.), ("upright", 100.)] {
            let mut doc = dom::Document::new();
            let item = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, item, "style", &format!("writing-mode:vertical-rl;text-orientation:{orientation};font-size:20px;height:8ch;max-height:5ch"));
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&root, item).height, expected);
        }
    }

    #[test]
    fn vertical_lines_preserve_runs_and_indent_at_inline_start() {
        use style::WritingMode::{SidewaysLr, VerticalLr, VerticalRl};
        for (flow, first_y, second_y, rotation) in [
            (VerticalRl, 10., 22., GlyphRotation::Clockwise),
            (VerticalLr, 10., 22., GlyphRotation::Clockwise),
            (SidewaysLr, 78., 66., GlyphRotation::Counterclockwise),
        ] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            doc.append_child(parent, dom::NodeData::Text("A".into()));
            let span = doc.append_element(parent, "span");
            doc.append_child(span, dom::NodeData::Text("B".into()));
            let common = style::ComputedStyle {
                writing_mode: flow,
                font_size: 20.,
                line_height: Some(20.),
                ..Default::default()
            };
            let mut block = common.clone();
            block.display = style::Display::Block;
            block.display_block = true;
            block.height = Some(100.);
            block.width = Some(40.);
            block.text_indent = style::InsetValue::Percent(10.);
            let styles = HashMap::from([(parent, block), (span, common)]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            for (text, y) in [("A", first_y), ("B", second_y)] {
                let run = find_box(
                    &root,
                    &|b| matches!(&b.content,BoxContent::Text(s) if s == text),
                )
                .unwrap();
                assert_eq!(run.glyph_rotation, rotation);
                let rect = run.dimensions.content;
                assert_eq!((rect.y, rect.width, rect.height), (y, 20., 12.), "{flow:?}");
            }
        }
    }

    #[test]
    fn absolute_static_position_follows_the_last_line_in_parent_flow() {
        use style::Direction::{Ltr, Rtl};
        use style::WritingMode::{HorizontalTb, VerticalLr, VerticalRl};
        struct Square;
        impl TextMeasurer for Square {
            fn text_width(&self, text: &str, px: f32, _: f32, _: Option<&str>) -> f32 {
                text.chars().count() as f32 * px
            }
            fn line_height(&self, px: f32, _: Option<&str>) -> f32 {
                px
            }
        }
        for (flow, direction, child_flow, x, y) in [
            (VerticalLr, Ltr, VerticalLr, 80., 160.),
            (VerticalRl, Ltr, VerticalRl, 160., 160.),
            (VerticalRl, Rtl, VerticalRl, 160., 80.),
            (HorizontalTb, Ltr, VerticalLr, 160., 80.),
            (HorizontalTb, Rtl, VerticalRl, 80., 80.),
            (HorizontalTb, Ltr, HorizontalTb, 160., 80.),
        ] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            doc.append_child(parent, dom::NodeData::Text("1 2 34".into()));
            let child = doc.append_element(parent, "span");
            doc.append_child(child, dom::NodeData::Text("X".into()));
            let parent_style = style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                position: style::Position::Relative,
                width: Some(320.),
                height: Some(320.),
                writing_mode: flow,
                direction,
                font_size: 80.,
                line_height: Some(80.),
                ..Default::default()
            };
            let child_style = style::ComputedStyle {
                position: style::Position::Absolute,
                writing_mode: child_flow,
                direction,
                font_size: 80.,
                line_height: Some(80.),
                ..Default::default()
            };
            let styles = HashMap::from([(parent, parent_style), (child, child_style)]);
            let root = layout_document(&doc, &styles, 800., 600., &Square, &HashMap::new(), None);
            let abs = find_box(&root, &|b| b.node == Some(child)).unwrap();
            let r = abs.dimensions.border_box();
            assert_eq!(
                (r.x, r.y, r.width, r.height),
                (x, y, 80., 80.),
                "{flow:?} {direction:?}"
            );
            assert_eq!(abs.used_insets, Some([y, 240. - x, 240. - y, x]));
        }
    }

    #[test]
    fn absolute_child_offsets_from_positioned_parent_padding_box() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let parent = doc.append_element(body, "div");
        let child = doc.append_element(parent, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            parent,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                position: style::Position::Relative,
                width: Some(400.0),
                height: Some(300.0),
                padding: style::Edges::all(10.0),
                ..Default::default()
            },
        );
        styles.insert(
            child,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                position: style::Position::Absolute,
                width: Some(50.0),
                height: Some(50.0),
                top: Some(10.0),
                left: Some(20.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let pbox = find_box(&root_box, &|x| x.node == Some(parent)).unwrap();
        let cbox = find_box(&root_box, &|x| x.node == Some(child)).unwrap();
        let pad = pbox.dimensions.padding_box();
        // Child border-box origin = parent padding-box + (left, top).
        let cb = cbox.dimensions.border_box();
        assert!(
            (cb.x - (pad.x + 20.0)).abs() < 0.01,
            "cb.x={} pad.x={}",
            cb.x,
            pad.x
        );
        assert!(
            (cb.y - (pad.y + 10.0)).abs() < 0.01,
            "cb.y={} pad.y={}",
            cb.y,
            pad.y
        );
    }

    #[test]
    fn absolute_flex_child_static_position_follows_justify_and_align() {
        // An abspos child of a flex container with no insets takes its static position from the
        // container's justify-content (main) + the child's align-self (cross): both `center` → the
        // child's border box is centered in the container.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let flex = doc.append_element(body, "div");
        let item = doc.append_element(flex, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            flex,
            style::ComputedStyle {
                display: style::Display::Flex,
                position: style::Position::Relative,
                width: Some(800.0),
                height: Some(600.0),
                justify_content: style::JustifyContent::Center,
                ..Default::default()
            },
        );
        styles.insert(
            item,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                position: style::Position::Absolute,
                width: Some(140.0),
                height: Some(60.0),
                align_self: style::AlignSelf::Center,
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let ibox = find_box(&root_box, &|x| x.node == Some(item)).unwrap();
        let bb = ibox.dimensions.border_box();
        assert!((bb.x - 330.0).abs() < 0.5, "x={} (want 330)", bb.x); // (800-140)/2
        assert!((bb.y - 270.0).abs() < 0.5, "y={} (want 270)", bb.y); // (600-60)/2
    }

    #[test]
    fn fieldset_legend_offsets_content_into_the_border() {
        // A `<legend>` is laid out in the fieldset's block-start border; the following content is
        // pushed down by however much the legend exceeds the border (legend 20 over border 10 → +10).
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let fs = doc.append_element(body, "fieldset");
        let legend = doc.append_element(fs, "legend");
        let content = doc.append_element(fs, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            fs,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                width: Some(200.0),
                border: style::Edges::all(10.0),
                ..Default::default()
            },
        );
        styles.insert(
            legend,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                height: Some(20.0),
                ..Default::default()
            },
        );
        styles.insert(
            content,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                height: Some(30.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let fbox = find_box(&root_box, &|x| x.node == Some(fs)).unwrap();
        let cbox = find_box(&root_box, &|x| x.node == Some(content)).unwrap();
        // Content border-box top = fieldset content-box top (border 10) + (legend 20 − border 10) = +20.
        let want = fbox.dimensions.content.y + 10.0;
        assert!(
            (cbox.dimensions.border_box().y - want).abs() < 0.5,
            "content y={} (want {want})",
            cbox.dimensions.border_box().y
        );
    }

    #[test]
    fn scroll_container_flex_baseline_clamps_to_border_box() {
        // A baseline-aligned scroll-container flex item (explicit height) whose content is pushed far
        // out of view by a negative margin must not drag its baseline outside its border box: the
        // clamp keeps it bounded, so the item's own offset stays small instead of ~220px down.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let flex = doc.append_element(body, "div");
        let a = doc.append_element(flex, "div");
        let b = doc.append_element(flex, "div");
        let bchild = doc.append_element(b, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            flex,
            style::ComputedStyle {
                display: style::Display::Flex,
                align_items: style::AlignItems::Baseline,
                width: Some(300.0),
                height: Some(300.0),
                ..Default::default()
            },
        );
        styles.insert(
            a,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                height: Some(30.0),
                ..Default::default()
            },
        );
        styles.insert(
            b,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                height: Some(50.0),
                overflow_scrollport: true, // overflow: hidden → scroll container
                ..Default::default()
            },
        );
        styles.insert(
            bchild,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                height: Some(10.0),
                margin: style::Edges {
                    top: -200.0,
                    right: 0.0,
                    bottom: 0.0,
                    left: 0.0,
                },
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let bbox = find_box(&root_box, &|x| x.node == Some(b)).unwrap();
        // Without the clamp B's baseline would be ~ -190, dragging B's box ~220px down to align.
        assert!(
            bbox.dimensions.border_box().y < 100.0,
            "B offset {} should be clamped near the top",
            bbox.dimensions.border_box().y
        );
    }

    #[test]
    fn vertical_writing_mode_flex_item_cross_height_is_inline_extent() {
        // A vertical-lr flex item in a row container: its physical height (the flex cross extent) is
        // the inline size — the longest line's inline-block extent — not zero. Two 10px inline-block
        // spans split by <br> are two 1-span lines, so the height is 10 (one span), not 0 or 20.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let flex = doc.append_element(body, "div");
        let item = doc.append_element(flex, "div");
        let s1 = doc.append_element(item, "span");
        let _br = doc.append_element(item, "br");
        let s2 = doc.append_element(item, "span");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            flex,
            style::ComputedStyle {
                display: style::Display::Flex,
                align_items: style::AlignItems::Baseline,
                width: Some(200.0),
                height: Some(100.0),
                ..Default::default()
            },
        );
        styles.insert(
            item,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                writing_mode: style::WritingMode::VerticalLr,
                ..Default::default()
            },
        );
        styles.insert(_br, style::ComputedStyle::default());
        let span = style::ComputedStyle {
            display: style::Display::InlineBlock,
            width: Some(10.0),
            height: Some(10.0),
            ..Default::default()
        };
        styles.insert(s1, span.clone());
        styles.insert(s2, span);

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let ibox = find_box(&root_box, &|x| x.node == Some(item)).unwrap();
        assert!(
            (ibox.dimensions.border_box().height - 10.0).abs() < 0.5,
            "vertical item cross height {} (want 10)",
            ibox.dimensions.border_box().height
        );
    }

    #[test]
    fn vertical_writing_mode_flex_row_main_axis_is_vertical() {
        // A `flex-direction: row` container in a vertical writing mode has its main axis VERTICAL
        // (the inline axis follows the writing mode), so its items stack top-to-bottom, not side by
        // side. Two 40x20 items therefore occupy distinct y bands.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let flex = doc.append_element(body, "div");
        let a = doc.append_element(flex, "div");
        let b = doc.append_element(flex, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            flex,
            style::ComputedStyle {
                display: style::Display::Flex,
                writing_mode: style::WritingMode::VerticalRl,
                width: Some(300.0),
                height: Some(300.0),
                ..Default::default()
            },
        );
        let item = style::ComputedStyle {
            display: style::Display::Block,
            display_block: true,
            width: Some(40.0),
            height: Some(20.0),
            ..Default::default()
        };
        styles.insert(a, item.clone());
        styles.insert(b, item);

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();
        let bbox = find_box(&root_box, &|x| x.node == Some(b)).unwrap();
        // Main axis is vertical → b stacks below a (distinct y), not to its side.
        assert!(
            bbox.dimensions.content.y >= abox.dimensions.content.y + 20.0,
            "items should stack vertically: a.y={} b.y={}",
            abox.dimensions.content.y,
            bbox.dimensions.content.y
        );
    }

    #[test]
    fn parallel_vertical_flex_items_align_by_central_baseline() {
        // In a vertical-writing-mode flex container, a vertical item is parallel to the container, so
        // baseline alignment uses its CENTRAL baseline (middle of the margin box). Two vertical items
        // of height 20 (central 10) and 40 (central 20) align centers → the shorter shifts +10 along
        // the (vertical) cross axis.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let flex = doc.append_element(body, "div");
        let a = doc.append_element(flex, "div");
        let b = doc.append_element(flex, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            flex,
            style::ComputedStyle {
                display: style::Display::Flex,
                flex_direction: style::FlexDirection::Column,
                writing_mode: style::WritingMode::VerticalRl,
                align_items: style::AlignItems::Baseline,
                width: Some(300.0),
                height: Some(300.0),
                ..Default::default()
            },
        );
        let item = |h: f32| style::ComputedStyle {
            display: style::Display::Block,
            display_block: true,
            writing_mode: style::WritingMode::VerticalRl,
            width: Some(10.0),
            height: Some(h),
            ..Default::default()
        };
        styles.insert(a, item(20.0));
        styles.insert(b, item(40.0));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let ay = find_box(&root_box, &|x| x.node == Some(a))
            .unwrap()
            .dimensions
            .content
            .y;
        let by = find_box(&root_box, &|x| x.node == Some(b))
            .unwrap()
            .dimensions
            .content
            .y;
        // a's center (10) meets b's center (20): a shifts +10 down relative to b.
        assert!(
            (ay - (by + 10.0)).abs() < 0.5,
            "a.y={ay} b.y={by} (expected a = b + 10)"
        );
    }

    #[test]
    fn line_clamp_shares_the_limit_with_normal_block_descendants() {
        for (properties, expected, height) in [
            ("line-clamp: 2", "AB…", 24.),
            ("line-clamp: auto; max-height: 2.5lh", "AB…", 24.),
            ("line-clamp: 2 no-ellipsis", "AB", 24.),
            ("line-clamp: auto; max-height: 0px", "", 0.),
            ("line-clamp: 3", "ABC", 36.),
            ("-webkit-line-clamp: 1", "ABC", 36.),
        ] {
            let mut doc = dom::Document::new();
            let outer = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                outer,
                "style",
                &format!("{properties};font:10px/12px serif;white-space:pre"),
            );
            doc.append_child(outer, dom::NodeData::Text("A".into()));
            let child = doc.append_element(outer, "div");
            doc.append_child(child, dom::NodeData::Text("B\nC".into()));
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 200., 100., &Stub, &HashMap::new(), None);
            let text: String = collect_text_box_list(&root)
                .iter()
                .filter_map(|b| match &b.content {
                    BoxContent::Text(s) => Some(s.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(text, expected, "{properties}");
            assert_eq!(rect_of(&root, outer).height, height, "{properties}");
        }
    }

    #[test]
    fn overflow_gutters_reserve_space_inside_a_fixed_width() {
        for (overflow, gutter, offset, width) in [
            ("auto", "auto", 0., 200.),
            ("scroll", "auto", 0., 188.),
            ("auto", "stable both-edges", 12., 176.),
            ("clip", "stable", 0., 200.),
        ] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "main");
            let port = doc.append_element(parent, "div");
            let child = doc.append_element(port, "div");
            set_attr(
                &mut doc,
                port,
                "style",
                &format!("width:200px;overflow-y:{overflow};scrollbar-gutter:{gutter}"),
            );
            set_attr(&mut doc, child, "style", "height:10px;width:100%");
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 500., 300., &Stub, &HashMap::new(), None);
            let outer = rect_of(&root, port);
            let inner = rect_of(&root, child);
            assert_eq!(
                (outer.width, inner.x - outer.x, inner.width),
                (200., offset, width),
                "{overflow} {gutter}"
            );
        }
    }

    #[test]
    fn clip_edges_use_the_visual_box_and_scrollport_limits() {
        for (overflow, margin, width) in [
            ("clip", "border-box 3px", 130.),
            ("clip", "content-box -5px", 90.),
            ("hidden", "border-box -100px", 120.),
            ("hidden", "8px", 120.),
            ("hidden", "-5px", 110.),
        ] {
            let mut doc = dom::Document::new();
            let block = doc.append_element(doc.root(), "div");
            set_attr(&mut doc,block,"style",&format!("width:100px;height:100px;border:2px solid;padding:10px;overflow:{overflow};overflow-clip-margin:{margin}"));
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 200., 200., &Stub, &HashMap::new(), None);
            let b = find_box(&root, &|b| b.node == Some(block)).unwrap();
            assert_eq!(
                b.overflow_clip_geometry().0.width,
                width,
                "{overflow} {margin}"
            );
        }
    }

    #[test]
    fn line_clamp_reserves_an_ellipsis_only_for_hidden_content() {
        // Stub advances 6px per glyph at 10px. The second line has room
        // for "one two" at 42px, and for "one two…" at 48px.
        for (width, text, expected) in [
            // A fitting soft wrap takes precedence over cutting into a word.
            (42., "1234567 one two three", "1234567one…"),
            (42., "1234567 one ab\u{301} next", "1234567one…"),
            (42., "1234567 abcdef\u{301} next", "1234567abcde…"),
            (42., "1234567 abcdefg next", "1234567abcdef…"),
            (48., "1234567 one two three", "1234567one two…"),
            (42., "1234567 one two", "1234567one two"),
        ] {
            let mut doc = dom::Document::new();
            let block = doc.append_element(doc.root(), "div");
            doc.append_child(block, dom::NodeData::Text(text.into()));
            let styles = HashMap::from([(
                block,
                style::ComputedStyle {
                    display: style::Display::Block,
                    display_block: true,
                    width: Some(width),
                    font_size: 10.,
                    line_height: Some(12.),
                    line_clamp: Some(2),
                    ..Default::default()
                },
            )]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let b = find_box(&root, &|b| b.node == Some(block)).unwrap();
            assert_eq!(b.dimensions.content.height, 24.);
            let mut rendered = String::new();
            for run in &b.children {
                let r = run.dimensions.content;
                assert!(r.x + r.width <= width);
                if let BoxContent::Text(text) = &run.content {
                    rendered.push_str(text);
                }
            }
            assert_eq!(rendered, expected);
        }
    }

    #[test]
    fn forced_break_ellipsis_uses_block_text_style() {
        let mut doc = dom::Document::new();
        let block = doc.append_element(doc.root(), "div");
        let span = doc.append_element(block, "span");
        doc.append_child(span, dom::NodeData::Text("word".into()));
        let br = doc.append_element(block, "br");
        doc.append_child(block, dom::NodeData::Text("hidden".into()));
        let styles = HashMap::from([
            (
                block,
                style::ComputedStyle {
                    display: style::Display::Block,
                    display_block: true,
                    line_clamp: Some(1),
                    color: (0, 128, 128),
                    background_color: Some((1, 2, 3)),
                    font_weight: 700.,
                    ..Default::default()
                },
            ),
            (br, Default::default()),
            (span, Default::default()),
        ]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let marker = find_box(
            &root,
            &|b| matches!(&b.content,BoxContent::Text(t) if t=="…"),
        )
        .unwrap();
        assert_eq!(marker.style.color, (0, 128, 128));
        assert_eq!(marker.style.font_weight, 700.);
        assert_eq!(marker.style.background_color, None);
        assert!(find_box(
            &root,
            &|b| matches!(&b.content,BoxContent::Text(t) if t=="hidden")
        )
        .is_none());
    }

    #[test]
    fn line_clamp_last_baseline_uses_nth_line() {
        // A `-webkit-line-clamp: 3` flex item's LAST baseline is its 3rd line's baseline, not its
        // true final line. Five stacked 20px lines → 3rd line bottom = 60 (not the 5th's 100), so a
        // baseline-aligned reference item (baseline 30) sits 30px below the clamp box's line top.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let flex = doc.append_element(body, "div");
        let refd = doc.append_element(flex, "div");
        let clamp = doc.append_element(flex, "div");
        let lines: Vec<_> = (0..5).map(|_| doc.append_element(clamp, "div")).collect();

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            flex,
            style::ComputedStyle {
                display: style::Display::Flex,
                align_items: style::AlignItems::LastBaseline,
                width: Some(300.0),
                height: Some(300.0),
                ..Default::default()
            },
        );
        styles.insert(
            refd,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                height: Some(30.0),
                ..Default::default()
            },
        );
        styles.insert(
            clamp,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                line_clamp: Some(3),
                ..Default::default()
            },
        );
        for &l in &lines {
            styles.insert(
                l,
                style::ComputedStyle {
                    display: style::Display::Block,
                    display_block: true,
                    height: Some(20.0),
                    ..Default::default()
                },
            );
        }

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let ry = find_box(&root_box, &|x| x.node == Some(refd))
            .unwrap()
            .dimensions
            .content
            .y;
        let cy = find_box(&root_box, &|x| x.node == Some(clamp))
            .unwrap()
            .dimensions
            .content
            .y;
        // ref baseline (30) aligns to clamp's 3rd-line baseline (60): ref.y = clamp.y + 30.
        assert!(
            (ry - (cy + 30.0)).abs() < 0.5,
            "ref.y={ry} clamp.y={cy} (expected ref = clamp + 30 from 3rd-line clamp)"
        );
    }

    #[test]
    fn nested_columns_balance_separate_sets_around_a_fragmented_spanner() {
        let mut doc = dom::Document::new();
        let outer = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            outer,
            "style",
            "columns:2;column-gap:5px;width:105px;height:100px;column-fill:auto",
        );
        let inner = doc.append_element(outer, "div");
        set_attr(&mut doc, inner, "style", "columns:2;column-gap:2px");
        let before = doc.append_element(inner, "div");
        set_attr(&mut doc, before, "style", "height:40px");
        let span = doc.append_element(inner, "div");
        set_attr(&mut doc, span, "style", "column-span:all;height:160px");
        let after = doc.append_element(inner, "div");
        set_attr(&mut doc, after, "style", "height:40px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let columns = find_box(&tree, &|b| b.node == Some(outer)).unwrap();
        assert_eq!(columns.children.len(), 2);
        let boxes = |fragment: &LayoutBox| {
            fragment
                .children
                .iter()
                .map(|child| {
                    let rect = child.dimensions.content;
                    (child.node.unwrap(), rect.x, rect.y, rect.width, rect.height)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            boxes(&columns.children[0]),
            [
                (before, 0., 0., 24., 20.),
                (before, 26., 0., 24., 20.),
                (span, 0., 20., 50., 80.)
            ]
        );
        assert_eq!(
            boxes(&columns.children[1]),
            [
                (span, 55., 0., 50., 80.),
                (after, 55., 80., 24., 20.),
                (after, 81., 80., 24., 20.)
            ]
        );
    }

    #[test]
    fn consecutive_spanners_resume_without_restarting_the_first_column_set() {
        let mut doc = dom::Document::new();
        let outer = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            outer,
            "style",
            "columns:2;column-gap:0;width:100px;height:100px",
        );
        let inner = doc.append_element(outer, "div");
        set_attr(&mut doc, inner, "style", "columns:2;column-gap:0");
        let spans = std::array::from_fn::<_, 3, _>(|_| {
            let span = doc.append_element(inner, "div");
            set_attr(&mut doc, span, "style", "column-span:all;height:60px");
            span
        });
        let after = doc.append_element(inner, "div");
        set_attr(&mut doc, after, "style", "height:40px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let columns = find_box(&tree, &|b| b.node == Some(outer)).unwrap();
        let parts: Vec<_> = columns
            .children
            .iter()
            .flat_map(|fragment| &fragment.children)
            .map(|child| {
                let rect = child.dimensions.content;
                (child.node.unwrap(), rect.x, rect.y, rect.height)
            })
            .collect();
        assert_eq!(
            parts,
            [
                (spans[0], 0., 0., 60.),
                (spans[1], 0., 60., 40.),
                (spans[1], 50., 0., 20.),
                (spans[2], 50., 20., 60.),
                (after, 50., 80., 20.),
                (after, 75., 80., 20.)
            ]
        );
    }

    #[test]
    fn grid_min_height_contributes_once_across_column_fragments() {
        let mut doc = dom::Document::new();
        let columns = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            columns,
            "style",
            "width:100px;height:100px;columns:2;column-gap:0",
        );
        let grid = doc.append_element(columns, "div");
        set_attr(&mut doc, grid, "style", "display:grid");
        let item = doc.append_element(grid, "div");
        set_attr(&mut doc, item, "style", "min-height:200px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let mc = find_box(&tree, &|b| b.node == Some(columns)).unwrap();
        assert_eq!(mc.children.len(), 2);
        for (index, fragment) in mc.children.iter().enumerate() {
            let x = index as f32 * 50.;
            let geometry = fragment.grid_geometry.as_ref().unwrap();
            assert_eq!(geometry.tracks[1], [200.]);
            assert_eq!(geometry.column_lines, [x, x + 50.]);
            assert_eq!(fragment.children.len(), 1);
            let part = &fragment.children[0];
            assert_eq!(part.node, Some(item));
            let rect = part.dimensions.content;
            assert_eq!(
                (rect.x, rect.y, rect.width, rect.height),
                (x, 0., 50., 100.)
            );
        }
    }

    #[test]
    fn reordered_grid_item_resumes_with_only_unconsumed_children() {
        let mut doc = dom::Document::new();
        let columns = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            columns,
            "style",
            "width:110px;height:100px;columns:2;column-gap:10px",
        );
        let grid = doc.append_element(columns, "div");
        set_attr(&mut doc, grid, "style", "display:grid");
        let last = doc.append_element(grid, "div");
        set_attr(&mut doc, last, "style", "height:50px");
        let first = doc.append_element(grid, "div");
        set_attr(&mut doc, first, "style", "height:150px;grid-row-start:1");
        let children = std::array::from_fn::<_, 3, _>(|_| {
            let child = doc.append_element(first, "div");
            set_attr(&mut doc, child, "style", "height:50px");
            child
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let mc = find_box(&tree, &|b| b.node == Some(columns)).unwrap();
        assert_eq!(mc.children.len(), 2);
        let a = &mc.children[0];
        let b = &mc.children[1];
        assert_eq!(
            a.grid_geometry.as_ref().unwrap().row_lines,
            [0., 150., 200.]
        );
        assert_eq!(
            b.grid_geometry.as_ref().unwrap().row_lines,
            [-100., 50., 100.]
        );
        assert_eq!(a.children.len(), 1);
        assert_eq!(b.children.len(), 2);
        let mut consumed = Vec::new();
        for (fragment, x, height) in [(a, 0., 100.), (b, 60., 50.)] {
            let item = find_box(fragment, &|item| item.node == Some(first)).unwrap();
            let rect = item.dimensions.content;
            assert_eq!((rect.x, rect.y, rect.height), (x, 0., height));
            for child in &item.children {
                let r = child.dimensions.content;
                consumed.push((child.node.unwrap(), r.x, r.y, r.height));
            }
        }
        assert_eq!(
            consumed,
            [
                (children[0], 0., 0., 50.),
                (children[1], 0., 50., 50.),
                (children[2], 60., 0., 50.)
            ]
        );
        let last_rect = find_box(b, &|child| child.node == Some(last))
            .unwrap()
            .dimensions
            .content;
        assert_eq!(
            (last_rect.x, last_rect.y, last_rect.height),
            (60., 50., 50.)
        );
    }

    #[test]
    fn wrapped_flex_rows_resume_at_each_column_boundary() {
        let mut doc = dom::Document::new();
        let columns = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            columns,
            "style",
            "width:112px;height:100px;column-count:5;column-gap:3px;column-fill:auto",
        );
        let flex = doc.append_element(columns, "div");
        set_attr(
            &mut doc,
            flex,
            "style",
            "display:flex;flex-wrap:wrap;height:500px",
        );
        let items = std::array::from_fn::<_, 4, _>(|_| {
            let item = doc.append_element(flex, "div");
            set_attr(&mut doc, item, "style", "width:10px;height:250px");
            item
        });
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let mc = find_box(&root, &|b| b.node == Some(columns)).unwrap();
        assert_eq!(mc.children.len(), 5);
        for (column, fragment) in mc.children.iter().enumerate() {
            let x = column as f32 * 23.;
            let r = fragment.dimensions.content;
            assert_eq!((r.x, r.y, r.width, r.height), (x, 0., 20., 100.));
            let expected = match column {
                0 | 1 => &items[0..2],
                2 => &items[..],
                _ => &items[2..4],
            };
            assert_eq!(fragment.children.len(), expected.len());
            for (i, (child, id)) in fragment.children.iter().zip(expected).enumerate() {
                assert_eq!(child.node, Some(*id));
                let r = child.dimensions.content;
                assert_eq!(r.x, x + (i % 2) as f32 * 10.);
                assert_eq!(r.y, if i >= 2 { 50. } else { 0. });
                assert_eq!(r.height, if column == 2 { 50. } else { 100. });
            }
        }
    }

    #[test]
    fn overlapping_block_iframe_separates_its_viewport_from_its_background() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let frame = doc.append_element(parent, "iframe");
        let cover = doc.append_element(parent, "div");
        set_attr(
            &mut doc,
            frame,
            "style",
            "display:block;width:40px;height:40px;padding:30px;border:none;background:red",
        );
        set_attr(
            &mut doc,
            cover,
            "style",
            "width:100px;height:100px;background:green;margin-top:-100px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let hits = HitRegions::from_layout(&tree, 1.);
        assert_eq!(hits.node_at(10., 10.), Some(cover));
        assert_eq!(hits.node_at(50., 50.), Some(frame));
    }

    #[test]
    fn overlapping_scrollport_clips_its_separate_foreground() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let scroller = doc.append_element(parent, "div");
        let inner = doc.append_element(scroller, "span");
        let cover = doc.append_element(parent, "div");
        set_attr(
            &mut doc,
            scroller,
            "style",
            "width:100px;height:60px;overflow:scroll;background:red",
        );
        set_attr(
            &mut doc,
            inner,
            "style",
            "display:inline-block;width:50px;height:100px",
        );
        set_attr(
            &mut doc,
            cover,
            "style",
            "width:100px;height:100px;margin-top:-60px;background:green",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let hits = HitRegions::from_layout(&tree, 1.);
        assert_eq!(hits.node_at(10., 10.), Some(inner));
        assert_eq!(hits.node_at(10., 80.), Some(cover));
        let clip = find_box(&tree, &|b| {
            b.style
                .extras
                .as_ref()
                .is_some_and(|e| e.scroll_owner == Some(scroller))
        })
        .unwrap();
        assert!(clip.style.clips_overflow);
    }

    #[test]
    fn negative_positioned_block_keeps_the_split_link_hit_target() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "html");
        let parent = doc.append_element(root, "section");
        let link = doc.append_element(parent, "a");
        let block = doc.append_element(link, "div");
        set_attr(
            &mut doc,
            block,
            "style",
            "width:100px;height:10px;position:relative;z-index:-1",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let hits = HitRegions::from_layout(&tree, 1.);
        assert_eq!(hits.node_at(50., 5.), Some(block));
    }

    #[test]
    fn negative_stack_level_stays_inside_the_root_element() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "html");
        let child = doc.append_element(root, "body");
        set_attr(
            &mut doc,
            root,
            "style",
            "width:0;height:0;border:50px solid red",
        );
        set_attr(
            &mut doc,
            child,
            "style",
            "position:relative;z-index:-1;border:50px solid green;margin:-50px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let html = find_box(&tree, &|b| b.node == Some(root)).unwrap();
        assert_eq!(html.children[0].node, Some(child));
    }

    #[test]
    fn zero_level_absolute_precedes_later_relative_sibling() {
        let mut doc = dom::Document::new();
        let html = doc.append_element(doc.root(), "html");
        let wrapper = doc.append_element(html, "div");
        let first = doc.append_element(wrapper, "div");
        let second = doc.append_element(wrapper, "div");
        set_attr(
            &mut doc,
            first,
            "style",
            "position:absolute;width:50px;height:50px",
        );
        set_attr(
            &mut doc,
            second,
            "style",
            "position:relative;width:50px;height:50px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(
            HitRegions::from_layout(&tree, 1.).node_at(25., 25.),
            Some(second)
        );
    }

    #[test]
    fn negative_stack_level_escapes_only_an_auto_positioned_parent() {
        for (z, expected_child) in [("auto", false), ("0", true)] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "html");
            let parent = doc.append_element(root, "div");
            let child = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                parent,
                "style",
                &format!("position:absolute;width:80px;height:80px;z-index:{z}"),
            );
            set_attr(
                &mut doc,
                child,
                "style",
                "position:absolute;width:50px;height:50px;z-index:-1",
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(
                HitRegions::from_layout(&tree, 1.).node_at(25., 25.),
                Some(if expected_child { child } else { parent })
            );
        }
    }

    #[test]
    fn positioned_inline_keeps_intervening_block_at_its_stack_level() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let sibling = doc.append_element(root, "div");
        let span = doc.append_element(root, "span");
        let block = doc.append_element(span, "div");
        set_attr(
            &mut doc,
            sibling,
            "style",
            "width:30px;height:30px;position:relative;z-index:1",
        );
        set_attr(
            &mut doc,
            span,
            "style",
            "position:relative;top:-30px;z-index:2",
        );
        set_attr(&mut doc, block, "style", "width:30px;height:30px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(
            HitRegions::from_layout(&tree, 1.).node_at(15., 15.),
            Some(block)
        );
    }

    #[test]
    fn opacity_groups_intervening_block_with_its_inline() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let span = doc.append_element(root, "span");
        let block = doc.append_element(span, "div");
        set_attr(&mut doc, span, "style", "opacity:0.5");
        set_attr(&mut doc, block, "style", "width:50px;height:50px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let group = find_box(&tree, &|b| b.node == Some(span)).unwrap();
        assert!(find_box(group, &|b| b.node == Some(block)).is_some());
    }

    #[test]
    fn zero_height_text_layers_follow_tree_order_across_wrappers() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "line-height:0");
        let first = doc.append_element(parent, "div");
        doc.append_child(first, dom::NodeData::Text("first".into()));
        let outer = doc.append_element(parent, "div");
        let second = doc.append_element(outer, "div");
        doc.append_child(second, dom::NodeData::Text("second".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let layers = &find_box(&tree, &|b| b.node == Some(parent))
            .unwrap()
            .children;
        assert_eq!(layers[0].node, Some(first));
        assert_eq!(layers[1].node, Some(outer));
    }

    #[test]
    fn negative_margin_background_inside_wrapper_paints_below_earlier_text() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let paragraph = doc.append_element(root, "p");
        let text = doc.append_child(paragraph, dom::NodeData::Text("ink".into()));
        let wrapper = doc.append_element(root, "div");
        let blue = doc.append_element(wrapper, "div");
        let orange = doc.append_element(wrapper, "div");
        set_attr(&mut doc, blue, "style", "height:20px;background:blue");
        set_attr(
            &mut doc,
            orange,
            "style",
            "height:20px;margin-top:-40px;background:orange",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let layers = &find_box(&tree, &|b| b.node == Some(root)).unwrap().children;
        assert_eq!(layers.last().unwrap().node, Some(text));
    }

    #[test]
    fn overlapping_nested_floats_keep_source_order() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let first = doc.append_element(root, "div");
        let wrapper = doc.append_element(root, "div");
        let second = doc.append_element(wrapper, "div");
        set_attr(&mut doc, root, "style", "width:200px");
        set_attr(
            &mut doc,
            first,
            "style",
            "float:left;width:100px;height:100px",
        );
        set_attr(&mut doc, wrapper, "style", "height:100px");
        set_attr(
            &mut doc,
            second,
            "style",
            "float:left;width:150px;height:100px;margin-left:-100px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(
            HitRegions::from_layout(&tree, 1.).node_at(50., 50.),
            Some(second)
        );
    }

    #[test]
    fn overlapping_float_paints_between_static_block_and_text() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let float = doc.append_element(root, "div");
        let flow = doc.append_element(root, "div");
        doc.append_child(flow, dom::NodeData::Text("above".into()));
        set_attr(
            &mut doc,
            float,
            "style",
            "float:left;width:50px;height:50px;margin-bottom:-50px",
        );
        set_attr(&mut doc, flow, "style", "background:red;height:50px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let layers = &find_box(&tree, &|b| b.node == Some(root)).unwrap().children;
        assert_eq!(layers[0].node, Some(flow));
        assert_eq!(layers[1].node, Some(float));
        assert!(matches!(layers[2].content, BoxContent::Text(_)));
    }

    #[test]
    fn negative_positioned_float_hits_behind_static_parent() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        let parent = doc.append_element(body, "div");
        let float = doc.append_element(parent, "div");
        set_attr(&mut doc, parent, "style", "width:100px;height:100px");
        set_attr(
            &mut doc,
            float,
            "style",
            "position:relative;float:left;z-index:-1;width:100px;height:100px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(
            HitRegions::from_layout(&tree, 1.).node_at(50., 50.),
            Some(parent)
        );
    }

    #[test]
    fn wrapped_flex_overflow_precedes_the_next_row_in_its_column() {
        let mut doc = dom::Document::new();
        let columns = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            columns,
            "style",
            "width:100px;height:100px;column-count:2;column-gap:0;column-fill:auto",
        );
        let flex = doc.append_element(columns, "div");
        set_attr(
            &mut doc,
            flex,
            "style",
            "display:flex;flex-wrap:wrap;height:200px",
        );
        let first = doc.append_element(flex, "div");
        let second = doc.append_element(flex, "div");
        for item in [first, second] {
            set_attr(&mut doc, item, "style", "width:50px;height:100px");
        }
        let top = doc.append_element(first, "div");
        let spill = doc.append_element(first, "div");
        let front = doc.append_element(second, "div");
        for item in [top, spill, front] {
            set_attr(&mut doc, item, "style", "height:100px");
        }
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&root, spill), rect_of(&root, front));
        assert_eq!(rect_of(&root, front).x, 50.);
        assert_eq!(rect_of(&root, front).y, 0.);
        assert_eq!(
            HitRegions::from_layout(&root, 1.).node_at(75., 50.),
            Some(front)
        );
        for id in [top, spill, front] {
            assert_eq!(count_boxes(&root, &|b| b.node == Some(id)), 1);
        }
    }

    #[test]
    fn wrapped_flex_respects_partial_columns_and_row_gaps() {
        let mut doc = dom::Document::new();
        let columns = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            columns,
            "style",
            "width:100px;height:100px;column-count:2;column-gap:0;column-fill:auto",
        );
        let before = doc.append_element(columns, "div");
        set_attr(&mut doc, before, "style", "height:30px");
        let flex = doc.append_element(columns, "div");
        set_attr(
            &mut doc,
            flex,
            "style",
            "display:flex;flex-wrap:wrap;row-gap:10px",
        );
        let first = doc.append_element(flex, "div");
        let second = doc.append_element(flex, "div");
        for item in [first, second] {
            set_attr(&mut doc, item, "style", "width:50px;height:65px");
        }
        let after = doc.append_element(columns, "div");
        set_attr(&mut doc, after, "style", "height:10px");
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&root, first).y, 30.);
        assert_eq!(rect_of(&root, second).x, 50.);
        assert_eq!(rect_of(&root, second).y, 5.);
        assert_eq!(rect_of(&root, after).y, 70.);
    }

    #[test]
    fn single_auto_height_column_packs_floated_links() {
        let mut doc = dom::Document::new();
        let list = doc.append_element(doc.root(), "ul");
        set_attr(&mut doc, list, "style", "column-count:1;width:240px");
        let items = ["one", "two", "three"].map(|text| {
            let item = doc.append_element(list, "li");
            set_attr(&mut doc, item, "style", "float:left;list-style:none");
            doc.append_child(item, dom::NodeData::Text(text.into()));
            item
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let [a, b, c] = items.map(|item| rect_of(&tree, item));
        assert_eq!((b.y, c.y), (a.y, a.y));
        assert!(a.x < b.x && b.x < c.x);
        assert!(rect_of(&tree, list).height >= a.height);
    }

    #[test]
    fn flex_item_reserves_preferred_columns_and_discards_break_margins() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "display:flex;align-items:start");
        let columns = doc.append_element(parent, "div");
        set_attr(
            &mut doc,
            columns,
            "style",
            "column-count:2;column-width:100px;column-gap:10px",
        );
        for rule in ["height:50px;margin-bottom:10px", "height:40px"] {
            let item = doc.append_element(columns, "div");
            set_attr(&mut doc, item, "style", rule);
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let columns = find_box(&tree, &|b| b.node == Some(columns)).unwrap();
        assert_eq!(columns.dimensions.content.width, 210.);
        assert!((columns.dimensions.content.height - 50.).abs() < 0.01);
    }

    #[test]
    fn avoided_column_break_moves_an_item_that_fits_a_fresh_column() {
        let rects = grid_item_rects(
            "width:210px;height:100px;column-count:2;column-gap:10px;column-fill:auto",
            &[
                ("height:80px", ""),
                ("height:60px;break-inside:avoid", ""),
                ("height:10px", ""),
            ],
        );
        assert_eq!(rects.len(), 3);
        assert_eq!(rects[1].x - rects[0].x, 110.);
        assert_eq!(rects[1].y, rects[0].y);
        assert_eq!(rects[2].y - rects[1].y, 60.);
    }

    #[test]
    fn vertical_columns_balance_blocks_and_follow_inline_direction() {
        for (mode, first, second) in [("vertical-rl", 80., 30.), ("sideways-lr", 0., 50.)] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            let columns = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                columns,
                "style",
                &format!(
                    "writing-mode:{mode};direction:rtl;column-count:2;column-gap:0;height:100px"
                ),
            );
            let items = [30, 20, 40].map(|width| {
                let item = doc.append_element(columns, "div");
                set_attr(
                    &mut doc,
                    item,
                    "style",
                    &format!("display:flex;height:20px;width:{width}px;break-inside:avoid"),
                );
                item
            });
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let container = rect_of(&tree, columns);
            assert_eq!(container.width, 50., "{mode}");
            for (item, y) in items.into_iter().zip([first, first, second]) {
                assert_eq!(rect_of(&tree, item).y - container.y, y, "{mode}");
            }
        }
    }

    #[test]
    fn multicol_intrinsic_grid_track_resolves_inherited_normal_gap_in_ems() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:inline-grid;grid-template-columns:min-content;gap:normal",
        );
        let columns = doc.append_element(grid, "div");
        let item = doc.append_element(columns, "div");
        set_attr(&mut doc, item, "style", "width:40px;height:10px");
        for (gap, expected) in [("inherit", 156.), ("0px", 120.), ("5px", 130.)] {
            set_attr(
                &mut doc,
                columns,
                "style",
                &format!("columns:3;font-size:18px;column-gap:{gap}"),
            );
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let width = find_box(&root, &|b| b.node == Some(columns))
                .unwrap()
                .dimensions
                .content
                .width;
            assert_eq!(width, expected, "{gap}");
        }
    }

    #[test]
    fn multicol_places_children_in_side_by_side_columns() {
        // A `column-count: 2` box with two children separated by a column break lays them out side by
        // side (distinct x, same top), and its height is the tallest column (50), not the stacked sum.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let mc = doc.append_element(body, "div");
        let a = doc.append_element(mc, "div");
        let b = doc.append_element(mc, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            mc,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                width: Some(200.0),
                column_count: Some(2),
                ..Default::default()
            },
        );
        styles.insert(
            a,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                height: Some(30.0),
                ..Default::default()
            },
        );
        styles.insert(
            b,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                height: Some(50.0),
                break_before_column: true, // forces the second column
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let mcb = find_box(&root_box, &|x| x.node == Some(mc)).unwrap();
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();
        let bbox = find_box(&root_box, &|x| x.node == Some(b)).unwrap();
        assert!(
            bbox.dimensions.content.x > abox.dimensions.content.x + 50.0,
            "b should be in the next column: a.x={} b.x={}",
            abox.dimensions.content.x,
            bbox.dimensions.content.x
        );
        assert!(
            (abox.dimensions.content.y - bbox.dimensions.content.y).abs() < 0.5,
            "columns share a top: a.y={} b.y={}",
            abox.dimensions.content.y,
            bbox.dimensions.content.y
        );
        assert!(
            (mcb.dimensions.content.height - 50.0).abs() < 0.5,
            "multicol height = tallest column (50), got {}",
            mcb.dimensions.content.height
        );
    }

    #[test]
    fn flex_item_with_only_inline_block_gets_inline_block_cross_height() {
        // A row flex item whose only content is an inline-block (height 20, no text) takes that as its
        // cross size, not 0 — so a column flex of such items can actually wrap on its block-size.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let flex = doc.append_element(body, "div");
        let item = doc.append_element(flex, "div");
        let span = doc.append_element(item, "span");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            flex,
            style::ComputedStyle {
                display: style::Display::Flex,
                width: Some(200.0),
                ..Default::default()
            },
        );
        styles.insert(
            item,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                ..Default::default()
            },
        );
        styles.insert(
            span,
            style::ComputedStyle {
                display: style::Display::InlineBlock,
                width: Some(20.0),
                height: Some(20.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let ibox = find_box(&root_box, &|x| x.node == Some(item)).unwrap();
        assert!(
            ibox.dimensions.content.height >= 20.0 - 0.5,
            "flex item cross height {} should be >= the inline-block's 20",
            ibox.dimensions.content.height
        );
    }

    #[test]
    fn percentage_height_resolves_against_definite_parent() {
        // A `height: 100%` block fills a parent with a definite (explicit) height — the report's
        // progress-bar fill.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let track = doc.append_element(body, "div");
        let fill = doc.append_element(track, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            track,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                width: Some(200.0),
                height: Some(9.0),
                ..Default::default()
            },
        );
        styles.insert(
            fill,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                width_pct: Some(0.5),
                height_pct: Some(1.0),
                ..Default::default()
            },
        );
        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let f = find_box(&root_box, &|x| x.node == Some(fill)).unwrap();
        assert!(
            (f.dimensions.content.height - 9.0).abs() < 0.5,
            "fill height {} (want 9 = 100% of the 9px track)",
            f.dimensions.content.height
        );
    }

    #[test]
    fn percentage_width_table_fills_container() {
        // A `width: 100%` table fills its container rather than shrinking to its content width.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let wrap = doc.append_element(body, "div");
        let table = doc.append_element(wrap, "table");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            wrap,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                width: Some(400.0),
                ..Default::default()
            },
        );
        styles.insert(
            table,
            style::ComputedStyle {
                display: style::Display::Table,
                width_pct: Some(1.0),
                ..Default::default()
            },
        );
        let _ = build_row(&mut doc, &mut styles, table, "td", &["a", "b"]);

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let t = find_box(&root_box, &|x| x.node == Some(table)).unwrap();
        assert!(
            t.dimensions.content.width >= 400.0 - 1.0,
            "table width {} should fill the 400px container",
            t.dimensions.content.width
        );
    }

    #[test]
    fn fixed_sidebar_uses_static_position_after_a_float() {
        let mut doc = dom::Document::new();
        doc.quirks_mode = false;
        let root = doc.append_element(doc.root(), "div");
        let page = doc.append_element(root, "div");
        set_attr(&mut doc, page, "style", "width:600px;margin:30px auto 0");
        let article = doc.append_element(page, "div");
        set_attr(
            &mut doc,
            article,
            "style",
            "float:left;width:100%;height:800px",
        );
        let sidebar = doc.append_element(page, "div");
        for (inset, x, y) in [
            ("", 100., 0.),
            ("left:12px", 12., 0.),
            ("top:50px", 100., 20.),
        ] {
            set_attr(
                &mut doc,
                sidebar,
                "style",
                &format!("position:fixed;width:100px;height:100px;margin-top:-30px;{inset}"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let rect = rect_of(&tree, sidebar);
            assert_eq!((rect.x, rect.y), (x, y), "{inset}");
        }
    }

    #[test]
    fn fixed_child_anchors_to_viewport() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let wrap = doc.append_element(body, "div");
        let child = doc.append_element(wrap, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(wrap, block_style(true));
        styles.insert(
            child,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                position: style::Position::Fixed,
                width: Some(40.0),
                height: Some(40.0),
                top: Some(10.0),
                left: Some(15.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let cbox = find_box(&root_box, &|x| x.node == Some(child)).unwrap();
        let cb = cbox.dimensions.border_box();
        // Anchored to viewport (0,0): border-box at (15, 10).
        assert!((cb.x - 15.0).abs() < 0.01, "cb.x={}", cb.x);
        assert!((cb.y - 10.0).abs() < 0.01, "cb.y={}", cb.y);
        let mut tree = root_box;
        let paths = viewport_fixed_paths(&tree, &styles);
        assert_eq!(paths.len(), 1);
        for inv in [1., 0.5] {
            let mut cache = FixedScrollGeometry::default();
            for dy in [0., 100., -35.5, 290.] {
                offset_fixed_boxes(&mut tree, &paths, 0., dy);
                let snapshot = cache.snapshot(&tree, &doc, &styles, &paths, inv);
                let full = client_rects(&tree, &doc, &styles, inv);
                assert_eq!(snapshot.bounds, full.bounds);
                assert_eq!(snapshot.fragments, full.fragments);
            }
        }
    }

    #[test]
    fn transformed_client_rects_project_the_border_box_around_its_origin() {
        for (css, left, width, height) in [
            ("scale:1.5", -20., 120., 30.),
            ("rotate:90deg", 30., 20., 80.),
            ("transform:rotate(.25turn)", 30., 20., 80.),
            ("transform:skewX(45deg)", -10., 100., 20.),
            ("transform:translate3d(30px,0,10px)", 30., 80., 20.),
            ("transform:matrix(2,0,0,1,0,0)", -40., 160., 20.),
            ("transform:scale(2) translateX(30px)", 20., 160., 40.),
            ("translate:20px;scale:2", -20., 160., 40.),
            (
                "transform:perspective(200px) translateZ(100px)",
                -40.,
                160.,
                40.,
            ),
            (
                "offset-path:path('M 0 0 L 200 0');offset-distance:50%",
                60.,
                80.,
                20.,
            ),
        ] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            let item = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                parent,
                "style",
                "position:relative;width:240px;height:120px",
            );
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("width:80px;height:20px;{css}"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 600., 800., &Stub, &HashMap::new(), None);
            let rects = client_rects(&tree, &doc, &styles, 1.);
            let r = rects.bounds[&item.0];
            let x = r.x - rects.bounds[&parent.0].x;
            assert!(
                (x - left).abs() < 0.01
                    && (r.width - width).abs() < 0.01
                    && (r.height - height).abs() < 0.01,
                "{css}: {r:?}"
            );
        }
    }

    #[test]
    fn individual_translate_centers_an_absolute_button_after_layout() {
        let mut doc = dom::Document::new();
        let form = doc.append_element(doc.root(), "div");
        let button = doc.append_element(form, "button");
        set_attr(&mut doc, form, "style", "position:relative;height:56px");
        set_attr(
            &mut doc,
            button,
            "style",
            "position:absolute;top:50%;left:0;width:36px;height:36px;border:0;padding:0;translate:0 calc(calc(1 / 2 * 100%) * -1);transform:translateX(5px)",
        );
        let styles = style::cascade(&doc, &[]);
        assert_eq!(styles[&button].get_property("translate"), "0px -50%");
        let root = layout_document(&doc, &styles, 600., 800., &Stub, &HashMap::new(), None);
        let rect = rect_of(&root, button);
        assert_eq!((rect.x, rect.y), (5., 10.));
    }

    #[test]
    fn absolute_menu_respects_static_parent_and_nested_min_width() {
        for (sizing, width) in [("border-box", 180.), ("content-box", 200.)] {
            let mut doc = dom::Document::new();
            let nav = doc.append_element(doc.root(), "div");
            let trigger = doc.append_element(nav, "div");
            let form = doc.append_element(nav, "form");
            let menu = doc.append_element(form, "div");
            let item = doc.append_element(menu, "div");
            set_attr(&mut doc, nav, "style", "position:relative;width:50px");
            set_attr(&mut doc, trigger, "style", "height:80px");
            set_attr(
                &mut doc,
                menu,
                "style",
                "position:absolute;right:0;display:block",
            );
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("box-sizing:{sizing};min-width:180px;padding:10px"),
            );
            doc.append_child(item, dom::NodeData::Text("One".into()));
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 600., 800., &Stub, &HashMap::new(), None);
            let rect = rect_of(&root, menu);
            assert_eq!((rect.x, rect.y, rect.width), (50. - width, 80., width));
        }
    }

    #[test]
    fn absolute_auto_width_reserves_one_sided_insets_before_wrapping() {
        for (side, x) in [("left", 180.), ("right", 0.)] {
            let mut doc = dom::Document::new();
            let article = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                article,
                "style",
                &format!("position:absolute;{side}:180px;padding-right:100px;font-size:10px"),
            );
            doc.append_child(article, dom::NodeData::Text("word ".repeat(100)));
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 600., 800., &Stub, &HashMap::new(), None);
            let rect = rect_of(&root, article);
            assert_eq!((rect.x, rect.width), (x, 420.), "{side}");
        }
    }

    #[test]
    fn absolute_right_top_shrinks_and_anchors_top_right() {
        // .badge (relative, auto width, height 60, padding 16) contains
        // .corner (absolute, top:6 right:6, padding:4, text "HI").
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let badge = doc.append_element(body, "div");
        let corner = doc.append_element(badge, "div");
        doc.append_child(corner, dom::NodeData::Text("HI".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            badge,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                position: style::Position::Relative,
                height: Some(60.0),
                padding: style::Edges::all(16.0),
                ..Default::default()
            },
        );
        styles.insert(
            corner,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                position: style::Position::Absolute,
                top: Some(6.0),
                right: Some(6.0),
                padding: style::Edges::all(4.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let pbox = find_box(&root_box, &|x| x.node == Some(badge)).unwrap();
        let cbox = find_box(&root_box, &|x| x.node == Some(corner)).unwrap();
        let pad = pbox.dimensions.padding_box();
        let bb = cbox.dimensions.border_box();

        // Shrink-to-fit: NOT full width. "HI" = 2*16*0.6 = 19.2 content + 8 padding = 27.2 border box.
        assert!(
            bb.width < pad.width,
            "corner border-box width {} should be < parent padding box {}",
            bb.width,
            pad.width
        );
        assert!(
            (bb.width - 27.2).abs() < 0.5,
            "corner border-box width = {}",
            bb.width
        );

        // Right edge anchored 6px from the parent's padding-box right edge.
        let right_gap = (pad.x + pad.width) - (bb.x + bb.width);
        assert!(
            (right_gap - 6.0).abs() < 0.01,
            "right gap = {} (bb.x={} bb.w={})",
            right_gap,
            bb.x,
            bb.width
        );
        // Top edge anchored 6px from the parent's padding-box top edge.
        assert!(
            (bb.y - (pad.y + 6.0)).abs() < 0.01,
            "bb.y={} pad.y={}",
            bb.y,
            pad.y
        );
    }

    #[test]
    fn absolute_layer_stretches_and_supplies_container_height() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "section");
        let layer = doc.append_element(parent, "div");
        let art = doc.append_element(layer, "div");
        set_attr(
            &mut doc,
            layer,
            "style",
            "position:absolute;inset:0;container-type:size",
        );
        set_attr(
            &mut doc,
            art,
            "style",
            "position:absolute;height:100%;width:max(100px,150cqh);right:min(0px,100px - 50cqh);bottom:0",
        );
        for h in [300., 120.] {
            set_attr(
                &mut doc,
                parent,
                "style",
                &format!("position:relative;height:{h}px"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let rect = |id| {
                find_box(&tree, &|b| b.node == Some(id))
                    .unwrap()
                    .dimensions
                    .content
            };
            assert_eq!(rect(layer).height, h);
            assert_eq!((rect(art).width, rect(art).height), (h * 1.5, h));
            assert_eq!(rect(art).x, 800. - h * 1.5 - (100. - 0.5 * h).min(0.));
        }
    }

    #[test]
    fn absolute_percentage_insets_resolve_against_containing_block() {
        // Regression (wikipedia.org central language ring): an absolutely-positioned child with
        // percentage `top`/`left` must anchor at that fraction of the positioned ancestor's
        // padding box — not collapse to its top-left because the percentage was dropped.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let cb = doc.append_element(body, "div");
        let item = doc.append_element(cb, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            cb,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                position: style::Position::Relative,
                width: Some(400.0),
                height: Some(200.0),
                ..Default::default()
            },
        );
        styles.insert(
            item,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                position: style::Position::Absolute,
                width: Some(50.0),
                top_spec: style::InsetValue::Percent(20.0),
                left_spec: style::InsetValue::Percent(75.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let pbox = find_box(&root_box, &|x| x.node == Some(cb)).unwrap();
        let ibox = find_box(&root_box, &|x| x.node == Some(item)).unwrap();
        let pad = pbox.dimensions.padding_box();
        let c = ibox.dimensions.content;

        // top: 20% of 200 = 40px below the padding-box top.
        assert!(
            (c.y - (pad.y + 40.0)).abs() < 0.01,
            "c.y={} pad.y={}",
            c.y,
            pad.y
        );
        // left: 75% of 400 = 300px right of the padding-box left.
        assert!(
            (c.x - (pad.x + 300.0)).abs() < 0.01,
            "c.x={} pad.x={}",
            c.x,
            pad.x
        );
    }

    #[test]
    fn logical_insets_override_stale_offsets_and_resolve_at_layout() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let hero = doc.append_element(parent, "div");
        set_attr(&mut doc, parent, "style", "width:80%;height:200px");
        set_attr(
            &mut doc,
            hero,
            "style",
            "position:relative;left:6px;inset-inline:50%;margin-left:-100px;inset-block:calc(10% + 2px) auto;height:10px",
        );
        let styles = style::cascade(&doc, &[]);
        for w in [500., 750.] {
            let tree = layout_document(&doc, &styles, w, 600., &Stub, &HashMap::new(), None);
            let r = rect_of(&tree, hero);
            assert_eq!(r.x, w * 0.4 - 100.);
            assert_eq!(r.y, 22.);
        }
    }

    #[test]
    fn relative_insets_prefer_the_containing_blocks_start_side() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let child = doc.append_element(parent, "div");
        set_attr(&mut doc, parent, "style", "direction:rtl;width:80px");
        set_attr(
            &mut doc,
            child,
            "style",
            "direction:ltr;width:80px;height:80px;position:relative;left:-50%;right:-50%",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, child).x - rect_of(&tree, parent).x, 40.);
    }

    #[test]
    fn relative_inset_comparisons_use_the_containing_block_axis() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let row = doc.append_element(parent, "div");
        set_attr(&mut doc, row, "style",
            "position:relative; height:40px; top:calc(max(120px, 100% - 12.6875rem)); left:min(10% + 4px, 80px)");
        for (size, expected) in [
            ("width:1280px;height:615px", (80., 412.)),
            ("width:400px;height:200px", (44., 120.)),
            ("width:400px;height:auto", (44., 0.)),
        ] {
            set_attr(&mut doc, parent, "style", size);
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 1280., 800., &Stub, &HashMap::new(), None);
            let r = rect_of(&tree, row);
            assert_eq!((r.x, r.y), expected, "{size}");
        }
    }

    #[test]
    fn relative_percentage_offset_resolves_against_containing_block() {
        // `position: relative` with a percentage offset shifts by that fraction of the containing
        // block (width for left, height for top).
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let outer = doc.append_element(body, "div");
        let inner = doc.append_element(outer, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            outer,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                width: Some(200.0),
                height: Some(100.0),
                ..Default::default()
            },
        );
        styles.insert(
            inner,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                position: style::Position::Relative,
                height: Some(10.0),
                left_spec: style::InsetValue::Percent(10.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let ibox = find_box(&root_box, &|x| x.node == Some(inner)).unwrap();
        // left: 10% of the 200px-wide containing block = 20px to the right of the normal-flow x.
        assert!(
            (ibox.dimensions.content.x - 20.0).abs() < 0.01,
            "x={}",
            ibox.dimensions.content.x
        );
    }

    #[test]
    fn absolute_bottom_anchors_near_parent_bottom() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let parent = doc.append_element(body, "div");
        let child = doc.append_element(parent, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            parent,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                position: style::Position::Relative,
                width: Some(200.0),
                height: Some(100.0),
                ..Default::default()
            },
        );
        styles.insert(
            child,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                position: style::Position::Absolute,
                width: Some(30.0),
                height: Some(20.0),
                bottom: Some(8.0),
                left: Some(5.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let pbox = find_box(&root_box, &|x| x.node == Some(parent)).unwrap();
        let cbox = find_box(&root_box, &|x| x.node == Some(child)).unwrap();
        let pad = pbox.dimensions.padding_box();
        let bb = cbox.dimensions.border_box();
        // Border-box bottom edge sits 8px above the parent padding-box bottom edge.
        let bottom_gap = (pad.y + pad.height) - (bb.y + bb.height);
        assert!(
            (bottom_gap - 8.0).abs() < 0.01,
            "bottom gap = {}",
            bottom_gap
        );
        assert!(
            (bb.x - (pad.x + 5.0)).abs() < 0.01,
            "bb.x={} pad.x={}",
            bb.x,
            pad.x
        );
    }

    #[test]
    fn sticky_inline_control_uses_the_block_beyond_its_anonymous_line() {
        let mut doc = dom::Document::new();
        doc.quirks_mode = false;
        let parent = doc.append_element(doc.root(), "div");
        let control = doc.append_element(parent, "input");
        let content = doc.append_element(parent, "div");
        set_attr(
            &mut doc,
            control,
            "style",
            "position:sticky;top:0;z-index:1",
        );
        set_attr(&mut doc, content, "style", "height:1200px");
        let styles = style::cascade(&doc, &[]);
        let mut tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let mut paths = viewport_sticky_paths(&tree, &styles, 200., 1.);
        let initial = rect_of(&tree, control);
        let limit = rect_of(&tree, parent).height - initial.height;
        for (scroll, expected) in [(760., 760.), (1600., limit), (0., initial.y)] {
            offset_sticky_boxes(&mut tree, &mut paths, &styles, scroll);
            assert_eq!(rect_of(&tree, control).y, expected);
        }
    }

    #[test]
    fn sticky_start_insets_never_pull_oversized_boxes_backwards() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let header = doc.append_element(parent, "div");
        let next = doc.append_element(parent, "div");
        set_attr(&mut doc, parent, "style", "width:300px");
        set_attr(
            &mut doc,
            header,
            "style",
            "position:sticky;top:0;left:0;height:81px;width:400px",
        );
        set_attr(&mut doc, next, "style", "height:200px");
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let h = rect_of(&root, header);
        assert_eq!((h.x, h.y), (0., 0.));
        assert_eq!(rect_of(&root, next).y, 81.);
    }

    #[test]
    fn relative_offsets_without_affecting_siblings() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let a = doc.append_element(body, "div");
        let b = doc.append_element(body, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            a,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                height: Some(30.0),
                position: style::Position::Relative,
                left: Some(25.0),
                top: Some(5.0),
                ..Default::default()
            },
        );
        styles.insert(
            b,
            style::ComputedStyle {
                display_block: true,
                height: Some(40.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();
        let bbox = find_box(&root_box, &|x| x.node == Some(b)).unwrap();
        // a shifted by (25, 5).
        assert!((abox.dimensions.content.x - 25.0).abs() < 0.01);
        assert!((abox.dimensions.content.y - 5.0).abs() < 0.01);
        // b is unaffected: stacks below a's in-flow position (y=30), not the shifted one.
        assert!(
            (bbox.dimensions.content.y - 30.0).abs() < 0.01,
            "b.y={}",
            bbox.dimensions.content.y
        );
    }

    #[test]
    fn wrapping_keeps_inline_abbreviations_with_their_punctuation() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, root, "style", "font-size:10px");
        doc.append_child(root, dom::NodeData::Text("See (".into()));
        let abbr = doc.append_element(root, "abbr");
        let label = doc.append_child(abbr, dom::NodeData::Text("CSS".into()));
        doc.append_child(root, dom::NodeData::Text(").".into()));
        let styles = style::cascade(&doc, &[]);
        for (width, lines) in [(60., 1.), (54., 2.), (30., 2.)] {
            let tree = layout_document(&doc, &styles, width, 200., &Stub, &HashMap::new(), None);
            let words = collect_text_box_list(&tree);
            assert_eq!(rect_of(&tree, root).height, lines * 13.);
            assert_eq!(
                words.last().unwrap().dimensions.content.y,
                rect_of(&tree, label).y
            );
            if lines == 2. {
                assert_eq!(words[1].dimensions.content.x, 0.);
                assert_eq!(words[1].dimensions.content.y, 13.);
            }
        }
    }

    #[test]
    fn fractional_inline_advances_wrap_only_on_real_overflow() {
        for (width, wraps) in [("30.3px", false), ("30.29px", true)] {
            let mut doc = dom::Document::new();
            let nav = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                nav,
                "style",
                &format!("width:{width};font-size:16px"),
            );
            for i in 0..3 {
                // Adjacent inline borders do not by themselves permit wrapping.
                if i != 0 {
                    doc.append_element(nav, "wbr");
                }
                let link = doc.append_element(nav, "a");
                set_attr(&mut doc, link, "style", "padding:0 0.25px");
                doc.append_child(link, dom::NodeData::Text("x".into()));
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
            let words = collect_text_box_list(&tree);
            assert_eq!(
                words[2].dimensions.content.y > words[0].dimensions.content.y,
                wraps,
                "{width}"
            );
        }
    }

    #[test]
    fn inline_background_covers_nested_margins_and_its_own_padding() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let outer = doc.append_element(root, "span");
        let inner = doc.append_element(outer, "span");
        set_attr(
            &mut doc,
            outer,
            "style",
            "background:black;padding-left:10px",
        );
        set_attr(
            &mut doc,
            inner,
            "style",
            "background:white;margin-right:15px",
        );
        let text = doc.append_child(inner, dom::NodeData::Text("text".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let frame = find_box(&tree, &|b| b.node == Some(outer))
            .unwrap()
            .dimensions
            .border_box();
        let run = rect_of(&tree, text);
        assert_eq!(run.x - frame.x, 10.);
        assert!((frame.width - run.width - 25.).abs() < 0.01);
    }

    #[test]
    fn empty_inline_strut_only_expands_a_line_with_content() {
        for (visible, anchor) in [(true, true), (true, false), (false, true), (false, false)] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, root, "style", "line-height:16px");
            let span = doc.append_element(root, "span");
            if anchor {
                set_attr(&mut doc, span, "id", "anchor");
            }
            set_attr(&mut doc, span, "style", "line-height:80px");
            if visible {
                doc.append_child(root, dom::NodeData::Text("X".into()));
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, root).height, if visible { 80. } else { 0. });
            if visible {
                assert_eq!(collect_text_box_list(&tree)[0].dimensions.content.y, 32.);
            }
        }
    }

    #[test]
    fn explicit_line_heights_align_on_the_common_baseline() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        for height in [25, 30, 25] {
            let span = doc.append_element(root, "span");
            set_attr(&mut doc, span, "style", &format!("line-height:{height}px"));
            doc.append_child(span, dom::NodeData::Text("x".into()));
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        assert_eq!(
            runs[0].dimensions.content.y - runs[1].dimensions.content.y,
            2.5
        );
        assert_eq!(runs[0].dimensions.content.y, runs[2].dimensions.content.y);
    }

    #[test]
    fn mixed_inline_edges_are_sliced_across_soft_wraps() {
        let mut doc = dom::Document::new();
        let block = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, block, "style", "width:40px;font:16px/20px serif");
        let span = doc.append_element(block, "span");
        set_attr(&mut doc, span, "style", "border:2px solid blue;padding:1px");
        let inner = doc.append_element(span, "em");
        doc.append_child(inner, dom::NodeData::Text("one two".into()));
        doc.append_child(span, dom::NodeData::Text(" end".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let block = find_box(&tree, &|b| b.node == Some(block)).unwrap();
        let fragments: Vec<_> = block
            .children
            .iter()
            .filter(|b| b.node == Some(span))
            .collect();
        assert_eq!(fragments.len(), 3);
        for (i, fragment) in fragments.iter().enumerate() {
            let d = fragment.dimensions;
            assert_eq!(d.border.left, if i == 0 { 2. } else { 0. });
            assert_eq!(d.border.right, if i == 2 { 2. } else { 0. });
            let font_height = Stub.line_height(16., None);
            assert_eq!(d.content.height, font_height);
            assert_eq!(d.border_box().height, font_height + 6.);
        }
    }

    #[test]
    fn text_inline_edges_paint_once_without_changing_line_height() {
        for (width, lines) in [(150, 1), (50, 2)] {
            let mut doc = dom::Document::new();
            let block = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, block, "style", &format!("width:{width}px"));
            let link = doc.append_element(block, "a");
            set_attr(
                &mut doc,
                link,
                "style",
                "padding:3px 5px;border:2px solid red;line-height:20px",
            );
            doc.append_child(link, dom::NodeData::Text("one two".into()));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
            let words = collect_text_box_list(&tree);
            assert_eq!(words.len(), lines);
            for (i, word) in words.iter().enumerate() {
                let d = word.dimensions;
                assert_eq!(d.content.height, 20.);
                assert_eq!(
                    word.style.normal_text_height,
                    Some(Stub.line_height(word.style.font_size, None)),
                );
                assert_eq!(d.border_box().height, 30.);
                assert_eq!(d.border.left, if i == 0 { 2. } else { 0. });
                assert_eq!(d.padding.right, if i + 1 == lines { 5. } else { 0. });
                assert_eq!(d.border_box().x, rect_of(&tree, block).x);
            }
        }
    }

    #[test]
    fn nested_inline_margins_separate_adjacent_links() {
        let mut doc = dom::Document::new();
        let nav = doc.append_element(doc.root(), "div");
        let wrapper = doc.append_element(nav, "b");
        set_attr(&mut doc, wrapper, "style", "margin-right:5px");
        for parent in [wrapper, nav] {
            let link = doc.append_element(parent, "a");
            set_attr(&mut doc, link, "style", "margin-left:3px");
            doc.append_child(link, dom::NodeData::Text("link".into()));
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let words = collect_text_box_list(&tree);
        let first = words[0].dimensions.content;
        assert_eq!(words[1].dimensions.content.x - first.x - first.width, 8.);
    }

    #[test]
    fn table_extra_height_goes_to_auto_rows_before_fixed_cells() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "table");
        set_attr(
            &mut doc,
            table,
            "style",
            "height:100px;border-collapse:collapse",
        );
        let mut cells = Vec::new();
        for height in ["auto", "30px"] {
            let row = doc.append_element(table, "tr");
            let cell = doc.append_element(row, "td");
            set_attr(
                &mut doc,
                cell,
                "style",
                &format!("height:{height};padding:0"),
            );
            doc.append_child(cell, dom::NodeData::Text("a".into()));
            cells.push(cell);
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 400., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, cells[0]).height, 70.);
        assert_eq!(rect_of(&tree, cells[1]).height, 30.);
    }

    #[test]
    fn table_keeps_row_heights_and_grows_the_auto_column() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "table");
        set_attr(&mut doc, table, "style", "width:300px;border-spacing:0");
        let body = doc.append_element(table, "tbody");
        let mut cells = Vec::new();
        for height in [40, 10, 30, 5] {
            let row = doc.append_element(body, "tr");
            set_attr(&mut doc, row, "style", &format!("height:{height}px"));
            if height < 20 {
                continue;
            }
            for width in ["24px", "auto"] {
                let cell = doc.append_element(row, "td");
                set_attr(&mut doc, cell, "style", &format!("width:{width};padding:0"));
                doc.append_child(cell, dom::NodeData::Text("x".into()));
                cells.push(cell);
            }
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 400., 200., &Stub, &HashMap::new(), None);
        let first = rect_of(&tree, cells[0]);
        assert_eq!(rect_of(&tree, cells[1]).x - first.x, 24.);
        assert_eq!(rect_of(&tree, cells[2]).y - first.y, 50.);
        assert_eq!(rect_of(&tree, table).height, 85.);
    }

    #[test]
    fn trailing_space_stays_inside_the_inline_border() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let span = doc.append_element(parent, "span");
        set_attr(
            &mut doc,
            span,
            "style",
            "border:1px solid;padding-right:10px",
        );
        doc.append_child(span, dom::NodeData::Text("x ".into()));
        doc.append_child(parent, dom::NodeData::Text(" y".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        let border = runs[0].dimensions.border_box();
        assert!((runs[1].dimensions.content.x - border.x - border.width).abs() < 0.001);
    }

    #[test]
    fn colored_leading_space_starts_inside_inline_margins() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        doc.append_child(parent, dom::NodeData::Text("x".into()));
        let span = doc.append_element(parent, "span");
        set_attr(&mut doc, span, "style", "margin:15px;background:orange");
        doc.append_child(span, dom::NodeData::Text(" x ".into()));
        doc.append_child(parent, dom::NodeData::Text("x".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        assert_eq!(runs.len(), 3);
        for pair in runs.windows(2) {
            let before = pair[0].dimensions.content;
            assert!((pair[1].dimensions.content.x - before.x - before.width - 15.).abs() < 0.001);
        }
    }

    #[test]
    fn separator_after_a_bordered_inline_stays_outside_the_border() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, root, "style", "font-size:10px");
        let span = doc.append_element(root, "span");
        set_attr(&mut doc, span, "style", "border:2px solid");
        let label = doc.append_child(span, dom::NodeData::Text("ab".into()));
        doc.append_child(root, dom::NodeData::Text(" ".into()));
        let next = doc.append_element(root, "span");
        let text = doc.append_child(next, dom::NodeData::Text("cd".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 200., 100., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, label).width, 16.);
        assert_eq!(rect_of(&tree, text).x, 22.);
    }

    #[test]
    fn whitespace_between_inline_backgrounds_belongs_to_the_parent() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        for word in ["a", "b"] {
            let span = doc.append_element(parent, "span");
            set_attr(&mut doc, span, "style", "background-color:purple");
            doc.append_child(span, dom::NodeData::Text(word.into()));
            doc.append_child(parent, dom::NodeData::Text("\n  ".into()));
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].style.background_color, Some((128, 0, 128)));
        assert!(runs[0].dimensions.content.width < runs[1].dimensions.content.x);
    }

    #[test]
    fn transparent_inline_padding_does_not_extend_the_child_background() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let outer = doc.append_element(parent, "span");
        set_attr(&mut doc, outer, "style", "padding-bottom:160px");
        let inner = doc.append_element(outer, "span");
        set_attr(&mut doc, inner, "style", "background:green");
        doc.append_child(inner, dom::NodeData::Text("ink".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let text = collect_text_box_list(&tree)[0];
        assert_eq!(text.style.background_color, Some((0, 128, 0)));
        assert_eq!(text.dimensions.padding.bottom, 0.);
    }

    #[test]
    fn nested_inline_padding_advances_and_wraps_with_its_contents() {
        let mut doc = dom::Document::new();
        let nav = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, nav, "style", "font-size:10px;text-align:center");
        for label in ["ab", "cd"] {
            if label == "cd" {
                doc.append_child(nav, dom::NodeData::Text(" ".into()));
            }
            let span = doc.append_element(nav, "span");
            set_attr(&mut doc, span, "style", "padding:0 8px");
            let link = doc.append_element(span, "a");
            set_attr(&mut doc, link, "style", "padding:0 2px");
            doc.append_child(link, dom::NodeData::Text(label.into()));
        }
        let styles = style::cascade(&doc, &[]);
        let layout =
            |width| layout_document(&doc, &styles, width, 200., &Stub, &HashMap::new(), None);
        let wide = layout(100.);
        let words = collect_text_box_list(&wide);
        // Two 12px words, 40px padding, 6px collapsed space.
        assert_eq!(words[0].dimensions.content.x, 25.);
        assert_eq!(words[1].dimensions.content.x, 63.);
        let narrow = layout(65.);
        let words = collect_text_box_list(&narrow);
        assert!(words[1].dimensions.content.y > words[0].dimensions.content.y);
        assert_eq!(words[0].dimensions.content.x, words[1].dimensions.content.x);
    }

    #[test]
    fn empty_inline_continuations_keep_only_their_own_edge() {
        for (direction, padding, before) in [
            ("ltr", "right", false),
            ("ltr", "left", true),
            ("rtl", "right", true),
            ("rtl", "left", false),
        ] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            let span = doc.append_element(parent, "span");
            let block = doc.append_element(span, "span");
            let after = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                parent,
                "style",
                &format!("direction:{direction};line-height:20px"),
            );
            set_attr(
                &mut doc,
                span,
                "style",
                &format!(
                    "border-top:5px solid blue;border-bottom:5px solid blue;padding-{padding}:10px"
                ),
            );
            set_attr(&mut doc, block, "style", "display:block;height:30px");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
            assert_eq!(
                rect_of(&tree, block).y,
                if before { 20. } else { 0. },
                "{direction} {padding}"
            );
            assert_eq!(rect_of(&tree, block).width, 300.);
            assert_eq!(rect_of(&tree, span).width, 10.);
            assert_eq!(rect_of(&tree, after).y, 50.);
        }
    }

    #[test]
    fn hit_regions_respect_local_geometry_and_descendant_clips() {
        for (css, near, far) in [
            ("clip-path:circle(40%)", false, false),
            ("clip-path:ellipse(45% 30%)", false, false),
            ("clip-path:polygon(0 0,100% 0,100% 30%,0 100%)", true, false),
            ("clip-path:inset(10px 0 0 10px)", false, true),
            ("clip-path:xywh(0 0 65px 60px)", true, false),
            ("clip-path:path(\"M 0 0 H 60 V 60 H 0 Z\")", true, false),
            ("border-top-left-radius:35px", false, true),
            ("border-radius:50%", false, false),
            ("rotate:45deg", false, false),
        ] {
            let mut doc = dom::Document::new();
            let tile = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                tile,
                "style",
                &format!("width:100px;height:100px;{css}"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
            let hits = HitRegions::from_layout(&tree, 1.);
            assert_eq!(hits.node_at(5., 5.) == Some(tile), near, "{css}");
            assert_eq!(hits.node_at(48., 48.), Some(tile), "{css}");
            assert_eq!(hits.node_at(95., 95.) == Some(tile), far, "{css}");
        }
        for css in [
            "overflow:clip",
            "clip-path:inset(0)",
            "contain:paint",
            "overflow:hidden;border-radius:40%",
        ] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            let parent = doc.append_element(root, "div");
            let child = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                parent,
                "style",
                &format!("position:relative;width:80px;height:80px;{css}"),
            );
            set_attr(
                &mut doc,
                child,
                "style",
                "position:absolute;left:40px;width:100px;height:80px",
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
            let hits = HitRegions::from_layout(&tree, 1.);
            assert_eq!(hits.node_at(60., 40.), Some(child), "{css}");
            assert_ne!(hits.node_at(100., 40.), Some(child), "{css}");
        }
    }

    #[test]
    fn hidden_backface_distinguishes_3d_rotation_from_2d_reflection() {
        for (transform, visible) in [
            ("rotateY(180deg)", false),
            ("scaleX(-1)", true),
            ("scale3d(-1,1,1)", true),
            ("scale3d(1,1,-1)", false),
        ] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            let tile = doc.append_element(root, "div");
            set_attr(
                &mut doc,
                tile,
                "style",
                &format!("width:80px;height:80px;backface-visibility:hidden;transform:{transform}"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
            let hits = HitRegions::from_layout(&tree, 1.);
            assert_eq!(hits.node_at(40., 40.) == Some(tile), visible, "{transform}");
        }
    }

    #[test]
    fn effect_contexts_keep_positive_z_descendants_below_siblings() {
        for css in [
            "isolation:isolate",
            "will-change:transform",
            "filter:blur(0px)",
            "contain:paint",
            "mix-blend-mode:multiply",
            "position:relative",
        ] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            let wrapper = doc.append_element(root, "div");
            let child = doc.append_element(wrapper, "div");
            let sibling = doc.append_element(root, "div");
            set_attr(&mut doc, wrapper, "style", css);
            for (node, z) in [(child, 8), (sibling, 1)] {
                set_attr(
                    &mut doc,
                    node,
                    "style",
                    &format!("position:absolute;left:0;top:0;width:80px;height:80px;z-index:{z}"),
                );
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
            let hits = HitRegions::from_layout(&tree, 1.);
            assert_eq!(
                hits.node_at(40., 40.),
                Some(if css == "position:relative" {
                    child
                } else {
                    sibling
                }),
                "{css}"
            );
        }
    }

    #[test]
    fn nested_decorated_inline_wraps_both_text_nodes() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let outer = doc.append_element(root, "span");
        let inner = doc.append_element(outer, "span");
        for span in [outer, inner] {
            set_attr(&mut doc, span, "style", "border:3px solid");
        }
        for text in ["Nine", "Ten"] {
            let span = doc.append_element(inner, "span");
            doc.append_child(span, dom::NodeData::Text(text.into()));
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let a = rect_of(&tree, outer);
        let b = rect_of(&tree, inner);
        assert_eq!(a.x + 3., b.x);
        assert!((a.width - b.width - 6.).abs() < 0.001);
    }

    #[test]
    fn nested_inline_border_survives_an_outer_background() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let outer = doc.append_element(parent, "span");
        set_attr(&mut doc, outer, "style", "background:red;padding:8px 0");
        let inner = doc.append_element(outer, "strong");
        set_attr(
            &mut doc,
            inner,
            "style",
            "border:8px solid green;background:white",
        );
        doc.append_child(inner, dom::NodeData::Text("text".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let text = collect_text_box_list(&tree)[0];
        assert_eq!(text.style.border_color, (0, 128, 0));
        assert_eq!(text.dimensions.border.top, 8.);
    }

    #[test]
    fn inline_border_survives_an_undecorated_nested_span() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let outer = doc.append_element(parent, "span");
        set_attr(&mut doc, outer, "style", "color:green;border:solid 3px");
        doc.append_child(outer, dom::NodeData::Text(" ".into()));
        let inner = doc.append_element(outer, "span");
        set_attr(&mut doc, inner, "style", "color:blue");
        doc.append_child(inner, dom::NodeData::Text("text".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let text = collect_text_box_list(&tree)[0];
        assert_eq!(text.style.color, (0, 0, 255));
        assert_eq!(text.style.border_color, (0, 128, 0));
        assert_eq!(text.dimensions.border.top, 3.);
    }

    #[test]
    fn negative_margin_does_not_suppress_a_split_inline_border() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let span = doc.append_element(parent, "span");
        set_attr(
            &mut doc,
            span,
            "style",
            "font:100px/1 serif;border-right:100px solid;margin-right:-100px",
        );
        doc.append_element(span, "div");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, parent).height, 100.);
        let hits = HitRegions::from_layout(&tree, 1.);
        assert_eq!(hits.node_at(50., 50.), Some(span));
    }

    #[test]
    fn a_relative_inline_contains_absolute_descendants_inside_a_float() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let span = doc.append_element(parent, "span");
        set_attr(
            &mut doc,
            span,
            "style",
            "position:relative;padding-left:100px",
        );
        let float = doc.append_element(span, "div");
        set_attr(&mut doc, float, "style", "float:left");
        let abs = doc.append_element(float, "div");
        set_attr(
            &mut doc,
            abs,
            "style",
            "position:absolute;left:0;right:0;top:0;height:100px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let rect = rect_of(&tree, abs);
        assert_eq!((rect.x, rect.y, rect.width), (0., 0., 100.));
    }

    #[test]
    fn split_relative_inline_contains_absolute_grandchildren() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let span = doc.append_element(parent, "span");
        set_attr(&mut doc, span, "style", "position:relative");
        let first = doc.append_element(span, "span");
        let block = doc.append_element(span, "div");
        let abs = doc.append_element(block, "div");
        let last = doc.append_element(span, "span");
        for item in [first, last] {
            set_attr(
                &mut doc,
                item,
                "style",
                "display:inline-block;width:80px;height:10px",
            );
        }
        set_attr(
            &mut doc,
            abs,
            "style",
            "position:absolute;width:100%;height:5px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, abs).width, 80.);
    }

    #[test]
    fn an_intervening_block_receives_its_relative_inlines_offset() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let span = doc.append_element(root, "span");
        set_attr(&mut doc, span, "style", "position:relative;left:30px");
        doc.append_child(span, dom::NodeData::Text("start".into()));
        let block = doc.append_element(span, "div");
        set_attr(&mut doc, block, "style", "height:10px;width:20px");
        doc.append_child(span, dom::NodeData::Text("end".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, block).x, 30.);
        let words = collect_text_box_list(&tree);
        assert_eq!(words[0].dimensions.content.x, 30.);
        assert_eq!(words[1].dimensions.content.x, 30.);
    }

    #[test]
    fn split_inline_continuations_inherit_last_line_alignment() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            root,
            "style",
            "text-align-last:right;font:10px/1 serif;width:40px",
        );
        let span = doc.append_element(root, "span");
        doc.append_child(span, dom::NodeData::Text("aaaa bbbb".into()));
        let block = doc.append_element(span, "div");
        doc.append_child(block, dom::NodeData::Text("cccc dddd".into()));
        doc.append_child(span, dom::NodeData::Text("eeee ffff".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let offsets = collect_text_box_list(&tree)
            .iter()
            .map(|b| b.dimensions.content.x)
            .collect::<Vec<_>>();
        assert_eq!(offsets, [0., 16., 0., 16., 0., 16.]);
    }

    #[test]
    fn whitespace_only_split_fragments_do_not_separate_margins() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let parent = doc.append_element(root, "div");
        set_attr(&mut doc, parent, "style", "margin-top:8px");
        let span = doc.append_element(parent, "span");
        doc.append_child(span, dom::NodeData::Text("   ".into()));
        let block = doc.append_element(span, "div");
        set_attr(&mut doc, block, "style", "margin-top:100px;height:10px");
        doc.append_child(span, dom::NodeData::Text("end".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, block).y, 100.);
    }

    #[test]
    fn empty_inline_siblings_keep_their_insertion_point_without_a_line_box() {
        let mut doc = dom::Document::new();
        doc.quirks_mode = false;
        let parent = doc.append_element(doc.root(), "main");
        set_attr(&mut doc, parent, "style", "padding:10px");
        let before = doc.append_element(parent, "div");
        set_attr(&mut doc, before, "style", "height:20px");
        let span = doc.append_element(parent, "span");
        let anchor = doc.append_element(parent, "i");
        set_attr(&mut doc, anchor, "id", "target");
        let host = doc.append_element(parent, "x-notice");
        let after = doc.append_element(parent, "div");
        set_attr(&mut doc, after, "style", "height:20px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 400., &Stub, &HashMap::new(), None);
        for id in [span, anchor, host] {
            let r = rect_of(&tree, id);
            assert_eq!((r.x, r.y, r.width, r.height), (10., 30., 0., 0.));
        }
        assert_eq!(rect_of(&tree, after).y, 30.);
        assert_eq!(rect_of(&tree, parent).height, 60.);
    }

    #[test]
    fn unresolved_percentage_height_allows_bottom_margin_collapse() {
        for (height, expected) in [("auto", 100.), ("180px", 180.)] {
            let mut doc = dom::Document::new();
            doc.quirks_mode = false;
            let parent = doc.append_element(doc.root(), "main");
            set_attr(
                &mut doc,
                parent,
                "style",
                &format!("padding:12px;height:{height}"),
            );
            let wrapper = doc.append_element(parent, "div");
            set_attr(&mut doc, wrapper, "style", "height:100%");
            let row = doc.append_element(wrapper, "div");
            set_attr(&mut doc, row, "style", "height:100px;margin-bottom:33px");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 400., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, wrapper).height, expected);
            let wrapper_box = find_box(&tree, &|b| b.node == Some(wrapper)).unwrap();
            assert_eq!(
                wrapper_box.dimensions.margin.bottom,
                if height == "auto" { 33. } else { 0. }
            );
        }
    }

    #[test]
    fn slotted_margin_escapes_only_when_the_minimum_height_is_not_binding() {
        for (minimum, height, outer_height) in [
            (0, 100., 157.),
            (60, 100., 157.),
            (110, 110., 134.),
            (180, 180., 204.),
        ] {
            let mut doc = dom::Document::new();
            doc.quirks_mode = false;
            let outer = doc.append_element(doc.root(), "main");
            set_attr(&mut doc, outer, "style", "padding:12px");
            let provider = doc.append_element(outer, "div");
            set_attr(
                &mut doc,
                provider,
                "style",
                &format!("min-height:{minimum}px"),
            );
            let host = doc.append_element(provider, "x-host");
            let root = doc.append_element(provider, "shadow-root");
            doc.get_mut(root).is_shadow_root = true;
            let slot = doc.append_element(root, "slot");
            set_attr(&mut doc, slot, "style", "display:contents");
            let shadow = doc.append_element(host, "shadow-root");
            doc.get_mut(shadow).is_shadow_root = true;
            let holder = doc.append_element(shadow, "div");
            let row = doc.append_element(holder, "div");
            set_attr(&mut doc, row, "style", "height:100px;margin-bottom:33px");
            doc.append_element(holder, "div");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 400., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, holder).height, 100.);
            assert_eq!(rect_of(&tree, provider).height, height);
            assert_eq!(rect_of(&tree, outer).height, outer_height);
        }
    }

    #[test]
    fn bottom_margin_escapes_a_block_inside_an_inline_shadow_host() {
        for trailing in [false, true] {
            let mut doc = dom::Document::new();
            doc.quirks_mode = false;
            let outer = doc.append_element(doc.root(), "main");
            set_attr(&mut doc, outer, "style", "padding:12px");
            let section = doc.append_element(outer, "section");
            let host = doc.append_element(section, "x-host");
            let shadow = doc.append_element(host, "shadow-root");
            doc.get_mut(shadow).is_shadow_root = true;
            let holder = doc.append_element(shadow, "div");
            set_attr(&mut doc, holder, "style", "position:relative");
            let row = doc.append_element(holder, "div");
            set_attr(
                &mut doc,
                row,
                "style",
                "display:flex;height:100px;margin-bottom:33px",
            );
            let marker = doc.append_element(holder, "div");
            set_attr(
                &mut doc,
                marker,
                "style",
                "position:absolute;bottom:0;height:1px",
            );
            let last = trailing.then(|| {
                let action = doc.append_element(shadow, "x-action");
                let root = doc.append_element(action, "shadow-root");
                doc.get_mut(root).is_shadow_root = true;
                doc.append_element(root, "div");
                doc.append_element(shadow, "span");
                doc.append_element(shadow, "div")
            });
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 400., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, holder).height, 100.);
            assert_eq!(rect_of(&tree, marker).y, 111.);
            assert_eq!(rect_of(&tree, section).height, 100.);
            assert_eq!(rect_of(&tree, outer).height, 157.);
            if let Some(last) = last {
                assert_eq!(rect_of(&tree, last).y, 145.);
            }
        }
    }

    #[test]
    fn inline_at_shadow_boundary_keeps_host_percentage_height_basis() {
        let mut doc = dom::Document::new();
        doc.quirks_mode = false;
        let host = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, host, "style", "height:304px");
        let shadow = doc.append_element(host, "shadow-root");
        doc.get_mut(shadow).is_shadow_root = true;
        let wrapper = doc.append_element(shadow, "span");
        let grid = doc.append_element(wrapper, "div");
        set_attr(&mut doc, grid, "style", "display:grid;height:100%");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 400., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, grid).height, 304.);
    }

    #[test]
    fn assigned_inline_splits_inside_slot_formatting_context() {
        let mut doc = dom::Document::new();
        doc.quirks_mode = false;
        let host = doc.append_element(doc.root(), "div");
        let wrapper = doc.append_element(host, "span");
        let list = doc.append_element(wrapper, "div");
        set_attr(&mut doc, list, "style", "height:100%");
        let shadow = doc.append_element(host, "shadow-root");
        doc.get_mut(shadow).is_shadow_root = true;
        let content = doc.append_element(shadow, "div");
        set_attr(&mut doc, content, "style", "height:224px");
        let slot = doc.append_element(content, "slot");
        set_attr(&mut doc, slot, "style", "display:contents");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 400., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, list).height, 224.);
    }

    #[test]
    fn split_inline_keeps_the_block_margin_hit_target() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let link = doc.append_element(parent, "a");
        let block = doc.append_element(link, "div");
        set_attr(&mut doc, block, "style", "margin-left:40px;height:30px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let hits = HitRegions::from_layout(&tree, 1.);
        assert_eq!(hits.node_at(20., 15.), Some(link));
        assert_eq!(hits.node_at(60., 15.), Some(block));
    }

    #[test]
    fn negative_inline_margin_does_not_enlarge_a_positioned_descendants_scroll_area() {
        for (left, expected) in [(10, 100.), (110, 120.)] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            let inline = doc.append_element(root, "span");
            set_attr(&mut doc, inline, "style", "margin-right:-10px");
            doc.append_child(inline, dom::NodeData::Text("x".into()));
            let abs = doc.append_element(inline, "span");
            set_attr(
                &mut doc,
                abs,
                "style",
                &format!("position:absolute;left:{left}px;width:10px;height:10px"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 100., 100., &Stub, &HashMap::new(), None);
            assert_eq!(document_scroll_width(&tree, &styles), expected);
        }
    }

    #[test]
    fn intervening_float_keeps_text_and_one_collapsed_separator_on_the_same_line() {
        for (side, start) in [("left", 20.), ("right", 0.)] {
            let mut doc = dom::Document::new();
            let root = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, root, "style", "font:10px/10px monospace");
            let first = doc.append_child(root, dom::NodeData::Text("ab ".into()));
            let float = doc.append_element(root, "span");
            set_attr(
                &mut doc,
                float,
                "style",
                &format!("float:{side};width:20px;height:10px"),
            );
            let next = doc.append_child(root, dom::NodeData::Text(" cd".into()));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 100., 100., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, first).x, start, "{side}");
            assert_eq!(rect_of(&tree, next).x, start + 18., "{side}");
            assert_eq!(rect_of(&tree, next).y, rect_of(&tree, first).y);
            assert_eq!(rect_of(&tree, root).height, 10.);
        }
    }

    #[test]
    fn empty_float_between_atomic_inlines_does_not_start_a_new_line() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let span = doc.append_element(root, "span");
        let left = doc.append_element(span, "div");
        let float = doc.append_element(span, "div");
        let right = doc.append_element(span, "div");
        set_attr(&mut doc, float, "style", "float:left");
        for id in [left, right] {
            set_attr(
                &mut doc,
                id,
                "style",
                "display:inline-block;vertical-align:top;width:50px;height:100px",
            );
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 100., 300., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, right).x, 50.);
        assert_eq!(rect_of(&tree, right).y, rect_of(&tree, left).y);
    }

    #[test]
    fn following_float_does_not_prevent_margin_collapse_through_a_split_inline() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let preceding = doc.append_element(root, "div");
        set_attr(&mut doc, preceding, "style", "height:10px");
        let parent = doc.append_element(root, "div");
        set_attr(&mut doc, parent, "style", "margin-top:-100px;height:200px");
        let span = doc.append_element(parent, "span");
        let child = doc.append_element(span, "div");
        set_attr(&mut doc, child, "style", "margin-top:100px;height:100px");
        let float = doc.append_element(span, "div");
        set_attr(
            &mut doc,
            float,
            "style",
            "float:left;width:200px;height:100px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 200., 300., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, parent).y, 10.);
        assert_eq!(rect_of(&tree, child).y, 10.);
        assert_eq!(rect_of(&tree, float).y, 110.);
    }

    #[test]
    fn float_in_a_split_inline_uses_the_outer_band() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            root,
            "style",
            "width:24px;font:10px/10px monospace",
        );
        doc.append_child(root, dom::NodeData::Text("xx xx ".into()));
        let span = doc.append_element(root, "span");
        set_attr(&mut doc, span, "style", "padding-right:96px");
        let float = doc.append_element(span, "div");
        set_attr(
            &mut doc,
            float,
            "style",
            "float:left;width:60px;height:10px",
        );
        let text = doc.append_child(span, dom::NodeData::Text("x".into()));
        let block = doc.append_element(span, "div");
        doc.append_child(block, dom::NodeData::Text("x".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 300., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, float).y, 20.);
        assert_eq!(rect_of(&tree, text).y, 30.);
        assert_eq!(rect_of(&tree, block).y, 40.);
    }

    #[test]
    fn split_inline_joins_outer_siblings_on_each_side_of_a_block() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "line-height:20px");
        doc.append_child(parent, dom::NodeData::Text("before".into()));
        let span = doc.append_element(parent, "span");
        let nested = doc.append_element(span, "span");
        doc.append_child(nested, dom::NodeData::Text("start".into()));
        let block = doc.append_element(nested, "div");
        set_attr(&mut doc, block, "style", "height:30px");
        doc.append_child(nested, dom::NodeData::Text("end".into()));
        doc.append_child(parent, dom::NodeData::Text("after".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, block).y, 20.);
        let text = collect_text_box_list(&tree);
        assert_eq!(
            text.iter()
                .map(|b| b.dimensions.content.y)
                .collect::<Vec<_>>(),
            vec![0., 0., 50., 50.]
        );
    }

    #[test]
    fn inline_list_reset_does_not_add_block_padding_around_block_children() {
        let mut doc = dom::Document::new();
        doc.quirks_mode = false;
        let nav = doc.append_element(doc.root(), "div");
        let menu = doc.append_element(nav, "ul");
        let item = doc.append_element(menu, "li");
        let after = doc.append_element(nav, "div");
        set_attr(&mut doc, item, "style", "display:block;height:22px");
        set_attr(&mut doc, after, "style", "height:1px");
        for (display, expected, height) in [
            ("initial", style::Display::Inline, 22.),
            ("unset", style::Display::Inline, 22.),
            ("block", style::Display::Block, 94.),
        ] {
            set_attr(
                &mut doc,
                menu,
                "style",
                &format!("display:inline-block;margin:0;padding:0 0 72px;display:{display}"),
            );
            let styles = style::cascade(&doc, &[]);
            assert_eq!(styles[&menu].display, expected);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, after).y, height, "{display}");
        }
    }

    #[test]
    fn auto_inline_block_wraps_paragraphs_without_splitting_words() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        let panel = doc.append_element(body, "div");
        let p = doc.append_element(panel, "p");
        doc.append_child(p, dom::NodeData::Text("hello world again".into()));
        let styles = HashMap::from([
            (body, block_style(true)),
            (
                panel,
                style::ComputedStyle {
                    display: style::Display::InlineBlock,
                    ..Default::default()
                },
            ),
            (p, block_style(true)),
        ]);
        for (available, expected) in [(80., 80.), (32., 48.)] {
            let root =
                layout_document(&doc, &styles, available, 600., &Stub, &HashMap::new(), None);
            let rect = rect_of(&root, panel);
            assert!((rect.width - expected).abs() < 0.1, "{rect:?}");
            assert!(rect.height > 32., "{rect:?}");
        }
    }

    #[test]
    fn absolute_inline_uses_line_top_after_vertically_aligned_image() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, row, "style", "position:relative;line-height:30px");
        let image = doc.append_element(row, "img");
        set_attr(
            &mut doc,
            image,
            "style",
            "width:16px;height:16px;vertical-align:middle",
        );
        doc.append_child(row, dom::NodeData::Text("Label".into()));
        let preview = doc.append_element(row, "img");
        set_attr(
            &mut doc,
            preview,
            "style",
            "position:absolute;right:0;width:40px;height:30px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 280., 200., &Stub, &HashMap::new(), None);
        assert!(rect_of(&tree, image).y > 0.);
        assert_eq!(rect_of(&tree, preview).y, 0.);
    }

    #[test]
    fn absolute_inline_starts_after_empty_atomic_margin_box() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, row, "style", "position:relative;line-height:17px");
        let icon = doc.append_element(row, "div");
        set_attr(
            &mut doc,
            icon,
            "style",
            "display:inline-block;width:20px;height:17px;margin-right:3px",
        );
        let title = doc.append_element(row, "div");
        set_attr(
            &mut doc,
            title,
            "style",
            "display:inline-block;position:absolute;margin-left:12px;height:17px;width:60px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, title).x, 35.);
        assert_eq!(rect_of(&tree, title).y, 0.);
    }

    #[test]
    fn vertical_baseline_reserves_the_largest_start_side_extent() {
        for mode in ["vertical-rl", "vertical-lr"] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                parent,
                "style",
                &format!("writing-mode:{mode};width:100px;height:150px;line-height:0"),
            );
            let items = [60, 20].map(|width| {
                let item = doc.append_element(parent, "span");
                set_attr(
                    &mut doc,
                    item,
                    "style",
                    &format!("display:inline-block;width:{width}px;height:30px"),
                );
                item
            });
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 500., 300., &Stub, &HashMap::new(), None);
            let start = rect_of(&root, parent).x;
            let expected = if mode == "vertical-rl" { 70. } else { 30. };
            for item in items {
                let r = rect_of(&root, item);
                assert_eq!(r.x + r.width * 0.5 - start, expected, "{mode}");
            }
        }
    }

    #[test]
    fn grid_assigned_width_is_definite_for_an_orthogonal_grandchild() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, grid, "style", "display:grid;grid:100px / 150px");
        let item = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            item,
            "style",
            "writing-mode:vertical-lr;padding:5px",
        );
        let nested = doc.append_element(item, "div");
        set_attr(
            &mut doc,
            nested,
            "style",
            "writing-mode:horizontal-tb;width:50%;height:100%",
        );
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 500., 300., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&root, nested).width, 70.);
    }

    #[test]
    fn vertical_inline_blocks_keep_descendants_and_advance_by_height() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            parent,
            "style",
            "writing-mode:vertical-lr;width:100px;height:150px",
        );
        let items = [30, 40].map(|height| {
            let item = doc.append_element(parent, "span");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("display:inline-block;width:25px;height:{height}px"),
            );
            let nested = doc.append_element(item, "span");
            set_attr(
                &mut doc,
                nested,
                "style",
                "display:inline-block;width:5px;height:10px",
            );
            (item, nested)
        });
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 500., 300., &Stub, &HashMap::new(), None);
        let [(first, _), (second, nested)] = items;
        assert_eq!(rect_of(&root, second).y - rect_of(&root, first).y, 30.);
        assert_eq!(rect_of(&root, nested).height, 10.);
    }

    #[test]
    fn inline_block_sits_inline_with_intrinsic_width() {
        // body > p > [ "ab", inline-block span("XY"), "cd" ]
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let p = doc.append_element(body, "p");
        doc.append_child(p, dom::NodeData::Text("ab".into()));
        let ib = doc.append_element(p, "span");
        doc.append_child(ib, dom::NodeData::Text("XY".into()));
        doc.append_child(p, dom::NodeData::Text("cd".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(p, block_style(true));
        styles.insert(
            ib,
            style::ComputedStyle {
                display: style::Display::InlineBlock,
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        // The inline-block becomes an atomic box (node == ib) sitting in the line.
        let ibbox = find_box(&root_box, &|x| x.node == Some(ib)).unwrap();
        // Intrinsic width = "XY" = 2 chars * 16 * 0.6 = 19.2.
        assert!(
            (ibbox.dimensions.content.width - 19.2).abs() < 0.1,
            "ib width = {}",
            ibbox.dimensions.content.width
        );
        // It sits to the right of the leading "ab" word (x > content origin 0).
        assert!(ibbox.dimensions.content.x > 0.0);
    }

    #[test]
    fn row_lane_percentage_tolerance_uses_the_grid_axis_after_sizing() {
        let items = grid_item_rects(
            "display:grid-lanes;width:100px;grid-template-rows:repeat(2,100px);fit-tolerance:10%",
            &[("width:25px", ""), ("width:10px", ""), ("width:10px", "")],
        );
        assert_eq!(items[2].x - items[0].x, 25.);
        assert_eq!(items[2].y, items[0].y);
    }

    #[test]
    fn dense_lane_tolerance_keeps_the_first_eligible_running_position() {
        let items = grid_item_rects(
            "display:grid-lanes;grid-template-columns:repeat(2,50px);fit-tolerance:10px;grid-lanes-pack:dense",
            &[("height:50px",""), ("height:40px",""), ("height:10px","")],
        );
        assert_eq!(items[2].x, items[0].x);
        assert_eq!(items[2].y - items[0].y, 50.);
    }

    #[test]
    fn grid_lane_row_percentages_use_the_full_height_before_gaps() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid-lanes;height:500px;gap:10px;grid-template-rows:5% repeat(3, 10px 15%) repeat(1, 15px 5px 20px)",
        );
        let styles = style::cascade(&doc, &[]);
        assert_eq!(styles[&grid].get_property("display"), "grid-lanes");
        let tree = layout_document(&doc, &styles, 600., 600., &Stub, &HashMap::new(), None);
        let lanes = find_box(&tree, &|b| b.node == Some(grid)).unwrap();
        assert_eq!(
            lanes.grid_geometry.as_ref().unwrap().tracks[1],
            [25., 10., 75., 10., 75., 10., 75., 15., 5., 20.]
        );
    }

    #[test]
    fn grid_lane_intrinsic_rows_grow_before_auto_stretch_with_explicit_placement() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid-lanes;height:100px;width:100px;grid-template-rows:minmax(15px,min-content) max-content auto;font-size:10px;line-height:10px",
        );
        for (rule, text) in [
            ("grid-row:1;width:min-content", "XXX XXX"),
            ("grid-row:1/3;width:12px", "X XX X"),
            ("grid-row:1;width:10px", ""),
            ("grid-row:2;width:10px", ""),
            ("grid-row:3;width:10px", ""),
        ] {
            let child = doc.append_element(grid, "div");
            set_attr(&mut doc, child, "style", rule);
            if !text.is_empty() {
                doc.append_child(child, dom::NodeData::Text(text.into()));
            }
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 300., &Stub, &HashMap::new(), None);
        let lanes = find_box(&tree, &|b| b.node == Some(grid)).unwrap();
        assert_eq!(
            lanes.grid_geometry.as_ref().unwrap().tracks[1],
            [20., 10., 70.]
        );
        assert_eq!(
            lanes
                .children
                .iter()
                .map(|child| child.dimensions.content.x)
                .collect::<Vec<_>>(),
            [0., 18., 30., 30., 0.]
        );
    }

    #[test]
    fn capped_inline_grid_distinguishes_auto_and_intrinsic_items() {
        for (width, expected) in [("auto", 50.), ("fit-content", 100.)] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                "display:inline-grid;grid-template-columns:minmax(auto,50px)",
            );
            let item = doc.append_element(grid, "div");
            set_attr(&mut doc, item, "style", &format!("width:{width}"));
            let content = doc.append_element(item, "div");
            set_attr(&mut doc, content, "style", "width:100px;height:10px");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let container = find_box(&tree, &|b| b.node == Some(grid)).unwrap();
            assert_eq!(container.dimensions.content.width, expected, "{width}");
        }
    }

    #[test]
    fn overlapping_grid_items_keep_text_inside_their_stacking_context() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        let grid = doc.append_element(body, "div");
        set_attr(&mut doc, grid, "style", "display:grid");
        for z in [1, 2] {
            let item = doc.append_element(grid, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("grid-area:1 / 1;z-index:{z};background:blue"),
            );
            doc.append_child(item, dom::NodeData::Text("ink".into()));
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let item = find_box(&tree, &|b| b.stacked_item).unwrap();
        assert_eq!(collect_text_box_list(item).len(), 1);
    }

    #[test]
    fn column_flex_basis_releases_only_the_scrollable_block_minimum() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            parent,
            "style",
            "display:flex;flex-direction:column",
        );
        let items=["hidden clip","clip hidden"].map(|overflow|{
            let grid=doc.append_element(parent,"div");
            set_attr(&mut doc,grid,"style",&format!("display:grid-lanes;grid-template-columns:auto;flex-basis:0px;width:100px;overflow:{overflow}"));
            let content=doc.append_element(grid,"div");
            set_attr(&mut doc,content,"style","height:100px");
            grid
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, items[0]).height, 100.);
        assert_eq!(rect_of(&tree, items[1]).height, 0.);
    }

    #[test]
    fn row_lane_items_wrap_to_available_inline_space() {
        let rects = grid_item_rects(
            "display:grid-lanes;width:10px;grid-template-rows:auto;font:10px/1 monospace",
            &[("", "word word")],
        );
        assert!(rects[0].width > 10.);
        assert_eq!(rects[0].height, 20.);
    }

    #[test]
    fn vertical_grid_float_respects_parent_min_content_height() {
        let rects = grid_item_rects(
            "writing-mode:vertical-lr;height:min-content",
            &[("float:left;display:grid;grid-template-columns:minmax(40px,90px);grid-template-rows:30px", "")],
        );
        assert_eq!(rects[0].height, 40.);
    }

    #[test]
    fn grid_text_field_keeps_its_minimum_height_with_scrollable_overflow() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;height:8px;grid-template-rows:auto auto",
        );
        let fields = ["visible", "auto"].map(|overflow| {
            let input = doc.append_element(grid, "input");
            set_attr(&mut doc, input, "style", &format!("overflow:{overflow}"));
            input
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(
            rect_of(&tree, fields[0]).height,
            rect_of(&tree, fields[1]).height
        );
        assert!(rect_of(&tree, fields[1]).height > 4.);
    }

    #[test]
    fn grid_automatic_minimum_tracks_the_scrollable_axis() {
        let rects = grid_item_rects(
            "display:grid;width:0;grid-template-columns:auto auto",
            &[
                ("overflow:hidden clip", "wide"),
                ("overflow:clip hidden", "wide"),
            ],
        );
        assert_eq!(rects[0].width, 0.);
        assert!(rects[1].width > 0.);
    }

    fn grid_item_rects(container: &str, items: &[(&str, &str)]) -> Vec<Rect> {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, grid, "style", container);
        for &(rule, text) in items {
            let child = doc.append_element(grid, "div");
            set_attr(&mut doc, child, "style", rule);
            if !text.is_empty() {
                doc.append_child(child, dom::NodeData::Text(text.into()));
            }
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let lanes = find_box(&tree, &|b| b.node == Some(grid)).unwrap();
        lanes
            .children
            .iter()
            .map(|child| child.dimensions.border_box())
            .collect()
    }

    #[test]
    fn vertical_text_wraps_before_advancing_the_row_lane() {
        let items = grid_item_rects(
            "display:inline grid-lanes;grid-template-rows:min-content;column-gap:3px;font:10px/1 monospace",
            &[("writing-mode:vertical-rl", "X X"), ("width:10px", "")],
        );
        assert_eq!(items[0].width, 20.);
        assert_eq!(items[1].x - items[0].x, 23.);
    }

    #[test]
    fn vertical_spanning_text_grows_rows_to_its_inline_width() {
        let items = grid_item_rects(
            "display:grid;height:100px;grid-template-rows:repeat(2,fit-content(50px));row-gap:4px",
            &[(
                "writing-mode:vertical-lr;grid-row:1/-1;font-size:10px",
                "abc def",
            )],
        );
        assert_eq!(items[0].height, 42.);
    }

    #[test]
    fn nested_canvas_contribution_tracks_the_height_of_a_stretched_grid_item() {
        for height in ["auto", "100%"] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                "display:grid;width:0;grid-template-columns:auto auto",
            );
            let item = doc.append_element(grid, "div");
            set_attr(&mut doc, item, "style", &format!("height:{height}"));
            let canvas = doc.append_element(item, "canvas");
            set_attr(&mut doc, canvas, "width", "20");
            set_attr(&mut doc, canvas, "height", "10");
            set_attr(&mut doc, canvas, "style", "height:100%");
            let other = doc.append_element(grid, "div");
            let tall = doc.append_element(other, "div");
            set_attr(&mut doc, tall, "style", "height:60px");
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let item = find_box(&root, &|b| b.node == Some(item)).unwrap();
            assert_eq!(item.dimensions.content.width, 120., "{height}");
        }
    }

    #[test]
    fn lane_min_content_includes_the_resolved_image_ratio() {
        for axis in ["columns", "rows"] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(&mut doc,grid,"style",&format!("display:inline-grid-lanes;width:min-content;height:200px;grid-template-{axis}:auto"));
            let canvas = doc.append_element(grid, "canvas");
            set_attr(&mut doc, canvas, "style", "height:100%;width:auto");
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let grid = find_box(&root, &|b| b.node == Some(grid)).unwrap();
            assert_eq!(grid.dimensions.content.width, 400., "{axis}");
        }
    }

    #[test]
    fn row_lanes_advance_by_image_width_after_percentage_height_resolves() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid-lanes;width:400px;grid-template-rows:50px;gap:10px",
        );
        let canvas = doc.append_element(grid, "canvas");
        set_attr(&mut doc, canvas, "style", "height:100%;width:auto");
        let next = doc.append_element(grid, "div");
        set_attr(&mut doc, next, "style", "width:20px");
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let rect = |id| {
            find_box(&root, &|b| b.node == Some(id))
                .unwrap()
                .dimensions
                .content
        };
        assert_eq!(rect(canvas).width, 100.);
        assert_eq!(rect(next).x - rect(canvas).x, 110.);
    }

    #[test]
    fn automatic_grid_canvas_transfers_percentage_constraints_across_axes() {
        for (constraint, expected) in [
            ("max-width:50%", (150., 75.)),
            ("max-height:50%", (200., 100.)),
        ] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                "display:grid;width:300px;grid-template-rows:200px;align-items:baseline",
            );
            let canvas = doc.append_element(grid, "canvas");
            set_attr(&mut doc, canvas, "style", constraint);
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let rect = find_box(&tree, &|b| b.node == Some(canvas))
                .unwrap()
                .dimensions
                .content;
            assert_eq!((rect.width, rect.height), expected, "{constraint}");
        }
    }

    #[test]
    fn grid_measures_only_the_requested_baseline_for_wrapped_text() {
        let items = [
            ("font-size:10px;line-height:10px", "one two"),
            ("font-size:10px;line-height:10px", "one"),
        ];
        for (align, offset) in [("baseline", 0.), ("last baseline", 10.)] {
            let rects = grid_item_rects(
                &format!("display:grid;grid-template-columns:32px 32px;align-items:{align}"),
                &items,
            );
            assert_eq!(rects[0].height, 20.);
            assert_eq!(rects[1].y - rects[0].y, offset, "{align}");
        }
    }

    #[test]
    fn fixed_grid_minima_grow_to_content_before_auto_stretch() {
        let grid = "display:grid;grid-template-columns:[photo] minmax(520px,auto) [headline] minmax(355px,auto)";
        for (width, expected) in [(800, 355.), (899, 379.)] {
            let rects = grid_item_rects(
                &format!("{grid};width:{width}px"),
                &[("", ""), ("", &"word ".repeat(40))],
            );
            assert_eq!(rects[0].width, 520.);
            assert_eq!(rects[1].width, expected);
        }
        let rects = grid_item_rects(&format!("{grid};width:899px"), &[("", ""), ("", "")]);
        assert_eq!(rects[0].width, 532.);
        assert_eq!(rects[1].width, 367.);
    }

    #[test]
    fn mixed_repeat_counts_subtract_fixed_breadths_from_spans() {
        let items = [("height:300px;width:100px;grid-row:span 2", ""); 2];
        let rects = grid_item_rects("display:grid-lanes;grid-template-rows:repeat(auto-fill,100px auto);height:500px;width:300px",&items);
        assert_eq!(rects[1].x - rects[0].x, 100.);
        assert_eq!(rects[1].y, rects[0].y);
    }

    #[test]
    fn fit_content_rows_respect_explicit_and_automatic_minimums() {
        let rects = grid_item_rects(
            "display:grid;grid-template-columns:60px;grid-auto-rows:fit-content(10px);height:100px",
            &[
                ("font:20px/1 monospace;min-height:0", "A"),
                ("font:20px/1 monospace", "B"),
            ],
        );
        assert_eq!(rects[0].height, 10.);
        assert_eq!(rects[1].height, 20.);
    }

    #[test]
    fn inline_row_lanes_include_items_packed_before_a_subgrid() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:inline-grid-lanes;grid-template-rows:40px 40px;column-gap:5px",
        );
        let first = doc.append_element(grid, "div");
        set_attr(&mut doc, first, "style", "width:20px;grid-row:1");
        let sub = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            sub,
            "style",
            "display:grid;grid-template-rows:subgrid;grid-template-columns:auto;grid-row:1/3",
        );
        let item = doc.append_element(sub, "div");
        set_attr(&mut doc, item, "style", "width:30px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let grid = find_box(&tree, &|b| b.node == Some(grid)).unwrap();
        assert_eq!(grid.dimensions.content.width, 55.);
    }

    #[test]
    fn inline_column_flow_includes_implicit_columns_created_by_spans() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:inline-grid;grid-template-rows:20px 20px;grid-auto-flow:column;column-gap:2px",
        );
        for rule in [
            "width:15px",
            "width:15px;grid-column:span 2",
            "width:15px;grid-column:span 2",
        ] {
            let item = doc.append_element(grid, "div");
            set_attr(&mut doc, item, "style", rule);
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let grid = find_box(&tree, &|b| b.node == Some(grid)).unwrap();
        assert_eq!(grid.dimensions.content.width, 32.);
    }

    #[test]
    fn spanning_item_uses_unbounded_rows_before_growing_finite_limits() {
        let items = [
            ("grid-area:1/1/3/2;height:60px", ""),
            ("grid-area:1/2;height:20px", ""),
            ("grid-area:2/2", ""),
        ];
        let rects = grid_item_rects(
            "display:grid;grid-template-columns:30px 30px;row-gap:4px",
            &items,
        );
        assert_eq!(rects[2].height, 36.);
        assert_eq!(rects[2].y - rects[1].y, 24.);
    }

    #[test]
    fn positioned_grid_shrink_to_fit_includes_tracks_outside_the_viewport() {
        for implicit in [false, true] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            let template = if implicit {
                "grid-auto-rows:1px;grid-auto-columns:1px"
            } else {
                "grid-template:repeat(9999,1px) / repeat(9999,1px)"
            };
            set_attr(
                &mut doc,
                grid,
                "style",
                &format!("position:absolute;display:grid;{template}"),
            );
            if implicit {
                for rule in [
                    "grid-row-end:10000;grid-column-end:10000",
                    "grid-row-start:-10000;grid-column-start:-10000",
                ] {
                    let child = doc.append_element(grid, "div");
                    set_attr(&mut doc, child, "style", rule);
                }
            }
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let rect = find_box(&root, &|b| b.node == Some(grid))
                .unwrap()
                .dimensions
                .content;
            let extent = if implicit { 19998. } else { 9999. };
            assert_eq!((rect.width, rect.height), (extent, extent));
        }
    }

    #[test]
    fn definite_auto_rows_grow_from_explicit_minimum_to_content() {
        for (height, expected) in [(10, 30.), (40, 40.), (100, 60.)] {
            let rects=grid_item_rects(&format!("display:grid;grid-template-columns:100px 20px;grid-template-rows:auto;height:{height}px;align-content:start"),
                &[("min-height:30px;line-height:60px","X"),("","")]);
            assert_eq!(rects[1].height, expected, "{height}");
        }
    }

    #[test]
    fn percentage_row_gap_resolves_after_intrinsic_height_and_constraints() {
        for (min_height, offset) in [(0, 61.2), (140, 66.)] {
            let rects = grid_item_rects(
                &format!("display:grid;grid-template-rows:40px 40px;row-gap:calc(12px + 10%);min-height:{min_height}px"),
                &[("", ""), ("", "")],
            );
            assert!((rects[1].y - rects[0].y - offset).abs() < 0.01);
        }
    }

    #[test]
    fn spanning_items_redistribute_after_cyclic_rows_resolve() {
        for middle in ["60%", "calc(50% + 4px)"] {
            let rects = grid_item_rects(
                &format!("display:grid;grid-template-columns:30px 30px;grid-template-rows:auto {middle} auto"),
                &[("grid-area:1/1/4/2;height:40px", ""),
                  ("grid-area:1/2", ""), ("grid-area:2/2", ""), ("grid-area:3/2", "")],
            );
            assert_eq!(
                [rects[1].height, rects[2].height, rects[3].height],
                [8., 24., 8.]
            );
        }
    }

    #[test]
    fn overlapping_row_spans_plan_against_the_same_track_sizes() {
        let items = [
            ("grid-area:1/1/3/2;height:80px", ""),
            ("grid-area:2/1/4/2;height:80px", ""),
            ("grid-area:1/2", ""),
            ("grid-area:2/2", ""),
            ("grid-area:3/2", ""),
        ];
        let rects = grid_item_rects(
            "display:grid;grid-template-columns:30px 30px;grid-template-rows:repeat(3,auto)",
            &items,
        );
        for row in &rects[2..] {
            assert_eq!(row.height, 40.);
        }
    }

    #[test]
    fn cyclic_percentage_has_no_synthesized_baseline_during_grid_sizing() {
        let rects = grid_item_rects(
            "display:grid;grid-template-columns:100px 100px;align-items:baseline",
            &[("height:50px", ""), ("height:200%", "")],
        );
        assert_eq!(rects[1].height, 100.);
        assert_eq!(rects[1].y, rects[0].y);
    }

    #[test]
    fn spanning_grid_item_sizes_intrinsic_maxima_and_capped_minima() {
        let rects = grid_item_rects(
            "display:grid;grid-template-columns:repeat(2,minmax(0,min-content));grid-template-rows:repeat(2,minmax(min-content,10px));width:120px;height:120px",
            &[("grid-area:1/1/3/3;width:30px;height:30px",""), ("grid-area:1/1","")],
        );
        assert_eq!(rects[1].width, 15.);
        assert_eq!(rects[1].height, 15.);
    }

    #[test]
    fn spanning_grid_item_grows_only_intrinsic_tracks_after_gaps() {
        let items = [
            ("grid-column:1 / 4;width:150px", ""),
            ("grid-row:2;grid-column:2", ""),
            ("grid-row:2;grid-column:3", ""),
        ];
        let rects=grid_item_rects("display:grid;width:400px;grid-template-columns:30px auto auto;gap:10px;justify-content:start",&items);
        assert_eq!(rects[1].width, 50.);
        assert_eq!(rects[2].x - rects[1].x, 60.);
    }

    #[test]
    fn row_lanes_align_the_packed_extent_as_one_subject() {
        let rects = grid_item_rects(
            "display:grid-lanes;grid-template-rows:20px;width:150px;justify-content:space-around",
            &[("width:20px", ""), ("width:30px", "")],
        );
        assert_eq!(rects[0].x, 50.);
        assert_eq!(rects[1].x, 70.);
    }

    #[test]
    fn last_lane_item_stretches_to_the_container_edge() {
        let rows=grid_item_rects("display:grid-lanes;width:300px;height:50px;grid-template-rows:50px;justify-items:stretch;gap:10px",&[("width:100px",""),("","X")]);
        assert_eq!(rows[1].width, 190.);
        let columns=grid_item_rects("display:grid-lanes;width:50px;height:300px;grid-template-columns:50px;align-items:stretch;gap:10px",&[("height:100px",""),("","X")]);
        assert_eq!(columns[1].height, 190.);
    }

    #[test]
    fn intrinsic_lane_repeats_include_items_in_a_shared_track() {
        for (axis, index) in [("columns", 0), ("rows", 1)] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(&mut doc,grid,"style",&format!("display:grid-lanes;width:600px;height:600px;grid-template-{axis}:repeat(auto-fill,auto)"));
            let sub = doc.append_element(grid, "div");
            set_attr(
                &mut doc,
                sub,
                "style",
                &format!("display:grid;width:100px;height:100px;grid-template-{axis}:subgrid"),
            );
            let item = doc.append_element(sub, "div");
            set_attr(&mut doc, item, "style", "width:130px;height:130px");
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let grid = find_box(&root, &|b| b.node == Some(grid)).unwrap();
            assert_eq!(
                grid.grid_geometry.as_ref().unwrap().tracks[index],
                [150.; 4],
                "{axis}"
            );
        }
    }

    #[test]
    fn lane_repeat_distributes_spanning_contributions_across_tracks() {
        let rects=grid_item_rects("display:grid-lanes;width:320px;column-gap:10px;grid-template-columns:repeat(auto-fill,auto)",&[("width:100px;height:10px",""),("grid-column:span 2;width:210px;height:10px","")]);
        assert_eq!(rects[1].x - rects[0].x, 110.);
    }

    #[test]
    fn grid_auto_repeat_fits_the_content_box_inside_definite_maxima() {
        for (sizing, expected) in [("content-box", (320., 220.)), ("border-box", (220., 170.))] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, grid, "style", &format!("display:grid;grid:repeat(auto-fill,50px)/repeat(auto-fill,100px);max-width:300px;max-height:200px;width:max-content;border:10px solid;box-sizing:{sizing}"));
            let item = doc.append_element(grid, "div");
            set_attr(&mut doc, item, "style", "grid-row:-2;grid-column:-2");
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let r = find_box(&root, &|b| b.node == Some(grid))
                .unwrap()
                .dimensions
                .border_box();
            assert_eq!((r.width, r.height), expected, "{sizing}");
        }
    }

    #[test]
    fn overflow_propagated_to_viewport_allows_body_margin_collapse() {
        for (overflow, y) in [("visible", 16.), ("hidden", 24.)] {
            let mut doc = dom::Document::new();
            let html = doc.append_element(doc.root(), "html");
            let body = doc.append_element(html, "body");
            let child = doc.append_element(body, "div");
            set_attr(&mut doc, html, "style", &format!("overflow:{overflow}"));
            set_attr(&mut doc, body, "style", "overflow:hidden;margin:8px");
            set_attr(&mut doc, child, "style", "margin-top:16px;height:10px");
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&root, child).y, y, "{overflow}");
        }
    }

    #[test]
    fn auto_fill_uses_hypothetical_size_only_for_counting_lanes() {
        let rows = grid_item_rects(
            "display:grid-lanes;grid-template-rows:repeat(auto-fill,auto);height:200px;width:100px",
            &[("grid-row:-2;height:50px;width:100px", "")],
        );
        assert_eq!(rows[0].y, 112.5);
        let cols = grid_item_rects("display:grid-lanes;grid-template-columns:repeat(auto-fill,auto);height:100px;width:200px", &[("grid-column:-2;width:50px;height:100px","")]);
        assert_eq!(cols[0].x, 112.5);
    }

    #[test]
    fn grid_relative_insets_resolve_against_the_area_after_placement() {
        let mut rects = grid_item_rects(
            "display:grid;grid-template-columns:40px 80px;grid-template-rows:60px 90px",
            &[
                ("position:relative;left:25%;top:-50%", ""),
                ("", ""),
                ("", ""),
            ],
        );
        // Positioned items paint after their static siblings.
        rects.sort_by(|a, b| a.y.total_cmp(&b.y));
        assert_eq!((rects[0].x, rects[0].y), (10., -30.));
        assert_eq!((rects[1].x, rects[1].y), (40., 0.));
        assert_eq!((rects[2].x, rects[2].y), (0., 60.));
    }

    #[test]
    fn subgrid_lines_stay_aligned_despite_self_alignment() {
        let rects = grid_item_rects("display:grid;grid-template:100px / 100px", &[("display:grid;grid-template:subgrid / subgrid;place-self:end center;margin:10px;padding:10px;border:10px solid","")]);
        assert_eq!(
            (rects[0].x, rects[0].y, rects[0].width, rects[0].height),
            (10., 10., 80., 80.)
        );
    }

    #[test]
    fn grid_without_in_flow_items_does_not_size_implicit_tracks() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, grid, "style", "display:grid;position:relative;width:min-content;grid-auto-columns:200px;grid-auto-rows:200px");
        let item = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            item,
            "style",
            "position:absolute;width:40px;height:10px",
        );
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let rect = rect_of(&root, grid);
        assert_eq!((rect.width, rect.height), (0., 0.));
    }

    #[test]
    fn invalid_grid_span_rejects_both_sides_of_the_shorthand() {
        let rects = grid_item_rects(
            "display:grid;grid-template-columns:30px 40px",
            &[("", ""), ("grid-column:span / span 3;grid-row:1", "")],
        );
        assert_eq!((rects[1].x, rects[1].width), (0., 30.));
    }

    #[test]
    fn grid_lane_reversal_changes_the_static_origin_on_each_axis() {
        for (direction, expected) in [
            ("column fill-reverse", (0., 80.)),
            ("column track-reverse", (180., 0.)),
            ("row fill-reverse", (180., 0.)),
            ("row track-reverse", (0., 80.)),
        ] {
            let rects=grid_item_rects(&format!("display:grid-lanes;position:relative;grid-lanes-direction:{direction};width:200px;height:100px"), &[("position:absolute;width:20px;height:20px","")]);
            assert_eq!((rects[0].x, rects[0].y), expected, "{direction}");
        }
    }

    #[test]
    fn grid_fractional_rows_resolve_against_their_intrinsic_extent() {
        let rects = grid_item_rects(
            "display:grid;grid-template-rows:repeat(2,minmax(0,0.4fr))",
            &[("grid-row:2;height:100px", "")],
        );
        assert_eq!(rects[0].y, 32.);
    }

    #[test]
    fn negative_final_line_in_an_empty_explicit_grid_is_the_first_line() {
        let rects = grid_item_rects(
            "display:grid;grid-auto-columns:2px 3px;grid-auto-rows:2px 3px",
            &[
                ("grid-area:1/1/-1/-1", ""),
                ("grid-area:-1/-1", ""),
                ("grid-area:2/2", ""),
            ],
        );
        assert_eq!((rects[0].x, rects[0].y), (rects[1].x, rects[1].y));
        assert_eq!((rects[1].width, rects[1].height), (2., 2.));
        assert_eq!((rects[2].width, rects[2].height), (3., 3.));
    }

    #[test]
    fn percentage_height_transfers_through_ratio_to_inline_grid_width() {
        let rects = grid_item_rects(
            "display:inline-grid;grid-template-rows:40px 50px;row-gap:10px",
            &[("grid-row:1/3;aspect-ratio:2;height:50%", "")],
        );
        assert_eq!((rects[0].width, rects[0].height), (100., 50.));
    }

    #[test]
    fn automatic_grid_minimum_accounts_for_margins_before_track_clamping() {
        let rects = grid_item_rects(
            "display:grid;width:0;grid-template-columns:minmax(auto,40px)",
            &[("margin-left:20px", "xxxxxxxxxx"), ("grid-row:2", "")],
        );
        assert_eq!(rects[1].width, 40.);
    }

    #[test]
    fn specified_grid_row_minimum_overrides_fixed_growth_limit() {
        let rects = grid_item_rects(
            "display:grid;grid-auto-rows:minmax(auto,40px)",
            &[("min-height:100px", ""), ("", "")],
        );
        assert_eq!(rects[1].y - rects[0].y, 100.);
    }

    #[test]
    fn spanning_auto_tracks_honor_a_minimum_larger_than_the_preferred_width() {
        let rects = grid_item_rects(
            "display:grid;width:10px;grid-template-columns:auto auto",
            &[
                ("grid-column:span 2;width:60px;min-width:70px", ""),
                ("grid-column:1", ""),
            ],
        );
        assert_eq!(rects[1].width, 35.);
    }

    #[test]
    fn spanning_subgrid_items_share_the_parent_tracks_in_both_axes() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc,grid,"style","display:inline-grid;grid-template-columns:repeat(6,auto);grid-template-rows:repeat(4,auto)");
        let sub = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            sub,
            "style",
            "display:grid;grid-area:1/1/-1/-1;grid-template:subgrid / subgrid",
        );
        for span in [2, 4, 4, 2] {
            let item = doc.append_element(sub, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("grid-column:span {span};grid-row:span 2;width:60px;height:30px"),
            );
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 400., 200., &Stub, &HashMap::new(), None);
        let rect = rect_of(&tree, grid);
        assert_eq!((rect.width, rect.height), (120., 60.));
    }

    #[test]
    fn standalone_subgrid_constraints_limit_overflowing_contributions() {
        for rule in ["width:100px", "width:max-content;max-width:100px"] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                "display:inline-grid;grid-template-rows:100px",
            );
            let sub = doc.append_element(grid, "div");
            set_attr(
                &mut doc,
                sub,
                "style",
                &format!("display:grid;grid-template-rows:subgrid;{rule}"),
            );
            let item = doc.append_element(sub, "div");
            set_attr(&mut doc, item, "style", "width:200px");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 400., 200., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, grid).width, 100., "{rule}");
        }
    }

    #[test]
    fn fit_content_row_wraps_vertical_text_before_column_sizing() {
        let rects=grid_item_rects(
            "display:grid;width:fit-content;grid-template-rows:fit-content(25px);align-content:start;justify-content:start",
            &[("writing-mode:vertical-lr;font:20px/1 monospace","X X X X")],
        );
        assert_eq!(rects[0].height, 25.);
        assert_eq!(rects[0].width, 80.);
    }

    #[test]
    fn orthogonal_text_wraps_inside_definite_flexible_rows() {
        let rects = grid_item_rects(
            "display:grid;height:100px;width:100px;grid-template-rows:repeat(4,1fr)",
            &[
                ("writing-mode:vertical-lr;font:20px/1 monospace", "X X X X"),
                ("grid-row:2", ""),
            ],
        );
        assert_eq!(rects[1].y - rects[0].y, 25.);
        assert_eq!(rects[1].height, 25.);
    }

    #[test]
    fn grid_auto_columns_grow_to_max_content_before_stretching() {
        let rects = grid_item_rects(
            "display:grid;width:300px;grid-template-columns:auto auto",
            &[("", "XX"), ("", "XX XX")],
        );
        assert!(rects[1].width > rects[0].width);
        assert_eq!(rects[0].width + rects[1].width, 300.);
    }

    #[test]
    fn fit_content_grid_includes_gaps_between_implicit_columns() {
        let rects = grid_item_rects(
            "display:grid;width:fit-content;column-gap:15px",
            &[
                ("grid-column:1;width:30px", ""),
                ("grid-column:2;width:50px", ""),
                ("grid-column:1 / 3;grid-row:2", ""),
            ],
        );
        assert_eq!(rects[2].width, 95.);
    }

    #[test]
    fn grid_ignores_preserved_whitespace_only_runs() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, grid, "style", "display:grid;white-space:pre");
        doc.append_child(grid, dom::NodeData::Text("\n  \t".into()));
        doc.append_element(grid, "div");
        doc.append_child(grid, dom::NodeData::Text("\n".into()));
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 400., 300., &Stub, &HashMap::new(), None);
        let item = find_box(&root, &|b| b.node == Some(grid)).unwrap();
        assert_eq!(item.children.len(), 1);
    }

    #[test]
    fn inline_grid_sizes_implicit_columns_before_percentage_resolution() {
        let rects = grid_item_rects(
            "display:inline-grid;grid-template-columns:50%;justify-content:space-between",
            &[
                ("grid-column:1;width:90px", ""),
                ("grid-column:2;width:30px", ""),
            ],
        );
        assert_eq!(rects[1].x - rects[0].x, 90.);
    }

    #[test]
    fn flex_fraction_includes_direct_and_subgridded_items() {
        for (direct, nested, unit) in [(20, 10, 20.), (10, 60, 30.)] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            let item = doc.append_element(grid, "div");
            let sub = doc.append_element(grid, "div");
            let leaf = doc.append_element(sub, "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                "display:inline-grid;grid-template-columns:1fr 2fr 3fr",
            );
            set_attr(&mut doc, item, "style", &format!("width:{direct}px"));
            set_attr(
                &mut doc,
                sub,
                "style",
                "display:grid;grid-template-columns:subgrid;grid-column:2/span 2",
            );
            set_attr(&mut doc, leaf, "style", &format!("width:{nested}px"));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, grid).width, 6. * unit);
            assert_eq!(rect_of(&tree, sub).width, 5. * unit);
        }
    }

    #[test]
    fn implicit_column_adds_to_inline_grid_flex_fraction() {
        let rects = grid_item_rects(
            "display:inline-grid;grid-template-columns:minmax(0,1fr)",
            &[("width:50px", ""), ("grid-column:2;width:25px", "")],
        );
        assert_eq!(rects[1].x - rects[0].x, 50.);
    }

    #[test]
    fn empty_auto_fit_columns_collapse_before_inline_grid_shrink_to_fit() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:inline-grid;min-width:75px;grid-template-columns:repeat(auto-fit,30px)",
        );
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 500., 300., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&root, grid).width, 75.);
    }

    #[test]
    fn max_content_grid_distributes_spanning_text_before_maximizing_auto_tracks() {
        let items = grid_item_rects(
            "display:grid;grid-template-columns:auto auto;width:max-content;font-size:10px",
            &[
                ("grid-column:1/-1", "XX XX XX"),
                ("grid-column:2", "XX XX XX"),
            ],
        );
        assert_eq!(items[0].width, 66.);
        assert_eq!(items[1].width, 48.);
    }

    #[test]
    fn inline_grid_auto_repeat_resolves_minimum_against_parent_width() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let grid = doc.append_element(parent, "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:inline-grid;min-width:60%;grid-template-columns:repeat(auto-fill,50px)",
        );
        for (width, expected) in [(100, 100.), (200, 150.)] {
            set_attr(&mut doc, parent, "style", &format!("width:{width}px"));
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let item = find_box(&root, &|b| b.node == Some(grid)).unwrap();
            assert_eq!(item.dimensions.content.width, expected);
        }
    }

    #[test]
    fn column_flow_intrinsic_width_tracks_the_definite_row_count() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let grid = doc.append_element(parent, "div");
        set_attr(&mut doc, grid, "style", "display:grid;grid-auto-flow:column;height:100%;grid-template-rows:repeat(auto-fill,40px);grid-auto-columns:30px 50px;column-gap:5px");
        for _ in 0..4 {
            doc.append_element(grid, "div");
        }
        for (height, expected) in [(80, 85.), (160, 30.)] {
            set_attr(
                &mut doc,
                parent,
                "style",
                &format!("width:max-content;height:{height}px"),
            );
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let item = find_box(&root, &|b| b.node == Some(parent)).unwrap();
            assert_eq!(item.dimensions.content.width, expected);
        }
    }

    #[test]
    fn longer_row_spans_grow_rows_not_already_sized_by_shorter_spans() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;grid-template-rows:repeat(4,auto)",
        );
        for (span, height) in [(3, 240), (2, 80)] {
            let item = doc.append_element(grid, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("grid-row:{}/span {span};height:{height}px", span - 1),
            );
        }
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let grid = find_box(&root, &|b| b.node == Some(grid)).unwrap();
        assert_eq!(
            grid.grid_geometry.as_ref().unwrap().tracks[1],
            [40., 40., 100., 100.]
        );
    }

    #[test]
    fn grid_lanes_counts_intrinsic_repeats_by_track_sizing_function() {
        // At 10px the stub measures a 4-letter word at 24px and the
        // whole unwrapped phrase at 54px.
        for (track, count) in [
            ("min-content", 5),
            ("max-content", 2),
            ("minmax(min-content,min-content)", 5),
            ("minmax(max-content,max-content)", 2),
            ("min-content max-content", 2),
        ] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(&mut doc,grid,"style",&format!("display:grid-lanes;font-size:10px;width:125px;grid-template-columns:repeat(auto-fill,{track})"));
            for _ in 0..5 {
                let item = doc.append_element(grid, "div");
                doc.append_child(item, dom::NodeData::Text("abcd efgh".into()));
            }
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let grid = find_box(&root, &|b| b.node == Some(grid)).unwrap();
            assert_eq!(
                grid.grid_geometry.as_ref().unwrap().tracks[0].len(),
                count,
                "{track}"
            );
        }
    }

    #[test]
    fn implicit_rows_contribute_after_auto_repeat_counting() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc,grid,"style","display:grid;grid-template-rows:repeat(auto-fill,30px);grid-auto-rows:50px;row-gap:20px;max-height:90px");
        for _ in 0..3 {
            doc.append_element(grid, "div");
        }
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let grid = find_box(&root, &|b| b.node == Some(grid)).unwrap();
        assert_eq!(grid.dimensions.content.height, 90.);
        assert_eq!(
            grid.children[2].dimensions.content.y - grid.dimensions.content.y,
            100.
        );
    }

    #[test]
    fn flexible_grid_rows_respect_percentage_max_height() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "height:250px");
        let grid = doc.append_element(parent, "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;grid-template-rows:repeat(4,minmax(0,1fr));max-height:80%",
        );
        let item = doc.append_element(grid, "div");
        set_attr(&mut doc, item, "style", "height:100px;grid-row:4");
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let grid = find_box(&root, &|b| b.node == Some(grid)).unwrap();
        assert_eq!(grid.dimensions.content.height, 200.);
        assert_eq!(
            grid.children[0].dimensions.content.y - grid.dimensions.content.y,
            150.
        );
    }

    #[test]
    fn grid_indefinite_fractions_share_intrinsic_and_constrained_space() {
        for (limit, y) in [
            ("", 100.),
            ("min-height:240px", 120.),
            ("max-height:150px", 100.),
        ] {
            let rects = grid_item_rects(
                &format!("display:grid;grid-template-rows:1fr 1fr;{limit}"),
                &[("height:100px", ""), ("", "")],
            );
            assert_eq!(rects[1].y, y, "{limit}");
            assert_eq!(
                rects[1].height,
                if limit.starts_with("max-") { 50. } else { y },
                "{limit}"
            );
        }
    }

    #[test]
    fn grid_flexible_auto_repeat_wraps_and_collapses_unused_gutters() {
        let items = [("height:20px", ""); 3];
        for (width, mode, expected) in [
            (320, "auto-fit", 100.),
            (320, "auto-fill", 56.),
            (150, "auto-fit", 70.),
        ] {
            let rects = grid_item_rects(
                &format!(
                    "display:grid;width:{width}px;gap:10px;grid-template-columns:repeat({mode},minmax(50px,1fr))"
                ),
                &items,
            );
            assert_eq!(rects[0].width, expected, "{mode} {width}");
            assert_eq!(rects[1].x, expected + 10.);
            assert_eq!(rects[2].y, if width == 150 { 30. } else { 0. });
        }
    }

    #[test]
    fn auto_fit_keeps_spanned_and_explicit_tracks() {
        let rects = grid_item_rects(
            "display:grid;width:320px;gap:10px;grid-template-columns:repeat(auto-fit,minmax(50px,1fr))",
            &[("grid-column:1 / 3", ""), ("grid-column:5", "")],
        );
        assert_eq!(rects[0].width, 210.);
        assert_eq!((rects[1].x, rects[1].width), (220., 100.));
    }

    #[test]
    fn zero_repeat_breadth_only_has_a_floor_during_counting() {
        let zero = [style::TrackSize::AutoRepeatFill(0.)];
        assert_eq!(
            resolve_unmeasured_grid_tracks(&zero, 5., 0., 1),
            vec![0.; 5]
        );
        assert_eq!(
            resolve_unmeasured_grid_tracks(&zero, f32::MAX, 0., 1).len(),
            style::MAX_GRID_TRACKS
        );
    }

    #[test]
    fn grid_auto_columns_reserve_max_content_before_sharing_free_space() {
        let items = [
            ("width:max-content", "XXXXX XXXXX"),
            ("width:max-content", "XX"),
        ];
        for (width, second_x) in [(60, 66.), (98, 76.)] {
            let rects = grid_item_rects(
                &format!(
                    "display:grid;grid-template-columns:auto auto;width:{width}px;font-size:10px;line-height:10px"
                ),
                &items,
            );
            assert_eq!((rects[0].width, rects[0].height), (66., 10.));
            assert_eq!((rects[1].x, rects[1].width), (second_x, 12.));
        }
    }

    #[test]
    fn auto_columns_grow_to_max_content_before_flexible_columns_expand() {
        for (width, auto_width) in [(200, 42.), (46, 36.), (30, 24.)] {
            for flex in ["1fr", "minmax(0,1fr)"] {
                let rects = grid_item_rects(
                    &format!(
                        "display:grid;width:{width}px;grid-template-columns:{flex} auto;gap:10px;font-size:10px"
                    ),
                    &[("", ""), ("", "XX XXXX")],
                );
                let flexible = (width as f32 - 10. - auto_width).max(0.);
                assert_eq!(rects[0].width, flexible);
                assert_eq!((rects[1].x, rects[1].width), (flexible + 10., auto_width));
            }
        }
    }

    #[test]
    fn row_lane_placement_counts_margins_and_clears_the_whole_span() {
        let rects = grid_item_rects(
            "display:grid-lanes;grid-template-rows:auto auto auto;width:300px;fit-tolerance:0",
            &[
                ("grid-row:1;width:100px;height:100px;margin-right:40px", ""),
                ("grid-row:2;width:100px;height:100px;margin-bottom:10px", ""),
                ("grid-row:3;width:100px;height:100px;margin-right:40px", ""),
                ("width:100px;height:100px", ""),
                ("width:100px;height:100px;margin-left:-20px", ""),
                ("width:100px;grid-row:span 2", ""),
            ],
        );
        // Item 4 leaves the cursor on row 3. With rows 1 and 3 tied at
        // 140px, item 5 takes row 3. The two-row item then fits rows 1–2.
        let coords: Vec<_> = rects.iter().map(|r| (r.x, r.y, r.height)).collect();
        assert_eq!(
            coords,
            [
                (0., 0., 100.),
                (0., 100., 100.),
                (0., 210., 100.),
                (100., 100., 100.),
                (120., 210., 100.),
                (200., 0., 210.)
            ]
        );
    }

    #[test]
    fn definite_lane_placement_leaves_the_auto_cursor_at_the_first_row() {
        let rects = grid_item_rects(
            "display:grid-lanes;grid-template-rows:repeat(3,40px);gap:10px;fit-tolerance:0",
            &[
                ("width:50px;grid-row:2", ""),
                ("width:50px", ""),
                ("width:50px", ""),
                ("width:50px", ""),
            ],
        );
        let coords: Vec<_> = rects.iter().map(|r| (r.x, r.y)).collect();
        assert_eq!(coords, [(0., 50.), (0., 0.), (0., 100.), (60., 0.)]);
    }

    #[test]
    fn spanning_lane_items_use_max_content_widths_and_wrap_ties_to_the_start() {
        let rule = "width:max-content;padding:5px";
        let span = "width:max-content;padding:5px;grid-row:span 2";
        let rects = grid_item_rects(
            "display:grid-lanes;grid-template-rows:repeat(3,auto);width:100px;gap:10px;font-size:10px;line-height:10px;fit-tolerance:0",
            &[
                (rule, "XX"),
                (rule, "XXX"),
                (rule, "XXXX"),
                (span, "XXX XXX"),
                (span, "XXX XXX"),
            ],
        );
        // 6px glyphs and 10px padding. The first span follows the second
        // item. The next span has equal candidate offsets and wraps to row 1.
        assert_eq!(
            (rects[3].x, rects[3].y, rects[3].width, rects[3].height),
            (38., 0., 52., 50.)
        );
        assert_eq!((rects[4].x, rects[4].y), (100., 0.));
    }

    #[test]
    fn empty_row_lanes_keep_repeated_tracks_without_expanding_the_minimum_height() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid-lanes;grid-template-rows:repeat(auto-fill,40px);min-height:55px",
        );
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let grid = find_box(&root, &|b| b.node == Some(grid)).unwrap();
        assert_eq!(grid.dimensions.content.height, 55.);
        assert_eq!(grid.grid_geometry.as_ref().unwrap().tracks[1], [40., 40.]);
    }

    #[test]
    fn column_flex_min_content_width_resists_cross_axis_stretch() {
        let mut doc = dom::Document::new();
        let flex = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            flex,
            "style",
            "display:flex;flex-direction:column-reverse;width:100px;font-size:10px",
        );
        let item = doc.append_element(flex, "div");
        set_attr(&mut doc, item, "style", "width:min-content");
        doc.append_child(item, dom::NodeData::Text("abc d".into()));
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let item = find_box(&root, &|b| b.node == Some(item)).unwrap();
        assert_eq!(item.dimensions.content.width, 18.);
    }

    #[test]
    fn grid_lanes_ignores_negative_lines_in_the_packing_axis() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid-lanes;grid-auto-columns:40px",
        );
        let first = doc.append_element(grid, "div");
        set_attr(&mut doc, first, "style", "height:20px;grid-row:-8");
        let second = doc.append_element(grid, "div");
        set_attr(&mut doc, second, "style", "height:10px;grid-column:span 2");
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let rect = |id| {
            find_box(&root, &|b| b.node == Some(id))
                .unwrap()
                .dimensions
                .content
        };
        assert_eq!(rect(grid).height, 30.);
        assert_eq!(rect(second).y, rect(first).y + 20.);
        assert_eq!(rect(second).width, 80.);
    }

    #[test]
    fn grid_lanes_pack_items_into_the_shortest_row_with_gaps() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid-lanes;width:100px;grid-template-rows:20px 30px;gap:10px;fit-tolerance:0",
        );
        for width in ["50%", "20px", "40px", "10px"] {
            let child = doc.append_element(grid, "div");
            set_attr(&mut doc, child, "style", &format!("width:{width}"));
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 300., &Stub, &HashMap::new(), None);
        let lanes = find_box(&tree, &|b| b.node == Some(grid)).unwrap();
        assert_eq!(lanes.children[0].dimensions.content.width, 50.);
        let positions: Vec<_> = lanes
            .children
            .iter()
            .map(|child| {
                let rect = child.dimensions.content;
                (rect.x, rect.y, rect.height)
            })
            .collect();
        assert_eq!(
            positions,
            [
                (0., 0., 20.),
                (0., 30., 30.),
                (30., 30., 30.),
                (60., 0., 20.)
            ]
        );
    }

    #[test]
    fn grid_lanes_dense_backfills_openings_before_aligning_neighbors() {
        for (packing, y, first_y) in [("normal", 100., 20.), ("dense", 30., 0.)] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, grid, "style", &format!(
                "display:grid-lanes;grid-template-columns:40px 40px;gap:10px;grid-lanes-pack:{packing};fit-tolerance:0"
            ));
            for rule in [
                "height:20px;align-self:center",
                "height:60px",
                "height:20px;grid-column:span 2",
                "height:10px",
            ] {
                let child = doc.append_element(grid, "div");
                set_attr(&mut doc, child, "style", rule);
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 300., &Stub, &HashMap::new(), None);
            let grid = find_box(&tree, &|b| b.node == Some(grid)).unwrap();
            assert_eq!(grid.children[3].dimensions.content.y, y, "{packing}");
            assert_eq!(grid.children[0].dimensions.content.y, first_y, "{packing}");
        }
    }

    #[test]
    fn grid_lanes_dense_rows_backfill_openings_before_aligning_neighbors() {
        for (packing, x, first_x) in [("normal", 100., 20.), ("dense", 30., 0.)] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, grid, "style", &format!(
                "display:grid-lanes;grid-template-rows:40px 40px;gap:10px;grid-lanes-pack:{packing};fit-tolerance:0"
            ));
            for rule in [
                "width:20px;justify-self:center",
                "width:60px",
                "width:20px;grid-row:span 2",
                "width:10px",
            ] {
                let child = doc.append_element(grid, "div");
                set_attr(&mut doc, child, "style", rule);
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 300., &Stub, &HashMap::new(), None);
            let grid = find_box(&tree, &|b| b.node == Some(grid)).unwrap();
            assert_eq!(grid.children[3].dimensions.content.x, x, "{packing}");
            assert_eq!(grid.children[0].dimensions.content.x, first_x, "{packing}");
        }
    }

    #[test]
    fn grid_lane_columns_pack_after_measurement_and_clear_spans() {
        for (tolerance, third_x, third_y) in
            [("0", 60., 40.), ("normal", 0., 50.), ("10px", 0., 50.)]
        {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, grid, "style", &format!(
                "display:grid-lanes;font-size:16px;width:110px;grid-template-columns:50px 50px;gap:10px;fit-tolerance:{tolerance}"
            ));
            for rule in [
                "height:40px",
                "height:30px",
                "height:20px",
                "height:10px;grid-column:span 2",
                "height:5px;margin-top:-50px;grid-column:1",
                "height:10px;grid-column:1",
            ] {
                let child = doc.append_element(grid, "div");
                set_attr(&mut doc, child, "style", rule);
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 300., &Stub, &HashMap::new(), None);
            let grid = find_box(&tree, &|b| b.node == Some(grid)).unwrap();
            let third = grid.children[2].dimensions.content;
            assert_eq!((third.x, third.y), (third_x, third_y), "{tolerance}");
            let span = grid.children[3].dimensions.content;
            assert_eq!((span.x, span.y, span.width), (0., third_y + 30., 110.));
            assert_eq!(grid.children[5].dimensions.content.y, span.y + 20.);
            assert_eq!(grid.dimensions.content.height, span.y + 30.);
        }
    }

    #[test]
    fn subgrid_shares_tracks_only_inside_the_parent_formatting_context() {
        for (rule, width) in [
            ("contain:size", 30.),
            ("contain:style", 30.),
            ("contain:layout", 100.),
            ("contain:paint", 100.),
            ("container-type:inline-size", 100.),
        ] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                "display:grid;grid-template-columns:30px 70px",
            );
            let sub = doc.append_element(grid, "div");
            set_attr(&mut doc, sub, "style", &format!("display:grid;grid-column:span 2;grid-template-columns:subgrid;width:100px;{rule}"));
            let item = doc.append_element(sub, "div");
            set_attr(&mut doc, item, "style", "grid-column:1");
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&root, item).width, width, "{rule}");
        }
    }

    #[test]
    fn grid_area_tracks_continue_into_implicit_auto_size_lists() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, grid, "style", "display:grid;grid-template-columns:10px;grid-template-areas:'a b' 'c d';grid-auto-columns:30px 40px;grid-auto-rows:20px 25px");
        let named = doc.append_element(grid, "div");
        set_attr(&mut doc, named, "style", "grid-area:d");
        let implicit = doc.append_element(grid, "div");
        set_attr(&mut doc, implicit, "style", "grid-area:3/3");
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let r = rect_of(&root, named);
        assert_eq!((r.x, r.y, r.width, r.height), (10., 20., 30., 25.));
        let r = rect_of(&root, implicit);
        assert_eq!((r.x, r.y, r.width, r.height), (40., 45., 40., 20.));
    }

    #[test]
    fn grid_implicit_tracks_include_spans_and_end_only_placement() {
        for (placement, expected_x, expected_width) in [
            ("auto / 3", 40., 40.),
            ("3 / 1", 0., 80.),
            ("span 2 / 2", 0., 70.),
            ("2 / span 3", 40., 100.),
        ] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                "display:grid;grid-template-columns:40px 40px;grid-auto-columns:30px",
            );
            let item = doc.append_element(grid, "div");
            set_attr(&mut doc, item, "style", &format!("grid-column:{placement}"));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 300., &Stub, &HashMap::new(), None);
            let rect = find_box(&tree, &|b| b.node == Some(item))
                .unwrap()
                .dimensions
                .content;
            assert_eq!(
                (rect.x, rect.width),
                (expected_x, expected_width),
                "{placement}"
            );
        }
    }

    #[test]
    fn grid_self_alignment_uses_item_axes_and_safe_overflow() {
        for (rule, x, y) in [
            ("direction:rtl;place-self:self-start", 10., 0.),
            ("writing-mode:vertical-rl;place-self:self-end", 0., 10.),
            (
                "writing-mode:vertical-lr;direction:rtl;place-self:self-start",
                0.,
                10.,
            ),
            ("width:40px;height:40px;place-self:safe center", 0., 0.),
            (
                "width:40px;height:40px;place-self:unsafe center",
                -10.,
                -10.,
            ),
        ] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, grid, "style", "display:grid;grid:20px / 20px");
            let item = doc.append_element(grid, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("width:10px;height:10px;{rule}"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 300., &Stub, &HashMap::new(), None);
            let rect = find_box(&tree, &|b| b.node == Some(item))
                .unwrap()
                .dimensions
                .content;
            assert_eq!((rect.x, rect.y), (x, y), "{rule}");
        }
    }

    #[test]
    fn vertical_grid_resolves_padding_against_capped_inline_tracks() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, grid, "style", "display:grid;writing-mode:vertical-lr;grid-template-columns:minmax(auto,100px) 50px;height:500px");
        let item = doc.append_element(grid, "div");
        set_attr(&mut doc, item, "style", "width:10px;padding-left:50%");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 600., &Stub, &HashMap::new(), None);
        let grid = find_box(&tree, &|b| b.node == Some(grid)).unwrap();
        assert_eq!(grid.dimensions.content.width, 60.);
        assert_eq!(grid.children[0].dimensions.padding.left, 50.);
    }

    #[test]
    fn vertical_rtl_grid_resolves_physical_alignment_for_tracks_and_items() {
        for (content, items, expected) in [
            ("left", "left", 0.),
            ("left", "right", 30.),
            ("right", "left", 60.),
            ("right", "right", 90.),
            ("start", "start", 90.),
        ] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, grid, "style", &format!(
                "display:grid;writing-mode:vertical-rl;direction:rtl;grid:20px / 40px;height:100px;justify-content:{content};justify-items:{items}"
            ));
            let item = doc.append_element(grid, "div");
            set_attr(&mut doc, item, "style", "height:10px");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 300., &Stub, &HashMap::new(), None);
            assert_eq!(
                rect_of(&tree, item).y - rect_of(&tree, grid).y,
                expected,
                "{content} {items}"
            );
        }
    }

    #[test]
    fn grid_vertical_tracks_use_logical_lines_and_physical_sizes() {
        for (mode, direction, x, y) in [
            ("vertical-lr", "ltr", 45., 33.),
            ("vertical-rl", "ltr", 0., 33.),
            ("vertical-rl", "rtl", 0., 0.),
            ("sideways-lr", "ltr", 45., 0.),
        ] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, grid, "style", &format!(
                "display:grid;writing-mode:{mode};direction:{direction};grid:40px 60px / 30px 20px;gap:5px 3px;width:105px;height:53px"
            ));
            let item = doc.append_element(grid, "div");
            set_attr(&mut doc, item, "style", "grid-area:2 / 2");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 300., &Stub, &HashMap::new(), None);
            let grid = find_box(&tree, &|b| b.node == Some(grid)).unwrap();
            let rect = grid.children[0].dimensions.content;
            assert_eq!(
                (rect.x, rect.y, rect.width, rect.height),
                (x, y, 60., 20.),
                "{mode} {direction}"
            );
            assert_eq!(
                grid.grid_geometry.as_ref().unwrap().tracks,
                [vec![30., 20.], vec![40., 60.]]
            );
        }
    }

    #[test]
    fn grid_distributes_free_space_in_gutters_and_mirrors_rtl_columns() {
        for (distribution, first, second) in [
            ("space-between", 0., 180.),
            ("space-around", 36., 144.),
            ("space-evenly", 48., 132.),
        ] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, grid, "style", &format!(
                "display:grid;direction:rtl;width:200px;height:200px;gap:16px;grid-template-columns:20px 20px;grid-template-rows:20px 20px;place-content:{distribution}"
            ));
            for placement in ["1 / 1", "2 / 2", "1 / 1 / 3 / 3"] {
                let child = doc.append_element(grid, "div");
                set_attr(&mut doc, child, "style", &format!("grid-area:{placement}"));
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 300., &Stub, &HashMap::new(), None);
            let grid = find_box(&tree, &|b| b.node == Some(grid)).unwrap();
            let a = grid.children[0].dimensions.content;
            let b = grid.children[1].dimensions.content;
            let span = grid.children[2].dimensions.content;
            assert_eq!((a.x, a.y), (second, first), "{distribution}");
            assert_eq!((b.x, b.y), (first, second), "{distribution}");
            assert_eq!((span.x, span.y), (first, first));
            assert_eq!(
                (span.width, span.height),
                (200. - 2. * first, 200. - 2. * first)
            );
        }
    }

    #[test]
    fn grid_three_equal_fr_columns_split_width_in_thirds() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let g = doc.append_element(body, "div");
        let a = doc.append_element(g, "div");
        let b = doc.append_element(g, "div");
        let c = doc.append_element(g, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            g,
            style::ComputedStyle {
                display: style::Display::Grid,
                display_block: true,
                width: Some(300.0),
                grid_template_columns: vec![
                    style::TrackSize::Fr(1.0),
                    style::TrackSize::Fr(1.0),
                    style::TrackSize::Fr(1.0),
                ],
                ..Default::default()
            },
        );
        for &id in &[a, b, c] {
            styles.insert(
                id,
                style::ComputedStyle {
                    display_block: true,
                    height: Some(20.0),
                    ..Default::default()
                },
            );
        }

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();
        let bbox = find_box(&root_box, &|x| x.node == Some(b)).unwrap();
        let cbox = find_box(&root_box, &|x| x.node == Some(c)).unwrap();
        // Each column 100 wide.
        assert!((abox.dimensions.content.width - 100.0).abs() < 0.01);
        assert!((bbox.dimensions.content.width - 100.0).abs() < 0.01);
        // Columns laid out left-to-right at x = 0, 100, 200 (relative to grid origin).
        let gx = find_box(&root_box, &|x| x.node == Some(g))
            .unwrap()
            .dimensions
            .content
            .x;
        assert!((abox.dimensions.content.x - gx).abs() < 0.01);
        assert!((bbox.dimensions.content.x - (gx + 100.0)).abs() < 0.01);
        assert!((cbox.dimensions.content.x - (gx + 200.0)).abs() < 0.01);
    }

    #[test]
    fn definite_grid_row_is_honoured_when_the_column_is_auto() {
        // `grid-row: 3` with no `grid-column` pins the row and leaves the column to auto-placement.
        // The auto path moves down a row whenever it runs out of columns, so routing this item
        // through it threw the requested row away and left it in row 1.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let g = doc.append_element(body, "div");
        let a = doc.append_element(g, "div");
        let b = doc.append_element(g, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            g,
            style::ComputedStyle {
                display: style::Display::Grid,
                display_block: true,
                width: Some(150.0),
                grid_template_columns: vec![style::TrackSize::Px(50.0); 3],
                grid_template_rows: vec![style::TrackSize::Px(20.0); 3],
                ..Default::default()
            },
        );
        // `a` is pinned to row 3; `b` is fully auto and lands in the first free cell.
        styles.insert(
            a,
            style::ComputedStyle {
                display_block: true,
                grid_row: Some(style::GridPlacement {
                    start: Some(3),
                    start_span: None,
                    end: style::GridEnd::Auto,
                }),
                ..Default::default()
            },
        );
        styles.insert(
            b,
            style::ComputedStyle {
                display_block: true,
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let gbox = find_box(&root_box, &|x| x.node == Some(g)).unwrap();
        let (gx, gy) = (gbox.dimensions.content.x, gbox.dimensions.content.y);
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();

        // Third row starts 40px down; the column is the first free one, so no x offset.
        assert!(
            (abox.dimensions.content.y - (gy + 40.0)).abs() < 0.01,
            "pinned item should sit in row 3 at y+40, got {}",
            abox.dimensions.content.y - gy,
        );
        assert!(
            (abox.dimensions.content.x - gx).abs() < 0.01,
            "auto column should resolve to the first track, got x+{}",
            abox.dimensions.content.x - gx,
        );

        // The pinned item must still occupy its cell, so a later auto item cannot be placed on top
        // of it — a fix that merely positioned `a` without marking the cell would collide here.
        let bbox = find_box(&root_box, &|x| x.node == Some(b)).unwrap();
        assert!(
            (bbox.dimensions.content.y - (gy + 40.0)).abs() > 0.01
                || (bbox.dimensions.content.x - gx).abs() > 0.01,
            "auto item overlaps the pinned cell",
        );
    }

    #[test]
    fn spanning_vertical_text_wraps_across_shared_min_content_rows() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, grid, "style", "display:grid;grid:min-content min-content/min-content;width:fit-content;align-items:start;font-size:10px;line-height:10px");
        let vertical = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            vertical,
            "style",
            "writing-mode:vertical-lr;grid-area:1/1/3/2",
        );
        doc.append_child(vertical, dom::NodeData::Text("ab c d".into()));
        let horizontal = doc.append_element(grid, "div");
        set_attr(&mut doc, horizontal, "style", "grid-area:1/1");
        doc.append_child(horizontal, dom::NodeData::Text("e f".into()));
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let rect = |id| {
            find_box(&root, &|b| b.node == Some(id))
                .unwrap()
                .dimensions
                .content
        };
        assert_eq!((rect(grid).width, rect(grid).height), (30., 12.));
        assert_eq!(rect(vertical).height, 12.);
        assert_eq!(rect(horizontal).height, 10.);
    }

    #[test]
    fn grid_orthogonal_text_wraps_in_the_remaining_inline_space() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, grid, "style",
            "display:grid;position:relative;width:100px;height:50px;grid:50px/100px;place-items:start;font-size:10px;line-height:12px");
        let mut items = Vec::new();
        for rule in ["margin-top:14px", "position:absolute;top:14px"] {
            let item = doc.append_element(grid, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("writing-mode:vertical-lr;grid-area:1/1/2/2;{rule}"),
            );
            doc.append_child(item, dom::NodeData::Text("aaa bbb".into()));
            items.push(item);
        }
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        for item in items {
            let rect = find_box(&root, &|b| b.node == Some(item))
                .unwrap()
                .dimensions
                .content;
            assert_eq!((rect.width, rect.height), (24., 36.));
        }
    }

    #[test]
    fn intrinsic_grid_fraction_accounts_for_shared_columns_with_fixed_minima() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:inline-grid;grid-template-columns:repeat(4,minmax(0px,1fr))",
        );
        let sub = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            sub,
            "style",
            "display:grid;grid-column:1/-1;grid-template-columns:subgrid;width:30px",
        );
        let item = doc.append_element(sub, "div");
        set_attr(&mut doc, item, "style", "width:20px");
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let grid = find_box(&root, &|b| b.node == Some(grid)).unwrap();
        assert_eq!(grid.dimensions.content.width, 80.);
    }

    #[test]
    fn vertical_grid_with_orthogonal_items_terminates_with_finite_geometry() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let grid = doc.append_element(body, "div");
        let horizontal = doc.append_element(grid, "div");
        let vertical = doc.append_element(grid, "div");
        doc.append_child(horizontal, dom::NodeData::Text("horizontal item".into()));
        doc.append_child(vertical, dom::NodeData::Text("vertical item".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            grid,
            style::ComputedStyle {
                display: style::Display::Grid,
                display_block: true,
                writing_mode: style::WritingMode::VerticalLr,
                width: Some(240.0),
                height: Some(180.0),
                grid_template_columns: vec![style::TrackSize::Fr(1.0)],
                grid_template_rows: vec![style::TrackSize::Fr(1.0), style::TrackSize::Fr(1.0)],
                ..Default::default()
            },
        );
        styles.insert(horizontal, block_style(true));
        styles.insert(
            vertical,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                writing_mode: style::WritingMode::VerticalRl,
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        for node in [grid, horizontal, vertical] {
            let rect = rect_of(&root_box, node);
            assert!(
                [rect.x, rect.y, rect.width, rect.height]
                    .into_iter()
                    .all(f32::is_finite),
                "vertical/orthogonal grid geometry must stay finite: {rect:?}"
            );
        }
    }

    #[test]
    fn centered_grid_uses_the_same_border_box_width_for_measurement_and_placement() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;place-items:center;width:200px",
        );
        let card = doc.append_element(grid, "div");
        doc.append_child(card, dom::NodeData::Text("aaaaaa bbbbbb".into()));
        let next = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            next,
            "style",
            "width:100px;padding:0 20px;height:10px",
        );
        for width in ["100px", "50%"] {
            set_attr(
                &mut doc,
                card,
                "style",
                &format!(
                    "width:{width};box-sizing:border-box;padding:0 19px;border:1px solid;font-size:10px;line-height:20px"
                ),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 300., &Stub, &HashMap::new(), None);
            let bounds = |id| {
                find_box(&tree, &|b| b.node == Some(id))
                    .unwrap()
                    .dimensions
                    .border_box()
            };
            let first = bounds(card);
            assert_eq!((first.x, first.width), (50., 100.));
            // The two words fit 100px, but wrap at the actual 60px content width.
            assert_eq!(first.height, 42.);
            let second = bounds(next);
            assert_eq!((second.x, second.y, second.width), (30., 42., 140.));
        }
    }

    #[test]
    fn flex_partial_factors_and_cross_auto_margins_share_only_available_space() {
        for (flex, width) in [(".25 0 40px", 90.), ("0 .5 300px", 270.)] {
            let mut doc = dom::Document::new();
            let container = doc.append_element(doc.root(), "div");
            let item = doc.append_element(container, "div");
            set_attr(
                &mut doc,
                container,
                "style",
                "display:flex;width:240px;height:120px",
            );
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("flex:{flex};height:32px;margin-block:auto"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let r = rect_of(&tree, item);
            assert_eq!((r.width, r.y, r.height), (width, 44., 32.), "{flex}");
        }
    }

    #[test]
    fn vertical_grid_and_flex_use_logical_alignment_axes() {
        for (mode, dir, grid_x, grid_y, flex_x, flex_y) in [
            ("vertical-rl", "ltr", 214., 78., 210., 9.),
            ("vertical-lr", "rtl", 0., 0., 4., 69.),
            ("sideways-lr", "ltr", 0., 0., 4., 69.),
            ("sideways-lr", "rtl", 0., 78., 4., 9.),
            ("sideways-rl", "rtl", 214., 0., 210., 69.),
        ] {
            for (display, extra, x, y) in [
                ("grid;place-items:start end", "", grid_x, grid_y),
                (
                    "flex",
                    "margin-inline-start:9px;margin-block-start:4px",
                    flex_x,
                    flex_y,
                ),
                (
                    "flex;flex-direction:row-reverse;align-items:end",
                    "",
                    214. - grid_x,
                    grid_y,
                ),
            ] {
                let mut doc = dom::Document::new();
                let container = doc.append_element(doc.root(), "div");
                let item = doc.append_element(container, "div");
                set_attr(
                    &mut doc,
                    container,
                    "style",
                    &format!(
                        "display:{display};width:240px;height:120px;writing-mode:{mode};direction:{dir}"
                    ),
                );
                set_attr(
                    &mut doc,
                    item,
                    "style",
                    &format!("inline-size:42px;block-size:26px;{extra}"),
                );
                let styles = style::cascade(&doc, &[]);
                let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
                let r = rect_of(&tree, item);
                assert_eq!(
                    (r.x, r.y, r.width, r.height),
                    (x, y, 26., 42.),
                    "{display} {mode} {dir}"
                );
            }
        }
    }

    #[test]
    fn negative_lines_prepend_implicit_tracks_without_moving_explicit_line_numbers() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        let before = doc.append_element(grid, "div");
        let first = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;width:240px;grid-template-columns:80px 100px;grid-auto-columns:20px 30px",
        );
        set_attr(&mut doc, before, "style", "grid-column:-4 / -3");
        set_attr(&mut doc, first, "style", "grid-column:1");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let a = rect_of(&tree, before);
        let b = rect_of(&tree, first);
        assert_eq!((a.x, a.width, b.x, b.width), (0., 30., 30., 80.));
    }

    #[test]
    fn rtl_subgrid_padding_contributes_at_the_physical_edge() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        let sub = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:inline-grid;grid-template-columns:auto auto",
        );
        set_attr(&mut doc,sub,"style","display:grid;direction:rtl;grid-template-columns:subgrid;grid-column:span 2;padding-right:10px");
        let cells = [30, 40].map(|width| {
            let item = doc.append_element(sub, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("width:{width}px;height:10px"),
            );
            item
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, grid).width, 80.);
        assert_eq!(rect_of(&tree, cells[1]).x, rect_of(&tree, grid).x);
        assert_eq!(rect_of(&tree, cells[0]).x - rect_of(&tree, grid).x, 40.);
    }

    #[test]
    fn subgrid_children_size_parent_columns_with_outer_padding() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        let sub = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:inline-grid;grid-template-columns:auto auto;column-gap:10px",
        );
        set_attr(
            &mut doc,
            sub,
            "style",
            "display:grid;grid-template-columns:subgrid;grid-column:span 2;padding:5px",
        );
        let cells = [30, 40].map(|width| {
            let item = doc.append_element(sub, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("width:{width}px;height:10px"),
            );
            item
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, grid).width, 90.);
        assert_eq!(rect_of(&tree, cells[1]).x - rect_of(&tree, cells[0]).x, 40.);
    }

    #[test]
    fn inline_grid_measures_wrapped_vertical_atomic_items() {
        for (item_style, height, expected) in [("", 60, 80.), ("width:50%", 30, 40.)] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            let item = doc.append_element(grid, "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                "display:inline-grid;grid-template-rows:80px",
            );
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("writing-mode:vertical-rl;{item_style}"),
            );
            for _ in 0..2 {
                let span = doc.append_element(item, "span");
                set_attr(
                    &mut doc,
                    span,
                    "style",
                    &format!("display:inline-block;width:40px;height:{height}px"),
                );
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, grid).width, expected, "{item_style}");
        }
    }

    #[test]
    fn reverse_scrollport_matches_empty_tracks_and_positioned_overflow() {
        for (display, position) in [("display:grid;grid:140px / 160px", false), ("", true)] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "main");
            let port = doc.append_element(parent, "div");
            set_attr(&mut doc, port, "style", &format!("position:relative;overflow:scroll;writing-mode:vertical-rl;width:120px;height:120px;{display}"));
            if position {
                let child = doc.append_element(port, "div");
                set_attr(
                    &mut doc,
                    child,
                    "style",
                    "position:absolute;width:140px;height:160px",
                );
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let b = find_box(&tree, &|b| b.node == Some(port)).unwrap();
            let thumb = b.style.extras.as_deref().and_then(|e| e.horizontal_scroll);
            assert_eq!(thumb, Some((32., 32.)), "{display}");
        }
    }

    #[test]
    fn empty_grid_tracks_generate_scrollbars_in_both_writing_modes() {
        for mode in ["horizontal-tb", "vertical-lr"] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "main");
            let grid = doc.append_element(parent, "div");
            set_attr(&mut doc, grid, "style", &format!("display:grid;overflow:auto;writing-mode:{mode};width:100px;height:100px;grid:150px / 160px"));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let b = find_box(&tree, &|b| b.node == Some(grid)).unwrap();
            assert_eq!(b.style.auto_scrollbar, [true, true], "{mode}");
        }
    }

    #[test]
    fn oversized_subgrid_gaps_do_not_displace_later_lines() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        let sub = doc.append_element(grid, "div");
        let item = doc.append_element(sub, "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;grid-template-columns:repeat(3, 80px)",
        );
        set_attr(
            &mut doc,
            sub,
            "style",
            "display:grid;grid-template-columns:subgrid;grid-column:span 3;column-gap:200px",
        );
        set_attr(&mut doc, item, "style", "grid-column:3;width:10px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, item).x - rect_of(&tree, grid).x, 260.);
    }

    #[test]
    fn subgrid_gap_keeps_parent_line_centers() {
        for (gap, x, width) in [
            ("normal", 132., 108.),
            ("0", 120., 120.),
            ("8px", 124., 116.),
        ] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            let sub = doc.append_element(grid, "div");
            let item = doc.append_element(sub, "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                "display:grid;width:240px;height:120px;grid-template:1fr 1fr / 1fr 1fr;gap:10%",
            );
            set_attr(
                &mut doc,
                sub,
                "style",
                &format!(
                    "display:grid;grid-template-columns:subgrid;grid-column:span 2;grid-row:2;column-gap:{gap}"
                ),
            );
            set_attr(&mut doc, item, "style", "grid-column:2");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let r = rect_of(&tree, item);
            assert_eq!((r.x, r.y, r.width, r.height), (x, 66., width, 54.), "{gap}");
        }
    }

    #[test]
    fn grid_fractional_minimum_and_fit_content_observe_child_contributions() {
        for (columns, width, x) in [
            ("1fr 1fr", 170., 170.),
            ("repeat(2,minmax(0,1fr))", 170., 120.),
            ("fit-content(70px) 1fr", 55., 55.),
        ] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            let first = doc.append_element(grid, "div");
            let inner = doc.append_element(first, "div");
            let item = doc.append_element(grid, "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                &format!("display:grid;width:240px;grid-template-columns:{columns}"),
            );
            set_attr(
                &mut doc,
                inner,
                "style",
                &format!("width:{width}px;height:10px"),
            );
            set_attr(&mut doc, item, "style", "grid-column:2");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let r = rect_of(&tree, item);
            assert_eq!((r.x, r.width), (x, 240. - x), "{columns}");
        }
    }

    #[test]
    fn grid_lanes_minimum_percentage_does_not_inflate_auto_tracks() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, grid, "style", "display:grid-lanes;grid-template-columns:3px auto 4px;width:10px;height:10px;place-items:start");
        let item = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            item,
            "style",
            "grid-column:2;min-width:100%;width:100%;max-height:calc(100% + 2px)",
        );
        let content = doc.append_element(item, "div");
        set_attr(&mut doc, content, "style", "width:30px;height:30px");
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let rect = rect_of(&root, item);
        assert_eq!((rect.width, rect.height), (3., 12.));
    }

    #[test]
    fn grid_fit_content_wraps_floated_generated_boxes() {
        for (cap, width, height) in [
            ("0%", 50., 100.),
            ("calc(50% + 25px)", 75., 100.),
            ("100%", 100., 50.),
        ] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                &format!("display:inline-grid;grid-template-columns:fit-content({cap})"),
            );
            let item = doc.append_element(grid, "div");
            let mut styles = style::cascade(&doc, &[]);
            let mut float = pseudo_style("");
            float.float = style::Float::Left;
            float.width = Some(50.);
            float.height = Some(50.);
            let s = styles.get_mut(&item).unwrap();
            s.before = Some(Box::new(float.clone()));
            s.after = Some(Box::new(float));
            let root = layout_document(&doc, &styles, 200., 600., &Stub, &HashMap::new(), None);
            let r = rect_of(&root, item);
            assert_eq!(
                (r.width, r.height, rect_of(&root, grid).width),
                (width, height, 100.),
                "{cap}"
            );
        }
    }

    #[test]
    fn grid_transfers_percentage_height_to_nonstretching_ratio_item() {
        for (align, width, height) in [
            ("start", 16., 32.),
            ("center", 16., 32.),
            ("stretch", 24., 48.),
        ] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                "display:inline-grid;width:24px;height:32px",
            );
            let item = doc.append_element(grid, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("aspect-ratio:1/2;height:100%;justify-self:{align}"),
            );
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let rect = rect_of(&root, item);
            assert_eq!((rect.width, rect.height), (width, height), "{align}");
        }
    }

    #[test]
    fn grid_auto_minimum_allows_percentage_images_to_shrink() {
        for align in ["start", "normal"] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, grid, "style", &format!("display:inline-grid;width:200px;grid-template-columns:auto;justify-content:{align}"));
            let image = doc.append_element(grid, "img");
            set_attr(&mut doc, image, "style", "width:100%");
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(
                &doc,
                &styles,
                800.,
                600.,
                &Stub,
                &HashMap::from([(image, (500., 500.))]),
                None,
            );
            let rect = rect_of(&root, image);
            assert_eq!((rect.width, rect.height), (200., 200.), "{align}");
        }
    }

    #[test]
    fn capped_auto_tracks_preserve_image_decoration_when_stretched() {
        for display in ["inline-grid", "inline grid-lanes"] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                &format!("display:{display};grid-template-columns:minmax(auto,0)"),
            );
            let img = doc.append_element(grid, "img");
            set_attr(
                &mut doc,
                img,
                "style",
                "place-self:stretch;border:2px solid",
            );
            let styles = style::cascade(&doc, &[]);
            let sizes = HashMap::from([(img, (100., 100.))]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &sizes, None);
            for node in [img, grid] {
                assert_eq!(rect_of(&tree, node).width, 4., "{display}");
            }
        }
    }

    #[test]
    fn grid_image_uses_the_clamped_preferred_height_for_auto_width() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, grid, "style", "display:grid;width:min-content");
        let img = doc.append_element(grid, "img");
        set_attr(&mut doc, img, "style", "height:25px;max-height:10px");
        let styles = style::cascade(&doc, &[]);
        let sizes = HashMap::from([(img, (100., 50.))]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &sizes, None);
        for node in [img, grid] {
            let rect = rect_of(&tree, node);
            assert_eq!((rect.width, rect.height), (20., 10.));
        }
    }

    #[test]
    fn grid_percentage_image_sizes_the_row_from_its_used_width() {
        for (extra, expected) in [
            ("", 180.),
            ("aspect-ratio:2/1", 160.),
            ("height:100px", 100.),
            ("max-height:120px", 120.),
        ] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                "display:grid;width:320px;grid-template-columns:1fr;place-items:center",
            );
            let img = doc.append_element(grid, "img");
            set_attr(&mut doc, img, "style", &format!("width:100%;{extra}"));
            let styles = style::cascade(&doc, &[]);
            let sizes = HashMap::from([(img, (1280., 720.))]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &sizes, None);
            for id in [grid, img] {
                let rect = find_box(&tree, &|b| b.node == Some(id))
                    .unwrap()
                    .dimensions
                    .content;
                assert_eq!((rect.width, rect.height), (320., expected), "{extra}");
            }
        }
    }

    #[test]
    fn grid_ratio_sets_the_basis_for_percentage_height_images() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, grid, "style", "display:grid;width:320px");
        let tile = doc.append_element(grid, "div");
        set_attr(&mut doc, tile, "style", "aspect-ratio:4/3");
        let img = doc.append_element(tile, "img");
        set_attr(
            &mut doc,
            img,
            "style",
            "display:block;width:100%;height:100%",
        );
        let styles = style::cascade(&doc, &[]);
        let sizes = HashMap::from([(img, (80., 80.))]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &sizes, None);
        for id in [grid, tile, img] {
            let rect = find_box(&tree, &|b| b.node == Some(id))
                .unwrap()
                .dimensions
                .content;
            assert_eq!((rect.width, rect.height), (320., 240.));
        }
    }

    #[test]
    fn grid_auto_rows_reserve_ratio_boxes_before_images_load() {
        let item = (
            "box-sizing:border-box;aspect-ratio:2/3;border:1px solid",
            "",
        );
        let posters = grid_item_rects(
            "display:grid;width:472px;grid-template-columns:repeat(3,1fr);gap:8px",
            &[item; 9],
        );
        assert_eq!(posters.len(), 9);
        for (i, rect) in posters.iter().enumerate() {
            assert_eq!((rect.width, rect.height), (152., 228.));
            assert_eq!(
                (rect.x, rect.y),
                ((i % 3) as f32 * 160., (i / 3) as f32 * 236.)
            );
        }
        let mixed = grid_item_rects(
            "display:grid;width:600px;grid-template-columns:repeat(4,1fr)",
            &[
                ("aspect-ratio:2/3;border:2px solid", ""),
                ("aspect-ratio:2/3;align-self:stretch", ""),
                ("aspect-ratio:2/3;height:40px", ""),
                ("height:300px", ""),
            ],
        );
        assert_eq!(
            (mixed[0].height, mixed[1].height, mixed[2].height),
            (223., 300., 40.)
        );
    }

    #[test]
    fn column_minimum_grows_grid_and_stretched_editor() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            root,
            "style",
            "display:flex;flex-direction:column;min-height:500px",
        );
        let header = doc.append_element(root, "div");
        set_attr(&mut doc, header, "style", "height:40px");
        let grid = doc.append_element(root, "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "flex:1;display:grid;grid-template-columns:1fr 1fr;padding:10px;min-height:0",
        );
        let pane = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            pane,
            "style",
            "display:flex;flex-direction:column;min-height:200px",
        );
        let editor = doc.append_element(pane, "div");
        set_attr(&mut doc, editor, "style", "flex:1;position:relative");
        let input = doc.append_element(editor, "textarea");
        set_attr(
            &mut doc,
            input,
            "style",
            "position:absolute;inset:0;margin:0;white-space:pre",
        );
        set_attr(
            &mut doc,
            input,
            "value",
            &format!("first\n{}", "x".repeat(100)),
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 600., 500., &Stub, &HashMap::new(), None);
        let area = find_box(&tree, &|b| b.node == Some(input)).unwrap();
        assert_eq!(
            node_rects(&tree, &doc, &styles)[&input.0],
            area.dimensions.border_box()
        );
        assert!(area.children[1].dimensions.content.y > area.children[0].dimensions.content.y);
        for id in [pane, editor, input] {
            let bounds = find_box(&tree, &|b| b.node == Some(id))
                .unwrap()
                .dimensions
                .border_box();
            assert_eq!((bounds.width, bounds.height), (290., 440.), "{id:?}");
        }
    }

    #[test]
    fn grid_stretches_only_auto_sizes_without_auto_margins() {
        for (rule, expected) in [
            ("place-self:stretch", (0., 0., 100., 80.)),
            ("height:min-content", (0., 0., 100., 20.)),
            ("height:max-content", (0., 0., 100., 20.)),
            ("height:fit-content", (0., 0., 100., 20.)),
            ("place-self:start stretch", (0., 0., 100., 20.)),
            ("place-self:stretch start", (0., 0., 36., 80.)),
            ("place-self:start", (0., 0., 36., 20.)),
            ("place-self:stretch;margin:auto", (32., 30., 36., 20.)),
            ("place-self:stretch;margin-left:auto", (64., 0., 36., 80.)),
            ("place-self:stretch;margin-top:auto", (0., 60., 100., 20.)),
            (
                "place-self:stretch;width:55px;height:30px",
                (0., 0., 55., 30.),
            ),
            (
                "place-self:stretch;width:50%;height:25%;padding:3px;box-sizing:border-box",
                (0., 0., 50., 20.),
            ),
            (
                "place-self:stretch;max-width:70px;max-height:40px",
                (0., 0., 70., 40.),
            ),
        ] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                "display:grid;grid:80px / 100px;font-size:10px;line-height:10px",
            );
            let item = doc.append_element(grid, "div");
            set_attr(&mut doc, item, "style", rule);
            doc.append_child(item, dom::NodeData::Text("X XX X".into()));
            doc.append_element(item, "br");
            doc.append_child(item, dom::NodeData::Text("X".into()));
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 300., 300., &Stub, &HashMap::new(), None);
            let bounds = find_box(&tree, &|b| b.node == Some(item))
                .unwrap()
                .dimensions
                .border_box();
            assert_eq!(
                (bounds.x, bounds.y, bounds.width, bounds.height),
                expected,
                "{rule}"
            );
        }
    }

    #[test]
    fn grid_range_control_can_stretch_beyond_or_below_intrinsic_dimensions() {
        for (rows, cols) in [(80, 300), (0, 0)] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                &format!("display:grid;grid:{rows}px / {cols}px;place-items:stretch"),
            );
            let input = doc.append_element(grid, "input");
            set_attr(&mut doc, input, "type", "range");
            set_attr(&mut doc, input, "style", "margin:0;padding:0;border:none");
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 400., 300., &Stub, &HashMap::new(), None);
            let bounds = find_box(&tree, &|b| b.node == Some(input))
                .unwrap()
                .dimensions
                .border_box();
            assert_eq!((bounds.width, bounds.height), (cols as f32, rows as f32));
        }
    }

    #[test]
    fn grid_align_self_end_positions_item_at_cell_bottom() {
        // An `align-self: end` grid item (height 20) in a 60px row sits at the cell bottom (offset
        // 40), content-sized rather than stretched to fill the cell.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let g = doc.append_element(body, "div");
        let a = doc.append_element(g, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            g,
            style::ComputedStyle {
                display: style::Display::Grid,
                display_block: true,
                width: Some(100.0),
                grid_template_columns: vec![style::TrackSize::Px(50.0)],
                grid_template_rows: vec![style::TrackSize::Px(60.0)],
                ..Default::default()
            },
        );
        styles.insert(
            a,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                height: Some(20.0),
                align_self: style::AlignSelf::FlexEnd,
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let gy = find_box(&root_box, &|x| x.node == Some(g))
            .unwrap()
            .dimensions
            .content
            .y;
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();
        assert!(
            (abox.dimensions.content.height - 20.0).abs() < 0.5,
            "item should be content-sized (20), got {}",
            abox.dimensions.content.height
        );
        assert!(
            (abox.dimensions.content.y - (gy + 40.0)).abs() < 0.5,
            "item should sit at the cell bottom (gy+40), got {}",
            abox.dimensions.content.y
        );
    }

    #[test]
    fn auto_grid_column_reserves_a_controls_minimum_width() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        let _logo = doc.append_element(grid, "div");
        let button = doc.append_element(grid, "div");
        let icon = doc.append_element(button, "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;grid-template-columns:1fr auto",
        );
        set_attr(&mut doc, icon, "style", "width:22px;height:22px");
        for (sizing, expected) in [("border-box", 44.), ("content-box", 52.)] {
            set_attr(
                &mut doc,
                button,
                "style",
                &format!("display:flex;min-width:44px;padding:4px;box-sizing:{sizing}"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 600., 800., &Stub, &HashMap::new(), None);
            let rect = rect_of(&tree, button);
            assert_eq!(rect.width, expected);
            assert_eq!(rect.x + rect.width, 600.);
        }
    }

    #[test]
    fn zero_fraction_grid_rows_keep_only_the_minimum_contribution() {
        let mut doc = dom::Document::new();
        doc.quirks_mode = false;
        let grid = doc.append_element(doc.root(), "div");
        let panel = doc.append_element(grid, "div");
        let content = doc.append_element(panel, "div");
        set_attr(&mut doc, content, "style", "height:120px");
        for (track, rule, expected) in [
            ("0fr", "overflow:hidden", 0.),
            ("0fr", "min-height:0;padding-top:4px", 4.),
            ("0fr", "min-height:16px;overflow:auto", 16.),
            ("0fr", "overflow:visible", 120.),
            ("minmax(0px,0fr)", "overflow:visible", 0.),
            ("1fr", "min-height:0;overflow:hidden", 120.),
        ] {
            set_attr(
                &mut doc,
                grid,
                "style",
                &format!("display:grid;grid-template-rows:{track}"),
            );
            set_attr(&mut doc, panel, "style", rule);
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 600., 800., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, grid).height, expected, "{track} {rule}");
        }
    }

    #[test]
    fn auto_grid_row_honours_the_items_line_height() {
        // An auto row takes the greater of the single-line intrinsic estimate and the item's
        // laid-out height. The estimate came from the font metric alone, so a `line-height` shorter
        // than that metric was overridden by the estimate and the row came out too tall — one line
        // of 10px text with `line-height: 10px` gave a 13px row (10 × the stub's 1.3 factor).
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let g = doc.append_element(body, "div");
        let a = doc.append_element(g, "div");
        doc.append_child(a, dom::NodeData::Text("XX".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            g,
            style::ComputedStyle {
                display: style::Display::Grid,
                display_block: true,
                width: Some(200.0),
                grid_template_columns: vec![style::TrackSize::Px(50.0)],
                grid_template_rows: vec![style::TrackSize::Auto],
                ..Default::default()
            },
        );
        styles.insert(
            a,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                font_size: 10.0,
                line_height: Some(10.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();
        assert!(
            (abox.dimensions.content.height - 10.0).abs() < 0.5,
            "row should be the specified 10px line-height, got {}",
            abox.dimensions.content.height
        );

        // Without a specified line-height the font metric is still the estimate, so the fix must not
        // have replaced one hard-coded answer with another.
        styles.get_mut(&a).unwrap().line_height = None;
        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let abox = find_box(&root_box, &|x| x.node == Some(a)).unwrap();
        assert!(
            (abox.dimensions.content.height - 13.0).abs() < 0.5,
            "`line-height: normal` should still use the font metric (13), got {}",
            abox.dimensions.content.height
        );
    }

    #[test]
    fn positioned_grid_ends_exclude_the_following_gutter() {
        let rects=grid_item_rects("display:grid;position:relative;width:300px;height:100px;grid:40px 40px / 100px 100px;gap:20px 50px",&[("position:absolute;inset:0;grid-area:1 / 1 / 2 / 2",""),("position:absolute;inset:0;grid-area:1 / 2 / 3 / 9","")]);
        assert_eq!((rects[0].width, rects[0].height), (100., 40.));
        assert_eq!((rects[1].x - rects[0].x, rects[1].width), (150., 150.));
    }

    #[test]
    fn abspos_grid_child_percentage_size_uses_grid_area_containing_block() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let grid = doc.append_element(body, "div");
        let child = doc.append_element(grid, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            grid,
            style::ComputedStyle {
                display: style::Display::Grid,
                display_block: true,
                position: style::Position::Relative,
                width: Some(500.0),
                height: Some(500.0),
                padding: style::Edges::all(15.0),
                grid_template_columns: vec![
                    style::TrackSize::Px(50.0),
                    style::TrackSize::Px(100.0),
                    style::TrackSize::Px(150.0),
                    style::TrackSize::Px(200.0),
                ],
                grid_template_rows: vec![
                    style::TrackSize::Px(50.0),
                    style::TrackSize::Px(100.0),
                    style::TrackSize::Px(150.0),
                    style::TrackSize::Px(200.0),
                ],
                ..Default::default()
            },
        );
        styles.insert(
            child,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                position: style::Position::Absolute,
                width_pct: Some(1.0),
                height_pct: Some(1.0),
                grid_column: Some(style::GridPlacement {
                    start: None,
                    start_span: Some(2),
                    end: style::GridEnd::Line(4),
                }),
                grid_row: Some(style::GridPlacement {
                    start: None,
                    start_span: Some(2),
                    end: style::GridEnd::Line(4),
                }),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let gbox = find_box(&root_box, &|x| x.node == Some(grid)).unwrap();
        let cbox = find_box(&root_box, &|x| x.node == Some(child)).unwrap();
        let content = gbox.dimensions.content;
        let c = cbox.dimensions.content;
        assert!(
            (c.x - (content.x + 50.0)).abs() < 0.5,
            "x={} want {}",
            c.x,
            content.x + 50.0
        );
        assert!(
            (c.y - (content.y + 50.0)).abs() < 0.5,
            "y={} want {}",
            c.y,
            content.y + 50.0
        );
        assert!((c.width - 250.0).abs() < 0.5, "width={} want 250", c.width);
        assert!(
            (c.height - 250.0).abs() < 0.5,
            "height={} want 250",
            c.height
        );
    }

    #[test]
    fn vertical_inline_grid_uses_fixed_rows_and_aligns_positioned_items() {
        let mut doc = dom::Document::new();
        let outer = doc.append_element(doc.root(), "div");
        let grid = doc.append_element(outer, "div");
        set_attr(&mut doc,grid,"style","position:relative;display:inline-grid;writing-mode:vertical-rl;grid:150px 100px / 100px 150px");
        let item = doc.append_element(grid, "div");
        set_attr(&mut doc,item,"style","position:absolute;grid-area:1/1/2/2;width:10px;height:60px;justify-self:right;align-self:start");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 600., 400., &Stub, &HashMap::new(), None);
        let parent = rect_of(&tree, grid);
        let child = rect_of(&tree, item);
        assert_eq!(
            (parent.width, child.x - parent.x, child.y - parent.y),
            (250., 240., 40.)
        );
    }

    #[test]
    fn subgrid_uses_nearest_track_for_missing_line_names() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        let sub = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;grid-template-columns:20px [a] 30px 40px",
        );
        set_attr(
            &mut doc,
            sub,
            "style",
            "display:grid;grid-column:1 / -1;grid-template-columns:subgrid",
        );
        let items = ["missing / span 2", "missing -1 / span 2", "2 / 8"].map(|value| {
            let item = doc.append_element(sub, "div");
            set_attr(&mut doc, item, "style", &format!("grid-column:{value}"));
            item
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 500., 400., &Stub, &HashMap::new(), None);
        assert_eq!(items.map(|i| rect_of(&tree, i).width), [40., 20., 70.]);
    }

    #[test]
    fn vertical_subgrid_shares_central_baselines_across_inherited_tracks() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;writing-mode:vertical-rl;width:200px;grid:100px 100px / repeat(4, 40px)",
        );
        let sub = doc.append_element(grid, "div");
        set_attr(&mut doc, sub, "style", "display:grid;grid-area:1/1/3/3;grid-template:subgrid / subgrid;padding-right:8px;gap:10px");
        let items = [sub, grid].map(|parent| {
            [
                ("baseline", 30),
                ("last baseline", 40),
                ("baseline", 20),
                ("last baseline", 10),
            ]
            .map(|(alignment, width)| {
                let item = doc.append_element(parent, "div");
                let width = if parent == grid { 10 } else { width };
                set_attr(
                    &mut doc,
                    item,
                    "style",
                    &format!("align-self:{alignment};width:{width}px"),
                );
                item
            })
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 600., 400., &Stub, &HashMap::new(), None);
        let center = |node| {
            let rect = rect_of(&tree, node);
            rect.x + rect.width * 0.5 - rect_of(&tree, grid).x
        };
        for group in items {
            assert_eq!(group.map(center), [177., 125., 85., 5.]);
        }
    }

    #[test]
    fn baseline_alignment_crosses_a_padded_subgrid_in_both_directions() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;grid: auto auto / 50px 50px;row-gap:4px",
        );
        let inner = doc.append_element(grid, "div");
        set_attr(&mut doc, inner, "style", "display:grid;grid-template-rows:subgrid;grid-row:1/3;grid-column:1;padding-top:8px;row-gap:12px");
        let items = [(inner, 1, 30), (inner, 2, 10), (grid, 1, 10), (grid, 2, 30)].map(
            |(parent, row, height)| {
                let item = doc.append_element(parent, "div");
                let column = if parent == grid { 2 } else { 1 };
                set_attr(
                    &mut doc,
                    item,
                    "style",
                    &format!("grid-area:{row}/{column};height:{height}px;align-self:baseline"),
                );
                item
            },
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 600., 400., &Stub, &HashMap::new(), None);
        let bottom = |node| {
            let rect = rect_of(&tree, node);
            rect.y + rect.height
        };
        assert_eq!(bottom(items[0]), bottom(items[2]));
        assert_eq!(bottom(items[1]), bottom(items[3]));
        assert_eq!(bottom(items[0]) - rect_of(&tree, grid).y, 38.);
    }

    #[test]
    fn subgrid_measures_wrapped_descendants_inside_padding() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;grid-template-columns:100px",
        );
        let sub = doc.append_element(grid, "div");
        set_attr(&mut doc, sub, "style",
            "display:grid;grid-row:span 2;grid-template-rows:subgrid;padding:0 30px;overflow:hidden");
        let first = doc.append_element(sub, "div");
        let text = doc.append_element(first, "div");
        set_attr(&mut doc, text, "style", "font-size:10px;line-height:16px");
        doc.append_child(text, dom::NodeData::Text("hello hello hello hello".into()));
        let footer = doc.append_element(sub, "div");
        set_attr(&mut doc, footer, "style", "height:12px");
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let rect = |node| {
            find_box(&root, &|b| b.node == Some(node))
                .unwrap()
                .dimensions
                .content
        };
        assert!(rect(text).height > 16.);
        assert_eq!(rect(footer).y, rect(text).y + rect(text).height);
        assert_eq!(rect(grid).height, rect(text).height + 12.);
    }

    #[test]
    fn absolute_grid_alignment_can_overflow_a_track_inside_the_padding_box() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "position:relative;display:grid;width:80px;height:50px;grid:10px 20px / 20px 40px",
        );
        let child = doc.append_element(grid, "div");
        set_attr(&mut doc, child, "style",
            "position:absolute;grid-area:2/2/3/3;width:50px;height:30px;justify-self:safe end;align-self:safe center");
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let rect = |node| {
            find_box(&root, &|b| b.node == Some(node))
                .unwrap()
                .dimensions
                .content
        };
        assert_eq!(rect(child).x - rect(grid).x, 10.);
        assert_eq!(rect(child).y - rect(grid).y, 5.);
    }

    #[test]
    fn nested_row_subgrid_minimum_includes_child_padding_and_text() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;grid-template-columns:min-content;grid-template-rows:40px 40px",
        );
        let sub = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            sub,
            "style",
            "display:grid;grid-template-rows:subgrid;grid-row:1/-1;padding:2px",
        );
        let child = doc.append_element(sub, "div");
        set_attr(&mut doc, child, "style", "padding:12px");
        doc.append_child(child, dom::NodeData::Text("Word".into()));
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let sub = find_box(&root, &|b| b.node == Some(sub)).unwrap();
        assert!(sub.dimensions.content.width > 24.);
        assert_eq!(
            sub.dimensions.content.width,
            sub.children[0].dimensions.border_box().width
        );
    }

    #[test]
    fn nested_auto_placed_subgrid_passes_fixed_height_through_row_gutters() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid-lanes;grid-template-rows:auto auto auto;gap:10px",
        );
        let mut parent = grid;
        for _ in 0..2 {
            parent = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                parent,
                "style",
                "display:grid;grid-template-rows:subgrid;grid-row:span 3;gap:30px",
            );
        }
        let child = doc.append_element(parent, "div");
        set_attr(&mut doc, child, "style", "grid-row:2;height:40px");
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let grid = find_box(&root, &|b| b.node == Some(grid)).unwrap();
        assert_eq!(grid.grid_geometry.as_ref().unwrap().tracks[1], [60.; 3]);
    }

    #[test]
    fn auto_placed_lane_subgrid_transfers_the_selected_row_to_standalone_columns() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid-lanes;grid-template-rows:60px 120px;fit-tolerance:0;width:max-content",
        );
        let first = doc.append_element(grid, "div");
        set_attr(&mut doc, first, "style", "grid-row:1;width:40px");
        let sub = doc.append_element(grid, "div");
        set_attr(&mut doc,sub,"style","display:grid;grid-template-rows:subgrid;grid-template-columns:auto 10px;border:2px solid");
        let square = doc.append_element(sub, "div");
        for (sizing, expected) in [("auto", 116.), ("100%", 116.), ("50%", 58.)] {
            set_attr(
                &mut doc,
                square,
                "style",
                &format!("aspect-ratio:1;min-height:0;min-width:0;height:{sizing}"),
            );
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let sub = find_box(&root, &|b| b.node == Some(sub)).unwrap();
            assert_eq!(
                sub.dimensions.border_box().width,
                expected + 14.,
                "{sizing}"
            );
            assert_eq!(
                sub.children[0].dimensions.content.width, expected,
                "{sizing}"
            );
        }
    }

    #[test]
    fn orthogonal_lane_subgrid_transfers_row_size_through_nested_borders() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid-lanes;grid-template-rows:120px;width:max-content",
        );
        let vertical = doc.append_element(grid, "div");
        set_attr(&mut doc, vertical, "style", "display:grid-lanes;writing-mode:vertical-lr;grid-template-columns:subgrid;border:3px solid");
        let sub = doc.append_element(vertical, "div");
        set_attr(&mut doc, sub, "style", "display:grid;writing-mode:horizontal-tb;grid-template-rows:subgrid;grid-template-columns:auto 15px;border:2px solid");
        let square = doc.append_element(sub, "div");
        set_attr(
            &mut doc,
            square,
            "style",
            "aspect-ratio:1;min-height:0;min-width:0",
        );
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let width = |id| {
            find_box(&root, &|b| b.node == Some(id))
                .unwrap()
                .dimensions
                .content
                .width
        };
        assert_eq!(width(square), 110.);
        assert_eq!(width(vertical), 129.);
        assert_eq!(width(grid), 135.);
    }

    #[test]
    fn subgrid_transfers_shared_height_to_intrinsic_column() {
        for rule in ["align-self:stretch", "height:100%"] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                "display:grid;grid-template-columns:auto auto;justify-content:start",
            );
            let sub = doc.append_element(grid, "div");
            set_attr(
                &mut doc,
                sub,
                "style",
                "display:grid;grid-template:subgrid / subgrid",
            );
            let item = doc.append_element(sub, "div");
            set_attr(&mut doc, item, "style", &format!("aspect-ratio:2;{rule}"));
            let sibling = doc.append_element(grid, "div");
            set_attr(
                &mut doc,
                sibling,
                "style",
                "width:10px;height:60px;grid-column:2",
            );
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let grid = find_box(&root, &|b| b.node == Some(grid)).unwrap();
            assert_eq!(
                grid.grid_geometry.as_ref().unwrap().tracks[0],
                [120., 10.],
                "{rule}"
            );
        }
    }

    #[test]
    fn positioned_subgrid_resolves_inherited_lines_for_absolute_children() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;grid-template-columns:[a] 30px [b] 40px",
        );
        let sub = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            sub,
            "style",
            "display:grid;position:relative;grid-column:1/-1;grid-template-columns:subgrid",
        );
        let item = doc.append_element(sub, "div");
        set_attr(
            &mut doc,
            item,
            "style",
            "position:absolute;left:0;right:0;grid-column:b/-1",
        );
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let rect = |node| {
            find_box(&root, &|b| b.node == Some(node))
                .unwrap()
                .dimensions
                .content
        };
        assert_eq!((rect(item).x - rect(sub).x, rect(item).width), (30., 40.));
    }

    #[test]
    fn subgrid_padding_past_last_track_keeps_positioned_outer_line() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;grid-template-columns:repeat(3, 20px)",
        );
        let sub = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            sub,
            "style",
            "display:grid;position:relative;grid-column:1/-1;grid-template-columns:subgrid;padding-right:25px",
        );
        let item = doc.append_element(sub, "div");
        set_attr(
            &mut doc,
            item,
            "style",
            "position:absolute;left:0;right:0;grid-column:1/-1",
        );
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let rect = |node| {
            find_box(&root, &|b| b.node == Some(node))
                .unwrap()
                .dimensions
                .content
        };
        assert_eq!((rect(item).x - rect(sub).x, rect(item).width), (0., 35.));
    }

    #[test]
    fn inherited_named_area_packs_lane_items_together_during_intrinsic_sizing() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, grid, "style", "display:grid-lanes;width:max-content;grid-template-rows:10px 20px 30px;grid-template-areas:'.' 'slot' '.'");
        let sub = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            sub,
            "style",
            "display:grid-lanes;grid-template-rows:subgrid;grid-row:2/4;column-gap:3px",
        );
        for width in [15, 25] {
            let item = doc.append_element(sub, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("grid-area:slot;width:{width}px"),
            );
        }
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        for id in [grid, sub] {
            let node = find_box(&root, &|b| b.node == Some(id)).unwrap();
            assert_eq!(node.dimensions.content.width, 43.);
        }
    }

    #[test]
    fn subgrid_named_lines_place_contributions_before_track_sizing() {
        for (axis, placement, index) in [("columns", "column", 0), ("rows", "row", 1)] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(&mut doc,grid,"style",&format!("display:grid;width:200px;height:200px;grid-template-{axis}:1fr [start] auto [end]"));
            let sub = doc.append_element(grid, "div");
            set_attr(
                &mut doc,
                sub,
                "style",
                &format!("display:grid;grid-{placement}:1/-1;grid-template-{axis}:subgrid"),
            );
            let item = doc.append_element(sub, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("width:50px;height:50px;border:5px solid;grid-{placement}:start/end"),
            );
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let grid = find_box(&root, &|b| b.node == Some(grid)).unwrap();
            assert_eq!(
                grid.grid_geometry.as_ref().unwrap().tracks[index],
                [140., 60.],
                "{axis}"
            );
        }
    }

    #[test]
    fn subgrid_line_spans_are_local_to_the_inherited_slice() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;grid-template-columns:10px [a] 20px 30px [a] 40px 50px [a] 60px",
        );
        let sub = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            sub,
            "style",
            "display:grid;grid-template-columns:subgrid;grid-column:2 / span 4",
        );
        let first = doc.append_element(sub, "div");
        let second = doc.append_element(sub, "div");
        set_attr(&mut doc, first, "style", "grid-column:a / span a");
        set_attr(&mut doc, second, "style", "grid-column:span a / -1 a");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 500., 400., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, first).width, 50.);
        assert_eq!(rect_of(&tree, second).x, 60.);
        assert_eq!(rect_of(&tree, second).width, 90.);
    }

    #[test]
    fn percentage_columns_resolve_after_the_min_content_constraint() {
        for property in ["grid-auto-columns", "grid-template-columns"] {
            for (track, expected) in [("25%", 6.), ("minmax(25%,max-content)", 24.)] {
                let mut doc = dom::Document::new();
                let grid = doc.append_element(doc.root(), "div");
                set_attr(
                    &mut doc,
                    grid,
                    "style",
                    &format!("display:grid;width:min-content;font-size:10px;{property}:{track}"),
                );
                let child = doc.append_element(grid, "div");
                doc.append_child(child, dom::NodeData::Text("XXXX XX".into()));
                let styles = style::cascade(&doc, &[]);
                let root = layout_document(&doc, &styles, 400., 300., &Stub, &HashMap::new(), None);
                assert_eq!(rect_of(&root, grid).width, 24.);
                assert_eq!(rect_of(&root, child).width, expected);
            }
        }
    }

    #[test]
    fn grid_resolves_relative_tracks_against_its_own_content_box() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(&mut doc,grid,"style","display:grid;width:300px;height:500px;grid-template-columns:calc(30% + 40px) fit-content(20%);grid-template-rows:minmax(20%,max-content)");
        let item = doc.append_element(grid, "div");
        set_attr(&mut doc, item, "style", "grid-column:2;width:30px");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 700., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, item).x - rect_of(&tree, grid).x, 130.);
        assert_eq!(rect_of(&tree, item).height, 100.);
    }

    #[test]
    fn vertical_grid_fieldset_baseline_skips_the_legend() {
        for (alignment, expected) in [("first baseline", 25.), ("last baseline", 45.)] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, grid, "style", &format!("display:grid;writing-mode:vertical-lr;grid-auto-flow:column;line-height:0;align-items:{alignment}"));
            let sibling = doc.append_element(grid, "div");
            let fieldset = doc.append_element(grid, "fieldset");
            set_attr(
                &mut doc,
                fieldset,
                "style",
                "margin:0;border:10px solid;padding:10px",
            );
            let legend = doc.append_element(fieldset, "legend");
            for (parent, size, line_break) in [
                (sibling, 30, false),
                (legend, 20, false),
                (fieldset, 20, true),
                (fieldset, 20, false),
            ] {
                let span = doc.append_element(parent, "span");
                set_attr(
                    &mut doc,
                    span,
                    "style",
                    &format!("display:inline-block;width:{size}px;height:{size}px"),
                );
                if line_break {
                    doc.append_element(fieldset, "br");
                }
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 600., 400., &Stub, &HashMap::new(), None);
            assert_eq!(
                rect_of(&tree, sibling).x - rect_of(&tree, fieldset).x,
                expected,
                "{alignment}"
            );
        }
    }

    #[test]
    fn grid_shares_synthesized_vertical_baselines_across_rows() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;grid:50px 50px / 100px;justify-items:baseline",
        );
        let items = [20, 50].map(|width| {
            let item = doc.append_element(grid, "div");
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("writing-mode:vertical-rl;width:{width}px"),
            );
            item
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 600., 400., &Stub, &HashMap::new(), None);
        for item in items {
            assert_eq!(rect_of(&tree, item).x - rect_of(&tree, grid).x, 50.);
        }
    }

    #[test]
    fn vertical_inline_grid_exports_the_baseline_aligned_item() {
        for mode in ["vertical-lr", "vertical-rl"] {
            let mut doc = dom::Document::new();
            let wrapper = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                wrapper,
                "style",
                &format!("writing-mode:{mode};text-orientation:sideways;line-height:0"),
            );
            let marker = doc.append_element(wrapper, "div");
            set_attr(
                &mut doc,
                marker,
                "style",
                "display:inline-block;width:20px;height:10px",
            );
            let grid = doc.append_element(wrapper, "div");
            set_attr(
                &mut doc,
                grid,
                "style",
                "display:inline-grid;grid-auto-flow:column",
            );
            let mut aligned = None;
            for (width, align) in [(150, "start"), (75, "baseline"), (100, "start")] {
                let item = doc.append_element(grid, "div");
                set_attr(
                    &mut doc,
                    item,
                    "style",
                    &format!("width:{width}px;height:50px;align-self:{align}"),
                );
                if align == "baseline" {
                    aligned = Some(item);
                }
            }
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 600., 400., &Stub, &HashMap::new(), None);
            assert_eq!(
                rect_of(&tree, marker).x,
                rect_of(&tree, aligned.unwrap()).x,
                "{mode}"
            );
        }
    }

    #[test]
    fn sideways_vertical_lr_grid_synthesizes_the_left_baseline() {
        let rects=grid_item_rects("display:grid;writing-mode:vertical-lr;text-orientation:sideways;align-items:baseline;grid-template-columns:100px 100px;width:200px;font:20px/1 monospace",&[("padding-left:10px","X"),("writing-mode:horizontal-tb;width:100px","Y")]);
        assert_eq!(rects[1].x - rects[0].x, 14.);
    }

    #[test]
    fn grid_item_edges_use_the_area_inline_size() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;width:500px;grid: auto / 80px 100px;gap:20px",
        );
        let item = doc.append_element(grid, "div");
        set_attr(
            &mut doc,
            item,
            "style",
            "grid-column:span 2;margin:10%;padding:5%;height:10px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 600., 400., &Stub, &HashMap::new(), None);
        let b = find_box(&tree, &|b| b.node == Some(item)).unwrap();
        assert_eq!(b.used_margins, Some([20.; 4]));
        assert_eq!(b.dimensions.padding.top, 10.);
        assert_eq!(b.dimensions.content.width, 140.);
        assert_eq!(rect_of(&tree, grid).height, 70.);
    }

    #[test]
    fn named_spans_skip_implicit_lines_on_the_opposite_side() {
        let rects = grid_item_rects(
            "display:grid;grid-template-columns:50px [middle] 100px;grid-auto-columns:10px",
            &[
                ("grid-column:span middle / 6", ""),
                ("grid-column:-2 missing / span missing", ""),
            ],
        );
        assert_eq!(rects[0].width, 130.);
        assert_eq!(rects[1].width, 180.);
    }

    #[test]
    fn grid_placement_counts_named_lines_between_auto_repeats() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;width:90px;grid-template-columns:repeat(auto-fill,[A] 10px [B] 20px)",
        );
        let item = doc.append_element(grid, "div");
        set_attr(&mut doc, item, "style", "grid-column:2 A / -1 B");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 300., &Stub, &HashMap::new(), None);
        let r = find_box(&tree, &|b| b.node == Some(item))
            .unwrap()
            .dimensions
            .content;
        assert_eq!((r.x, r.width), (30., 40.));
    }

    #[test]
    fn fixed_grid_fit_content_includes_gaps_and_replaced_items_preserve_ratio() {
        for (align, width, height) in [
            ("normal", 80., 40.),
            ("stretch normal", 400., 200.),
            ("normal stretch", 100., 50.),
            ("stretch", 100., 200.),
        ] {
            let mut doc = dom::Document::new();
            let grid = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, grid, "style", &format!("display:grid;width:fit-content;grid:200px / 100px 50px;gap:5px;place-items:{align}"));
            let img = doc.append_element(grid, "img");
            let styles = style::cascade(&doc, &[]);
            let images = HashMap::from([(img, (80., 40.))]);
            let tree = layout_document(&doc, &styles, 500., 400., &Stub, &images, None);
            assert_eq!(rect_of(&tree, grid).width, 155.);
            let item = rect_of(&tree, img);
            assert_eq!((item.width, item.height), (width, height), "{align}");
        }
    }

    #[test]
    fn abspos_grid_descendant_uses_lines_through_static_wrappers() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;position:relative;grid:30px 50px / 40px 60px;padding:5px",
        );
        let wrapper = doc.append_element(grid, "div");
        let item = doc.append_element(wrapper, "div");
        set_attr(
            &mut doc,
            item,
            "style",
            "position:absolute;grid-area:2 / 2 / 3 / 3;top:0;bottom:0;left:0;right:0",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 300., &Stub, &HashMap::new(), None);
        let r = find_box(&tree, &|b| b.node == Some(item))
            .unwrap()
            .dimensions
            .content;
        assert_eq!((r.x, r.y, r.width, r.height), (45., 35., 60., 50.));
    }

    #[test]
    fn abspos_grid_descendant_keeps_stretched_orthogonal_width() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            grid,
            "style",
            "display:grid;position:relative;grid:30px 50px / 40px 60px;padding:5px",
        );
        let wrapper = doc.append_element(grid, "div");
        let item = doc.append_element(wrapper, "div");
        set_attr(
            &mut doc,
            item,
            "style",
            "position:absolute;grid-area:2 / 2 / 3 / 3;top:0;bottom:0;left:40px;right:30px;writing-mode:vertical-lr",
        );
        doc.append_child(item, dom::NodeData::Text("ABC".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 300., &Stub, &HashMap::new(), None);
        let r = find_box(&tree, &|b| b.node == Some(item))
            .unwrap()
            .dimensions
            .content;
        assert_eq!((r.x, r.y, r.width, r.height), (85., 35., 0., 50.));
    }

    #[test]
    fn abspos_grid_child_end_lines_use_padding_box_edges() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let grid = doc.append_element(body, "div");
        let child = doc.append_element(grid, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            grid,
            style::ComputedStyle {
                display: style::Display::Grid,
                display_block: true,
                position: style::Position::Relative,
                width: Some(500.0),
                height: Some(500.0),
                padding: style::Edges::all(15.0),
                grid_template_columns: vec![
                    style::TrackSize::Px(50.0),
                    style::TrackSize::Px(100.0),
                    style::TrackSize::Px(150.0),
                    style::TrackSize::Px(200.0),
                ],
                grid_template_rows: vec![
                    style::TrackSize::Px(50.0),
                    style::TrackSize::Px(100.0),
                    style::TrackSize::Px(150.0),
                    style::TrackSize::Px(200.0),
                ],
                ..Default::default()
            },
        );
        styles.insert(
            child,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                position: style::Position::Absolute,
                width_pct: Some(1.0),
                height_pct: Some(1.0),
                grid_column: Some(style::GridPlacement {
                    start: None,
                    start_span: None,
                    end: style::GridEnd::Line(3),
                }),
                grid_row: Some(style::GridPlacement {
                    start: None,
                    start_span: None,
                    end: style::GridEnd::Line(2),
                }),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let gbox = find_box(&root_box, &|x| x.node == Some(grid)).unwrap();
        let cbox = find_box(&root_box, &|x| x.node == Some(child)).unwrap();
        let pad = gbox.dimensions.padding_box();
        let c = cbox.dimensions.content;
        assert!((c.x - pad.x).abs() < 0.5, "x={} want {}", c.x, pad.x);
        assert!((c.y - pad.y).abs() < 0.5, "y={} want {}", c.y, pad.y);
        assert!((c.width - 165.0).abs() < 0.5, "width={} want 165", c.width);
        assert!((c.height - 65.0).abs() < 0.5, "height={} want 65", c.height);
    }

    #[test]
    fn abspos_grid_child_rtl_column_lines_map_from_inline_start() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let grid = doc.append_element(body, "div");
        let child = doc.append_element(grid, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            grid,
            style::ComputedStyle {
                display: style::Display::Grid,
                display_block: true,
                position: style::Position::Relative,
                direction: style::Direction::Rtl,
                width: Some(500.0),
                height: Some(500.0),
                padding: style::Edges::all(15.0),
                grid_template_columns: vec![
                    style::TrackSize::Px(50.0),
                    style::TrackSize::Px(100.0),
                    style::TrackSize::Px(150.0),
                    style::TrackSize::Px(200.0),
                ],
                grid_template_rows: vec![style::TrackSize::Px(50.0)],
                ..Default::default()
            },
        );
        styles.insert(
            child,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                position: style::Position::Absolute,
                width_pct: Some(1.0),
                height_pct: Some(1.0),
                grid_column: Some(style::GridPlacement {
                    start: Some(1),
                    start_span: None,
                    end: style::GridEnd::Line(2),
                }),
                grid_row: Some(style::GridPlacement {
                    start: Some(1),
                    start_span: None,
                    end: style::GridEnd::Line(2),
                }),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let cbox = find_box(&root_box, &|x| x.node == Some(child)).unwrap();
        let c = cbox.dimensions.content;
        assert!((c.x - 465.0).abs() < 0.5, "x={} want 465", c.x);
        assert!((c.width - 50.0).abs() < 0.5, "width={} want 50", c.width);
    }

    #[test]
    fn sibling_after_wrapped_paragraph_clears_its_margin_box() {
        // body > p (multi-line wrapped text) , div (sibling). The sibling's content.y must be
        // >= the paragraph block's margin-box bottom (no vertical overlap). This guards the bug
        // where a block with wrapped inline content under-reported its height.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let p = doc.append_element(body, "p");
        doc.append_child(
            p,
            dom::NodeData::Text("one two three four five six seven".into()),
        );
        let sib = doc.append_element(body, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(p, block_style(true)); // font_size 16 default
        styles.insert(
            sib,
            style::ComputedStyle {
                display_block: true,
                height: Some(10.0),
                ..Default::default()
            },
        );

        // Narrow width forces the paragraph to wrap to several lines.
        let root_box = layout_document(&doc, &styles, 60.0, 600.0, &Stub, &HashMap::new(), None);
        let pbox = find_box(&root_box, &|x| x.node == Some(p)).unwrap();
        let sbox = find_box(&root_box, &|x| x.node == Some(sib)).unwrap();

        let lines = count_boxes(pbox, &|x| matches!(x.content, BoxContent::Text(_)));
        assert!(
            lines > 1,
            "expected the paragraph to wrap, got {lines} line(s)"
        );
        let p_bottom = pbox.dimensions.margin_box().y + pbox.dimensions.margin_box().height;
        assert!(
            sbox.dimensions.content.y >= p_bottom - 0.01,
            "sibling overlaps paragraph: sib.y={} < p margin-box bottom {}",
            sbox.dimensions.content.y,
            p_bottom
        );
    }

    #[test]
    fn relative_inline_block_offsets_do_not_change_line_placement() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, root, "style", "width:200px");
        let [first, next] = ["position:relative;top:30px;left:5%", ""].map(|extra| {
            let b = doc.append_element(root, "span");
            set_attr(
                &mut doc,
                b,
                "style",
                &format!("display:inline-block;width:60px;height:24px;{extra}"),
            );
            b
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let a = rect_of(&tree, first);
        let b = rect_of(&tree, next);
        assert_eq!((a.x, a.y), (10., 30.));
        assert_eq!((b.x, b.y), (60., 0.));
        // A baseline-aligned empty block leaves room for the parent
        // descent. The visual offset does not affect that line height.
        assert_eq!(
            rect_of(&tree, root).height,
            24. + Stub.normal_descent(16., None)
        );
    }

    #[test]
    fn lone_baseline_images_and_empty_inline_blocks_leave_room_for_descent() {
        for (tag, display) in [("img", "inline"), ("span", "inline-block")] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, parent, "style", "font:50px/1 serif");
            let item = doc.append_element(parent, tag);
            set_attr(
                &mut doc,
                item,
                "style",
                &format!("display:{display};width:50px;height:50px"),
            );
            let styles = style::cascade(&doc, &[]);
            let sizes = HashMap::from([(item, (50., 50.))]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &sizes, None);
            assert_eq!(rect_of(&tree, parent).height, 60., "{tag}");
        }
    }

    #[test]
    fn top_aligned_images_preserve_the_parent_line_height() {
        let mut doc = dom::Document::new();
        let line = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, line, "style", "line-height:26px");
        let first = doc.append_element(line, "img");
        doc.append_element(line, "br");
        let second = doc.append_element(line, "img");
        for img in [first, second] {
            set_attr(&mut doc, img, "style", "vertical-align:top");
        }
        let styles = style::cascade(&doc, &[]);
        let sizes = HashMap::from([(first, (22., 22.)), (second, (22., 22.))]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &sizes, None);
        assert_eq!(rect_of(&tree, second).y - rect_of(&tree, first).y, 26.);
        assert_eq!(rect_of(&tree, line).height, 52.);
    }

    #[test]
    fn inline_image_bottom_aligns_with_adjacent_heading_baseline() {
        let mut doc = dom::Document::new();
        let heading = doc.append_element(doc.root(), "h1");
        let link = doc.append_element(heading, "a");
        let img = doc.append_element(link, "img");
        doc.append_child(heading, dom::NodeData::Text(" Heading".into()));
        let styles = style::cascade(&doc, &[]);
        let sizes = HashMap::from([(img, (128., 128.))]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &sizes, None);
        let image = rect_of(&tree, img);
        let run = collect_text_box_list(&tree)[0];
        let text = run.dimensions.content;
        assert!((text.y + crate::flex::text_baseline(run) - image.y - image.height).abs() < 0.01);
        assert!(text.height < image.height);
    }

    #[test]
    fn relative_wrapper_offsets_use_the_containing_block_through_anonymous_lines() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let span = doc.append_element(parent, "span");
        let img = doc.append_element(span, "img");
        doc.append_element(parent, "div");
        set_attr(&mut doc, parent, "style", "width:400px;height:500px");
        set_attr(
            &mut doc,
            span,
            "style",
            "position:relative;top:-5%;left:10%",
        );
        let styles = style::cascade(&doc, &[]);
        let sizes = HashMap::from([(img, (100., 40.))]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &sizes, None);
        let image = rect_of(&root, img);
        assert_eq!((image.x, image.y), (40., -25.));
    }

    #[test]
    fn absolute_descendants_survive_table_grid_flattening() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "table");
        let row = doc.append_element(table, "tr");
        let cell = doc.append_element(row, "td");
        set_attr(
            &mut doc,
            cell,
            "style",
            "position:absolute;right:30px;top:25px;width:90px;height:60px;padding:0",
        );
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let rect = rect_of(&root, cell);
        assert_eq!((rect.x, rect.y), (680., 25.));
    }

    #[test]
    fn absolute_box_sizes_to_the_constrained_inline_block() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let child = doc.append_element(parent, "span");
        set_attr(&mut doc, parent, "style", "position:absolute");
        set_attr(
            &mut doc,
            child,
            "style",
            "display:inline-block;max-width:32px",
        );
        doc.append_child(child, dom::NodeData::Text("abcdefghijklmno".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, parent).width, 32.);
    }

    #[test]
    fn relative_inline_image_moves_without_advancing_the_next_image() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        let img = doc.append_element(body, "img");
        let next = doc.append_element(body, "img");
        let styles = HashMap::from([
            (body, block_style(true)),
            (
                img,
                style::ComputedStyle {
                    position: style::Position::Relative,
                    left: Some(80.),
                    top: Some(160.),
                    ..Default::default()
                },
            ),
            (next, style::ComputedStyle::default()),
        ]);
        let sizes = HashMap::from([(img, (80., 80.)), (next, (80., 80.))]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &sizes, None);
        for (id, y) in [(img, 160.), (next, 0.)] {
            let r = find_box(&root, &|b| b.node == Some(id))
                .unwrap()
                .dimensions
                .content;
            assert_eq!((r.x, r.y), (80., y));
        }
    }

    #[test]
    fn image_box_uses_intrinsic_size_when_no_css() {
        // body > img (no CSS width/height) with intrinsic (100, 50).
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let img = doc.append_element(body, "img");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(img, style::ComputedStyle::default()); // inline by default

        let mut intrinsic = HashMap::new();
        intrinsic.insert(img, (100.0, 50.0));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &intrinsic, None);
        let ibox = find_box(&root_box, &|x| matches!(x.content, BoxContent::Image(_))).unwrap();
        assert_eq!(ibox.dimensions.content.width, 100.0);
        assert_eq!(ibox.dimensions.content.height, 50.0);
        assert_eq!(ibox.node, Some(img));
    }

    #[test]
    fn absolutely_positioned_image_keeps_intrinsic_size() {
        // Regression (wikipedia.org globe logo): an `position: absolute` <img> must keep its
        // build-time intrinsic size. The out-of-flow path used to size it like a container —
        // width from `intrinsic_width` (0, no children) and height from children (0) — so the
        // logo collapsed to 0×0 and never painted.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let cb = doc.append_element(body, "div");
        let img = doc.append_element(cb, "img");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            cb,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                position: style::Position::Relative,
                width: Some(400.0),
                height: Some(300.0),
                ..Default::default()
            },
        );
        styles.insert(
            img,
            style::ComputedStyle {
                position: style::Position::Absolute,
                top: Some(10.0),
                left: Some(20.0),
                ..Default::default()
            },
        );

        let mut intrinsic = HashMap::new();
        intrinsic.insert(img, (200.0, 183.0));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &intrinsic, None);
        let pbox = find_box(&root_box, &|x| x.node == Some(cb)).unwrap();
        let ibox = find_box(&root_box, &|x| matches!(x.content, BoxContent::Image(_))).unwrap();
        let pad = pbox.dimensions.padding_box();
        let c = ibox.dimensions.content;
        assert_eq!(
            (c.width, c.height),
            (200.0, 183.0),
            "image must keep intrinsic size"
        );
        // Anchored at top:10 / left:20 from the positioned ancestor's padding box.
        assert!(
            (c.x - (pad.x + 20.0)).abs() < 0.01,
            "c.x={} pad.x={}",
            c.x,
            pad.x
        );
        assert!(
            (c.y - (pad.y + 10.0)).abs() < 0.01,
            "c.y={} pad.y={}",
            c.y,
            pad.y
        );
    }

    #[test]
    fn input_with_value_produces_text_child() {
        // body > input value="hello" → the input box has a Text("hello") child.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let input = doc.append_element(body, "input");
        if let dom::NodeData::Element(e) = &mut doc.get_mut(input).data {
            e.attrs.insert("value".to_string(), "hello".to_string());
        }

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            input,
            style::ComputedStyle {
                width: Some(120.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let txt = find_box(
            &root_box,
            &|x| matches!(&x.content, BoxContent::Text(s) if s == "hello"),
        );
        let txt = txt.expect("input value must render as a Text box");
        // The rendered text traces back to the input element.
        assert_eq!(txt.node, Some(input));
    }

    #[test]
    fn block_image_fills_sized_wrapper_in_centered_flex_row() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        let item = doc.append_element(row, "div");
        let wrapper = doc.append_element(item, "div");
        let img = doc.append_element(wrapper, "img");
        set_attr(
            &mut doc,
            row,
            "style",
            "display:flex;align-items:center;height:46px",
        );
        set_attr(&mut doc, item, "style", "flex:none");
        set_attr(
            &mut doc,
            wrapper,
            "style",
            "width:30px;height:30px;max-height:100%",
        );
        set_attr(
            &mut doc,
            img,
            "style",
            "display:block;width:100%;height:100%;max-width:100%",
        );
        let styles = style::cascade(&doc, &[]);
        let intrinsic = HashMap::from([(img, (70., 70.))]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &intrinsic, None);
        for node in [item, wrapper, img] {
            let r = rect_of(&tree, node);
            assert_eq!(
                (r.width, r.height, r.y),
                (30., 30., rect_of(&tree, row).y + 8.)
            );
        }
    }

    #[test]
    fn block_image_percentages_transfer_ratio_only_to_auto_dimensions() {
        for (css, expected) in [
            ("width:50%", (100., 50.)),
            ("height:50%", (80., 40.)),
            ("width:50%;height:50%", (100., 40.)),
            ("width:50%;height:20px", (100., 20.)),
        ] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            let img = doc.append_element(parent, "img");
            set_attr(&mut doc, parent, "style", "width:200px;height:80px");
            set_attr(&mut doc, img, "style", &format!("display:block;{css}"));
            let styles = style::cascade(&doc, &[]);
            let intrinsic = HashMap::from([(img, (400., 200.))]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &intrinsic, None);
            let r = rect_of(&tree, img);
            assert_eq!((r.width, r.height), expected, "{css}");
        }
    }

    #[test]
    fn inline_image_resolves_both_percentages_before_object_fit() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let img = doc.append_element(parent, "img");
        set_attr(&mut doc, parent, "style", "width:300px;height:200px");
        set_attr(
            &mut doc,
            img,
            "style",
            "width:100%;height:100%;object-fit:contain",
        );
        let styles = style::cascade(&doc, &[]);
        let images = HashMap::from([(img, (100., 400.))]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &images, None);
        let rect = rect_of(&tree, img);
        assert_eq!((rect.width, rect.height), (300., 200.));
    }

    #[test]
    fn inline_image_percentages_use_the_line_container_before_wrapping() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let a = doc.append_element(parent, "img");
        let b = doc.append_element(parent, "img");
        set_attr(&mut doc, parent, "style", "width:200px");
        set_attr(
            &mut doc,
            a,
            "style",
            "width:50%;box-sizing:border-box;padding:0 10px",
        );
        set_attr(&mut doc, b, "style", "width:50%;height:30px");
        let styles = style::cascade(&doc, &[]);
        let intrinsic = HashMap::from([(a, (400., 200.)), (b, (400., 200.))]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &intrinsic, None);
        let first = rect_of(&tree, a);
        let second = rect_of(&tree, b);
        assert_eq!((first.width, first.height), (100., 40.));
        assert_eq!((second.width, second.height), (100., 30.));
        assert_eq!(second.x, first.x + 100.);
    }

    #[test]
    fn inline_block_image_uses_height_of_positioned_ratio_card() {
        let mut doc = dom::Document::new();
        let card = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            card,
            "style",
            "position:absolute;width:120px;aspect-ratio:1/1;padding:10px;box-sizing:border-box",
        );
        let logo = doc.append_element(card, "img");
        set_attr(
            &mut doc,
            logo,
            "style",
            "display:inline-block;width:100%;height:100%;object-fit:contain",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(
            &doc,
            &styles,
            800.,
            600.,
            &Stub,
            &HashMap::from([(logo, (200., 50.))]),
            None,
        );
        let image = rect_of(&tree, logo);
        assert_eq!((image.width, image.height), (100., 100.));
    }

    #[test]
    fn absolute_menu_reserves_nested_nowrap_label_width() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "position:relative;width:40px");
        let menu = doc.append_element(parent, "div");
        set_attr(&mut doc, menu, "style", "position:absolute;min-width:100%");
        let item = doc.append_element(menu, "div");
        let label = doc.append_element(item, "a");
        set_attr(
            &mut doc,
            label,
            "style",
            "display:block;white-space:nowrap;padding:0 10px;font-size:10px",
        );
        doc.append_child(label, dom::NodeData::Text("one two three".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, menu).width, 98.);
    }

    #[test]
    fn absolute_link_shrink_wraps_constrained_images() {
        let mut doc = dom::Document::new();
        let link = doc.append_element(doc.root(), "a");
        set_attr(
            &mut doc,
            link,
            "style",
            "position:absolute;left:0;text-align:center",
        );
        let a = doc.append_element(link, "img");
        let b = doc.append_element(link, "img");
        set_attr(&mut doc, a, "style", "max-width:200px");
        set_attr(&mut doc, b, "style", "max-height:100px;opacity:0.01");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(
            &doc,
            &styles,
            800.,
            600.,
            &Stub,
            &HashMap::from([(a, (328., 164.)), (b, (328., 164.))]),
            None,
        );
        assert_eq!(rect_of(&tree, link).width, 400.);
        assert_eq!(rect_of(&tree, a).x, rect_of(&tree, link).x);
        assert_eq!(rect_of(&tree, b).x, rect_of(&tree, a).x + 200.);
    }

    #[test]
    fn linked_image_percentage_hint_uses_container_unless_css_overrides_it() {
        for (css, width) in [
            ("", 320.),
            ("width:50%", 160.),
            ("width:auto", 512.),
            ("width:100px", 100.),
        ] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, parent, "style", "width:320px");
            let link = doc.append_element(parent, "a");
            let img = doc.append_element(link, "img");
            set_attr(&mut doc, img, "width", "100%");
            set_attr(&mut doc, img, "style", css);
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(
                &doc,
                &styles,
                800.,
                600.,
                &Stub,
                &HashMap::from([(img, (512., 256.))]),
                None,
            );
            let rect = rect_of(&tree, img);
            assert_eq!((rect.width, rect.height), (width, width / 2.), "{css}");
        }
    }

    #[test]
    fn inline_image_recomputes_auto_height_before_applying_max_height() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "width:300px");
        let img = doc.append_element(parent, "img");
        set_attr(&mut doc, img, "width", "800");
        set_attr(&mut doc, img, "height", "400");
        set_attr(
            &mut doc,
            img,
            "style",
            "max-width:80%;height:auto;max-height:200px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(
            &doc,
            &styles,
            800.,
            600.,
            &Stub,
            &HashMap::from([(img, (800., 400.))]),
            None,
        );
        let image = rect_of(&tree, img);
        assert_eq!(image.width, 240.);
        assert!((image.height - 120.).abs() < 0.001);
    }

    #[test]
    fn image_box_css_width_preserves_intrinsic_aspect_ratio() {
        // CSS width:200, no height, intrinsic 100x50 (2:1) → height 100.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let img = doc.append_element(body, "img");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            img,
            style::ComputedStyle {
                width: Some(200.0),
                ..Default::default()
            },
        );

        let mut intrinsic = HashMap::new();
        intrinsic.insert(img, (100.0, 50.0));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &intrinsic, None);
        let ibox = find_box(&root_box, &|x| matches!(x.content, BoxContent::Image(_))).unwrap();
        assert_eq!(ibox.dimensions.content.width, 200.0);
        assert!(
            (ibox.dimensions.content.height - 100.0).abs() < 0.01,
            "aspect-preserved height = {}",
            ibox.dimensions.content.height
        );
    }

    #[test]
    fn image_box_explicit_both_dimensions() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let img = doc.append_element(body, "img");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            img,
            style::ComputedStyle {
                width: Some(40.0),
                height: Some(30.0),
                ..Default::default()
            },
        );

        // Intrinsic provided but explicit CSS wins.
        let mut intrinsic = HashMap::new();
        intrinsic.insert(img, (100.0, 50.0));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &intrinsic, None);
        let ibox = find_box(&root_box, &|x| matches!(x.content, BoxContent::Image(_))).unwrap();
        assert_eq!(ibox.dimensions.content.width, 40.0);
        assert_eq!(ibox.dimensions.content.height, 30.0);
    }

    #[test]
    fn block_image_max_width_scales_auto_height_before_centering() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let a = doc.append_element(parent, "img");
        let b = doc.append_element(parent, "img");
        set_attr(&mut doc, parent, "style", "width:200px");
        set_attr(
            &mut doc,
            a,
            "style",
            "display:block;max-width:80%;margin:auto;height:100%",
        );
        set_attr(
            &mut doc,
            b,
            "style",
            "display:block;width:400px;max-width:100%;height:40px",
        );
        let styles = style::cascade(&doc, &[]);
        let intrinsic = HashMap::from([(a, (400., 200.)), (b, (400., 200.))]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &intrinsic, None);
        let first = rect_of(&tree, a);
        let second = rect_of(&tree, b);
        assert_eq!((first.x, first.width, first.height), (20., 160., 80.));
        assert_eq!((second.y, second.width, second.height), (80., 200., 40.));
    }

    #[test]
    fn block_image_contributes_height_so_sibling_clears_it() {
        // body > img(display:block, 100x50), div(sibling). Sibling must clear the image.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let img = doc.append_element(body, "img");
        let sib = doc.append_element(body, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            img,
            style::ComputedStyle {
                display: style::Display::Block,
                display_block: true,
                ..Default::default()
            },
        );
        styles.insert(
            sib,
            style::ComputedStyle {
                display_block: true,
                height: Some(10.0),
                ..Default::default()
            },
        );

        let mut intrinsic = HashMap::new();
        intrinsic.insert(img, (100.0, 50.0));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &intrinsic, None);
        let ibox = find_box(&root_box, &|x| matches!(x.content, BoxContent::Image(_))).unwrap();
        let sbox = find_box(&root_box, &|x| x.node == Some(sib)).unwrap();
        assert_eq!(ibox.dimensions.content.height, 50.0);
        // Sibling stacks below the image's 50px-tall margin box.
        assert!(
            (sbox.dimensions.content.y - 50.0).abs() < 0.01,
            "sibling y = {} (should clear the 50px image)",
            sbox.dimensions.content.y
        );
    }

    #[test]
    fn grid_item_caps_inline_picture_after_an_anonymous_block() {
        let mut doc = dom::Document::new();
        let grid = doc.append_element(doc.root(), "div");
        let item = doc.append_element(grid, "div");
        let spacer = doc.append_element(item, "div");
        let picture = doc.append_element(item, "picture");
        let img = doc.append_element(picture, "img");
        let styles = HashMap::from([
            (
                grid,
                style::ComputedStyle {
                    display: style::Display::Grid,
                    align_items: style::AlignItems::Center,
                    ..Default::default()
                },
            ),
            (
                item,
                style::ComputedStyle {
                    max_height: Some(style::SizeConstraint::Px(120.)),
                    ..block_style(true)
                },
            ),
            (spacer, block_style(true)),
            (picture, block_style(false)),
            (
                img,
                style::ComputedStyle {
                    max_width: Some(style::SizeConstraint::Pct(1.)),
                    max_height: Some(style::SizeConstraint::Pct(1.)),
                    ..Default::default()
                },
            ),
        ]);
        for (width, expected) in [(800., (300., 120.)), (200., (200., 80.))] {
            let root = layout_document(
                &doc,
                &styles,
                width,
                600.,
                &Stub,
                &HashMap::from([(img, (1000., 400.))]),
                None,
            );
            let r = rect_of(&root, img);
            assert!(
                (r.width - expected.0).abs() < 0.01 && (r.height - expected.1).abs() < 0.01,
                "{r:?}"
            );
            assert!(rect_of(&root, item).height <= 120.);
        }
    }

    #[test]
    fn a_dimensionless_svg_document_fills_the_available_inline_size() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "width:140px");
        let object = doc.append_element(parent, "object");
        let styles = style::cascade(&doc, &[]);
        let vectors = HashMap::from([(
            object,
            VectorSize {
                width: None,
                height: None,
                ratio: None,
            },
        )]);
        let sizes = HashMap::from([(object, (300., 150.))]);
        let images = ImageMetrics {
            sizes: &sizes,
            vector_sizes: &vectors,
            generated: &HashMap::new(),
        };
        let tree = layout_document_with_images(&doc, &styles, 800., 600., &Stub, images, None);
        let size = rect_of(&tree, object);
        assert_eq!((size.width, size.height), (140., 150.));
    }

    #[test]
    fn percentage_float_height_uses_the_block_around_anonymous_lines() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let background = doc.append_element(parent, "div");
        let float = doc.append_element(parent, "div");
        doc.append_child(parent, dom::NodeData::Text("x".into()));
        doc.append_element(parent, "div");
        set_attr(&mut doc, parent, "style", "height:200px;position:relative");
        set_attr(
            &mut doc,
            background,
            "style",
            "position:absolute;left:0;top:0;width:100px;height:100px;background:red",
        );
        set_attr(
            &mut doc,
            float,
            "style",
            "float:left;position:relative;width:100px;height:50%;background:green",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, float).height, 100.);
        assert_eq!(
            HitRegions::from_layout(&tree, 1.).node_at(50., 50.),
            Some(float)
        );
    }

    #[test]
    fn an_anonymous_block_preserves_the_percentage_height_basis_for_canvas_sizing() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let wrap = doc.append_element(parent, "div");
        set_attr(&mut doc, wrap, "style", "display:inline-block;height:100px");
        let canvas = doc.append_element(wrap, "canvas");
        set_attr(&mut doc, canvas, "width", "10");
        set_attr(&mut doc, canvas, "height", "10");
        set_attr(&mut doc, canvas, "style", "height:100%");
        doc.append_element(wrap, "p");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, wrap).width, 100.);
        assert_eq!(rect_of(&tree, canvas).width, 100.);
    }

    #[test]
    fn inline_image_advances_the_line() {
        // body > p > [ "ab", img(20x10), "cd" ]: the image is atomic inline, to the right of "ab".
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let p = doc.append_element(body, "p");
        doc.append_child(p, dom::NodeData::Text("ab".into()));
        let img = doc.append_element(p, "img");
        doc.append_child(p, dom::NodeData::Text("cd".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(p, block_style(true));
        styles.insert(img, style::ComputedStyle::default());

        let mut intrinsic = HashMap::new();
        intrinsic.insert(img, (20.0, 10.0));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &intrinsic, None);
        let ibox = find_box(&root_box, &|x| matches!(x.content, BoxContent::Image(_))).unwrap();
        assert_eq!(ibox.dimensions.content.width, 20.0);
        // Sits to the right of the leading "ab" word.
        assert!(
            ibox.dimensions.content.x > 0.0,
            "image x = {}",
            ibox.dimensions.content.x
        );
    }

    #[test]
    fn image_with_no_size_known_produces_no_box() {
        // No CSS size, no intrinsic entry → nothing to draw, no Image box.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let img = doc.append_element(body, "img");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(img, style::ComputedStyle::default());

        let intrinsic: HashMap<dom::NodeId, (f32, f32)> = HashMap::new();
        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &intrinsic, None);
        assert!(find_box(&root_box, &|x| matches!(x.content, BoxContent::Image(_))).is_none());
    }

    #[test]
    fn column_measures_wrapped_text_at_its_stretched_width() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        let message = doc.append_element(body, "div");
        let paragraph = doc.append_element(message, "p");
        doc.append_child(
            paragraph,
            dom::NodeData::Text("one two three four five six seven eight".into()),
        );
        let actions = doc.append_element(body, "div");
        let styles = HashMap::from([
            (
                body,
                style::ComputedStyle {
                    display: style::Display::Flex,
                    flex_direction: style::FlexDirection::Column,
                    width: Some(120.),
                    ..Default::default()
                },
            ),
            (
                message,
                style::ComputedStyle {
                    padding: style::Edges::all(10.),
                    ..block_style(true)
                },
            ),
            (paragraph, block_style(true)),
            (actions, block_style(true)),
        ]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let p = rect_of(&root, paragraph);
        assert_eq!(p.width, 100.);
        assert!(p.height > 30.);
        assert!(rect_of(&root, actions).y >= p.y + p.height + 10.);
    }

    #[test]
    fn flex_column_items_do_not_overlap_and_container_encompasses_them() {
        // A column flex of three items whose heights come from their (wrapped) content, plus a row
        // gap. Items must stack without overlap and the container height must be >= the sum of
        // item heights + gaps.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let c = doc.append_element(body, "div");
        let a = doc.append_element(c, "div");
        let b = doc.append_element(c, "div");
        let d = doc.append_element(c, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            c,
            style::ComputedStyle {
                display: style::Display::Flex,
                display_block: true,
                flex_direction: style::FlexDirection::Column,
                width: Some(200.0),
                row_gap: 8.0,
                ..Default::default()
            },
        );
        // Items have no explicit height; their height is driven by content (one line of text each).
        for &id in &[a, b, d] {
            styles.insert(id, block_style(true));
        }
        doc.append_child(a, dom::NodeData::Text("alpha".into()));
        doc.append_child(b, dom::NodeData::Text("beta".into()));
        doc.append_child(d, dom::NodeData::Text("gamma".into()));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let cbox = find_box(&root_box, &|x| x.node == Some(c)).unwrap();
        let boxes: Vec<_> = [a, b, d]
            .iter()
            .map(|&id| find_box(&root_box, &|x| x.node == Some(id)).unwrap())
            .collect();

        // Each item starts at or below the previous item's margin-box bottom.
        let mut sum_h = 0.0f32;
        for i in 0..boxes.len() {
            let mb = boxes[i].dimensions.margin_box();
            sum_h += mb.height;
            if i > 0 {
                let prev = boxes[i - 1].dimensions.margin_box();
                assert!(
                    boxes[i].dimensions.content.y >= prev.y + prev.height - 0.01,
                    "flex column item {i} overlaps the previous: y={} prev-bottom={}",
                    boxes[i].dimensions.content.y,
                    prev.y + prev.height
                );
            }
        }
        // Each item should actually have a non-zero height (the (792,275) zero-height bug).
        for (i, bx) in boxes.iter().enumerate() {
            assert!(
                bx.dimensions.content.height > 0.0,
                "item {i} has zero height"
            );
        }
        // Container height >= sum of item heights + gaps between them.
        let expected_min = sum_h + 8.0 * 2.0;
        assert!(
            cbox.dimensions.content.height >= expected_min - 0.01,
            "container height {} < items+gaps {}",
            cbox.dimensions.content.height,
            expected_min
        );
    }

    /// Set an attribute on an element node (test helper).
    fn set_attr(doc: &mut dom::Document, id: dom::NodeId, name: &str, value: &str) {
        if let dom::NodeData::Element(e) = &mut doc.get_mut(id).data {
            e.attrs.insert(name.to_string(), value.to_string());
        }
    }

    /// Does any text run in the subtree contain `needle`?
    fn has_text(b: &LayoutBox, needle: &str) -> bool {
        find_box(
            b,
            &|x| matches!(&x.content, BoxContent::Text(s) if s.contains(needle)),
        )
        .is_some()
    }

    #[test]
    fn body_after_frameset_still_propagates_overflow() {
        let mut doc = dom::Document::new();
        let html = doc.append_element(doc.root(), "html");
        doc.append_element(html, "frameset");
        let body = doc.append_element(html, "body");
        set_attr(
            &mut doc,
            body,
            "style",
            "position:absolute; overflow:hidden; width:100px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let body_box = find_box(&tree, &|b| b.node == Some(body)).unwrap();
        assert_eq!(body_box.dimensions.content.width, 100.);
        assert!(!body_box.style.clips_overflow);
    }

    #[test]
    fn checked_checkbox_renders_checked_indicator() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let input = doc.append_element(body, "input");
        set_attr(&mut doc, input, "type", "checkbox");
        set_attr(&mut doc, input, "checked", "");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(input, style::ComputedStyle::default());

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let ibox = find_box(&root_box, &|x| x.node == Some(input)).unwrap();
        // The checkbox is a drawn Widget; checked state is carried on the Widget content.
        assert!(
            matches!(
                ibox.content,
                BoxContent::Widget(WidgetKind::Checkbox { checked: true })
            ),
            "expected a checked Checkbox widget, got {:?}",
            ibox.content
        );
        // It has a non-zero box so it paints (and hit-tests).
        assert!(ibox.dimensions.content.width > 0.0 && ibox.dimensions.content.height > 0.0);
    }

    #[test]
    fn unchecked_checkbox_renders_empty_indicator() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let input = doc.append_element(body, "input");
        set_attr(&mut doc, input, "type", "checkbox");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(input, style::ComputedStyle::default());

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let ibox = find_box(&root_box, &|x| x.node == Some(input)).unwrap();
        assert!(
            matches!(
                ibox.content,
                BoxContent::Widget(WidgetKind::Checkbox { checked: false })
            ),
            "expected an unchecked Checkbox widget, got {:?}",
            ibox.content
        );
    }

    #[test]
    fn search_input_preferred_width_comes_from_size_not_placeholder() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, row, "style", "display:flex;width:400px");
        let input = doc.append_element(row, "input");
        set_attr(&mut doc, input, "type", "search");
        set_attr(
            &mut doc,
            input,
            "style",
            "font-size:10px;padding:0;border:0",
        );
        let width = |doc: &dom::Document| {
            let styles = style::cascade(doc, &[]);
            let tree = layout_document(doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            find_box(&tree, &|b| b.node == Some(input))
                .unwrap()
                .dimensions
                .border_box()
                .width
        };
        set_attr(&mut doc, input, "placeholder", "Search");
        assert_eq!(width(&doc), 130.);
        set_attr(
            &mut doc,
            input,
            "value",
            "a very long search query that should scroll",
        );
        assert_eq!(width(&doc), 130.);
        set_attr(&mut doc, input, "size", "5");
        assert_eq!(width(&doc), 40.);
        set_attr(&mut doc, input, "size", "0");
        assert_eq!(width(&doc), 130.);
        set_attr(&mut doc, input, "style", "width:80px;padding:0;border:0");
        assert_eq!(width(&doc), 80.);
    }

    #[test]
    fn textarea_grid_sizes_are_independent_of_text_and_respect_css() {
        let mut doc = dom::Document::new();
        let block = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, block, "style", "width:400px;height:200px");
        let control = doc.append_element(block, "textarea");
        let size = |doc: &dom::Document| {
            let styles = style::cascade(doc, &[]);
            let tree = layout_document(doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let rect = find_box(&tree, &|b| b.node == Some(control))
                .unwrap()
                .dimensions
                .border_box();
            (rect.width, rect.height)
        };
        // Stub measures a digit at 6px here. Include the UA padding and borders.
        set_attr(
            &mut doc,
            control,
            "style",
            "font-size:10px;line-height:20px",
        );
        assert_eq!(size(&doc), (126., 44.));
        set_attr(&mut doc, control, "rows", "8");
        set_attr(&mut doc, control, "cols", "60");
        assert_eq!(size(&doc), (366., 164.));
        set_attr(&mut doc, control, "cols", "10");
        set_attr(&mut doc, control, "rows", "3");
        set_attr(
            &mut doc,
            control,
            "placeholder",
            "A long hint that wraps across many lines inside a narrow editor",
        );
        assert_eq!(size(&doc), (66., 64.));
        set_attr(
            &mut doc,
            control,
            "style",
            "box-sizing:border-box;width:50%;height:25%",
        );
        assert_eq!(size(&doc), (200., 50.));
        set_attr(
            &mut doc,
            control,
            "style",
            "display:block;font-size:10px;line-height:20px;width:100px",
        );
        assert_eq!(size(&doc), (106., 64.));
    }

    #[test]
    fn textarea_invalid_dimensions_fall_back_without_allocating_rows() {
        let mut doc = dom::Document::new();
        let control = doc.append_element(doc.root(), "textarea");
        set_attr(
            &mut doc,
            control,
            "style",
            "font-size:10px;line-height:20px",
        );
        for value in ["0", "-1", "", "bad", "99999999999999999999"] {
            set_attr(&mut doc, control, "rows", value);
            set_attr(&mut doc, control, "cols", value);
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let field = find_box(&tree, &|b| b.node == Some(control)).unwrap();
            assert_eq!(field.dimensions.content.width, 120.);
            assert_eq!(field.dimensions.content.height, 40.);
        }
    }

    /// Build a `<select>` with the given options. Each option is `(value_attr, text, selected)`;
    /// `value_attr = None` means no `value` attribute. Returns `(doc, select_id, body)`.
    fn build_select(
        options: &[(Option<&str>, &str, bool)],
        select_value: Option<&str>,
    ) -> (dom::Document, dom::NodeId, dom::NodeId) {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let select = doc.append_element(body, "select");
        if let Some(v) = select_value {
            set_attr(&mut doc, select, "value", v);
        }
        for &(val, text, selected) in options {
            let opt = doc.append_element(select, "option");
            if let Some(v) = val {
                set_attr(&mut doc, opt, "value", v);
            }
            if selected {
                set_attr(&mut doc, opt, "selected", "");
            }
            doc.append_child(opt, dom::NodeData::Text(text.to_string()));
        }
        (doc, select, body)
    }

    fn layout_select(doc: &dom::Document, select: dom::NodeId, body: dom::NodeId) -> LayoutBox {
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            select,
            style::ComputedStyle {
                display: style::Display::InlineBlock,
                ..Default::default()
            },
        );
        // Style the options + their text so they would lay out if (wrongly) recursed into.
        for &child in &doc.get(select).children {
            styles.insert(child, style::ComputedStyle::default());
        }
        layout_document(doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None)
    }

    #[test]
    fn wrapping_inline_flex_fits_the_available_line_and_wraps_nested_links() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, parent, "style", "width:150px");
        let row = doc.append_element(parent, "div");
        let inner = doc.append_element(row, "p");
        for node in [row, inner] {
            set_attr(
                &mut doc,
                node,
                "style",
                "display:inline-flex;flex-wrap:wrap;margin:0",
            );
        }
        let links = ["A", "B", "C", "D"].map(|text| {
            let link = doc.append_element(inner, "a");
            set_attr(&mut doc, link, "style", "min-width:50px;margin:0 5px");
            doc.append_child(link, dom::NodeData::Text(text.into()));
            link
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, row).width, 150.);
        assert!(rect_of(&tree, links[3]).y > rect_of(&tree, links[0]).y);
    }

    #[test]
    fn select_intrinsic_width_is_stable_across_selection_changes() {
        let (mut doc, select, _) = build_select(&[(None, "A", true)], None);
        let group = doc.append_element(select, "optgroup");
        let option = doc.append_element(group, "option");
        set_attr(&mut doc, option, "label", "A much wider option");
        let width = |doc: &dom::Document| {
            let styles = style::cascade(doc, &[]);
            let root = layout_document(doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let dropdown = find_box(&root, &|b| b.node == Some(select)).unwrap();
            let indicator = dropdown.children.last().unwrap().dimensions.content;
            let control = dropdown.dimensions.content;
            assert!(
                (indicator.x + indicator.width - control.x - control.width).abs() < 0.01,
                "{indicator:?} {control:?}"
            );
            control.width
        };
        let initial = width(&doc);
        assert!(initial > 100., "{initial}");
        doc.choose_option(select, Some(option));
        assert_eq!(width(&doc), initial);
        set_attr(
            &mut doc,
            select,
            "style",
            "width:60px;box-sizing:content-box",
        );
        assert_eq!(width(&doc), 60.);
    }

    #[test]
    fn select_renders_selected_option_as_dropdown() {
        // Three options, the 2nd is `selected`.
        let (doc, select, body) = build_select(
            &[
                (None, "First", false),
                (None, "Second", true),
                (None, "Third", false),
            ],
            None,
        );
        let root_box = layout_select(&doc, select, body);
        let sbox = find_box(&root_box, &|x| x.node == Some(select)).unwrap();
        // Shows the selected label and the dropdown arrow.
        assert!(has_text(sbox, "Second"), "expected selected option label");
        assert!(has_text(sbox, "\u{25BE}"), "expected dropdown arrow ▾");
        // Does NOT show the other options.
        assert!(!has_text(sbox, "First"), "unselected option leaked");
        assert!(!has_text(sbox, "Third"), "unselected option leaked");
    }

    #[test]
    fn select_value_attr_selects_matching_option() {
        // No `selected`; `value` attr matches the 3rd option's value.
        let (doc, select, body) = build_select(
            &[
                (Some("a"), "Apple", false),
                (Some("b"), "Banana", false),
                (Some("c"), "Cherry", false),
            ],
            Some("c"),
        );
        let root_box = layout_select(&doc, select, body);
        let sbox = find_box(&root_box, &|x| x.node == Some(select)).unwrap();
        assert!(
            has_text(sbox, "Cherry"),
            "value=c should select the Cherry option"
        );
        assert!(!has_text(sbox, "Apple"));
        assert!(!has_text(sbox, "Banana"));
    }

    #[test]
    fn select_defaults_to_first_option() {
        // No `selected`, no `value` → first option shows.
        let (doc, select, body) = build_select(
            &[
                (None, "One", false),
                (None, "Two", false),
                (None, "Three", false),
            ],
            None,
        );
        let root_box = layout_select(&doc, select, body);
        let sbox = find_box(&root_box, &|x| x.node == Some(select)).unwrap();
        assert!(has_text(sbox, "One"), "first option should show by default");
        assert!(!has_text(sbox, "Two"));
        assert!(!has_text(sbox, "Three"));
    }

    #[test]
    fn select_options_are_not_separate_inline_boxes() {
        // The <option> DOM subtree must be suppressed: no Text box should carry an option node id,
        // and the unselected options' text must not appear anywhere in the layout tree.
        let (doc, select, body) = build_select(
            &[
                (None, "Alpha", true),
                (None, "Beta", false),
                (None, "Gamma", false),
            ],
            None,
        );
        let option_ids: Vec<dom::NodeId> = doc.get(select).children.clone();
        let root_box = layout_select(&doc, select, body);
        // No box anywhere is owned by an <option> element/text node.
        for opt in option_ids {
            assert!(
                find_box(&root_box, &|x| x.node == Some(opt)).is_none(),
                "an <option> produced its own box (should be suppressed)"
            );
        }
        assert!(
            !has_text(&root_box, "Beta"),
            "unselected option text leaked into layout"
        );
        assert!(
            !has_text(&root_box, "Gamma"),
            "unselected option text leaked into layout"
        );
    }

    #[test]
    fn floated_submit_shrink_wraps_its_label() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let input = doc.append_element(parent, "input");
        set_attr(&mut doc, input, "type", "submit");
        set_attr(&mut doc, input, "value", "Create My Site");
        set_attr(
            &mut doc,
            input,
            "style",
            "float:right;box-sizing:border-box;padding:10px 25px;border:1px solid;font-size:15px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 200., 600., &Stub, &HashMap::new(), None);
        let rect = rect_of(&tree, input);
        assert!(rect.width > 120. && rect.width <= 200., "{rect:?}");
        assert!(rect.height < 50., "{rect:?}");
        assert!((rect.x + rect.width - 200.).abs() < 0.01);
    }

    #[test]
    fn styled_input_fragments_do_not_reapply_control_dimensions() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let input = doc.append_element(body, "input");
        set_attr(&mut doc, input, "value", "Web browser");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(input, inline_block(300.0, 44.0));
        let focused = layout_document(
            &doc,
            &styles,
            800.0,
            600.0,
            &Stub,
            &HashMap::new(),
            Some(input),
        );
        let blurred = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let caret = find_box(&focused, &|b| matches!(b.content, BoxContent::Caret)).unwrap();
        assert_eq!(caret.dimensions.content.width, 1.0);
        assert_eq!(caret.dimensions.margin_box().width, 0.0);
        let focused_rect = node_rects(&focused, &doc, &styles)[&input.0];
        assert_eq!(focused_rect, node_rects(&blurred, &doc, &styles)[&input.0]);
        assert_eq!(focused_rect.width, 300.0);
        assert_eq!(focused_rect.height, 44.0);
        for text in collect_text_boxes(&focused) {
            assert!(text.dimensions.content.width < 150.0);
            assert!(
                text.dimensions.content.y + text.dimensions.content.height
                    <= focused_rect.y + focused_rect.height
            );
        }
    }

    #[test]
    fn focused_text_input_shows_caret() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let input = doc.append_element(body, "input");
        set_attr(&mut doc, input, "type", "text");
        set_attr(&mut doc, input, "value", "hi");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(input, style::ComputedStyle::default());

        // Focused: the value text is "hi" (no pipe glyph) plus a separate caret bar box. The caret
        // is laid out as a sibling of the value run (both owned by the input), so search the tree.
        let root_box = layout_document(
            &doc,
            &styles,
            800.0,
            600.0,
            &Stub,
            &HashMap::new(),
            Some(input),
        );
        assert!(
            has_text(&root_box, "hi"),
            "focused input should still show its value"
        );
        assert!(
            !has_text(&root_box, "|"),
            "caret must be a bar, not a pipe glyph"
        );
        let caret = find_box(&root_box, &|x| matches!(x.content, BoxContent::Caret))
            .expect("focused input should have a caret bar box");
        assert_eq!(
            caret.node,
            Some(input),
            "caret belongs to the focused input"
        );
        assert!(
            caret.dimensions.content.width > 0.0 && caret.dimensions.content.height > 0.0,
            "caret bar has nonzero size"
        );

        // Not focused: no caret box, no pipe.
        let root_box2 = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        assert!(
            has_text(&root_box2, "hi"),
            "unfocused input still shows its value"
        );
        assert!(
            !has_text(&root_box2, "|"),
            "unfocused input must not show a caret"
        );
        assert_eq!(
            count_boxes(&root_box2, &|x| matches!(x.content, BoxContent::Caret)),
            0,
            "unfocused input must not have a caret bar box"
        );
    }

    #[test]
    fn password_caret_maps_utf16_offsets_to_masked_characters() {
        let mut doc = dom::Document::new();
        let input = doc.append_element(doc.root(), "input");
        set_attr(&mut doc, input, "type", "password");
        set_attr(&mut doc, input, "value", "a😀b");
        let styles = HashMap::from([(input, style::ComputedStyle::default())]);
        let mut root = layout_document(
            &doc,
            &styles,
            400.0,
            100.0,
            &Stub,
            &HashMap::new(),
            Some(input),
        );
        let caret_x = |tree: &LayoutBox| {
            find_box(tree, &|b| matches!(b.content, BoxContent::Caret))
                .unwrap()
                .dimensions
                .content
                .x
        };
        let end = caret_x(&root);
        position_control_caret(&mut root, &doc, input, 0, &Stub);
        let start = caret_x(&root);
        // Three UTF-16 units represent the first two of the three bullets.
        position_control_caret(&mut root, &doc, input, 3, &Stub);
        assert!(end > start);
        assert!((caret_x(&root) - start - (end - start) * 2.0 / 3.0).abs() < 0.01);
        assert!(has_text(&root, "•••"));
    }

    #[test]
    fn empty_focused_input_shows_caret_and_placeholder() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let input = doc.append_element(body, "input");
        set_attr(&mut doc, input, "type", "text");
        set_attr(&mut doc, input, "placeholder", "Search");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(input, style::ComputedStyle::default());

        // Focused and empty controls paint both the insertion point and the hint.
        let root_box = layout_document(
            &doc,
            &styles,
            800.0,
            600.0,
            &Stub,
            &HashMap::new(),
            Some(input),
        );
        assert!(
            count_boxes(&root_box, &|x| matches!(x.content, BoxContent::Caret)) >= 1,
            "empty focused input should show a caret bar"
        );
        assert!(
            has_text(&root_box, "Search"),
            "placeholder remains visible until a value is entered"
        );

        // Unfocused + empty: the placeholder shows and there's no caret.
        let root_box2 = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let ibox2 = find_box(&root_box2, &|x| x.node == Some(input)).unwrap();
        assert!(
            has_text(ibox2, "Search"),
            "unfocused empty input keeps its placeholder"
        );
        assert_eq!(
            count_boxes(ibox2, &|x| matches!(x.content, BoxContent::Caret)),
            0,
            "unfocused input has no caret"
        );
    }

    // ----- generated content (::before / ::after) -----

    /// A pseudo computed style carrying a content string (inline by default).
    fn pseudo_style(content: &str) -> style::ComputedStyle {
        style::ComputedStyle {
            content: Some(content.to_string()),
            ..Default::default()
        }
    }

    /// The first child of the box for `node` whose text equals `s` and its index among children.
    fn child_text_at(b: &LayoutBox) -> Vec<&str> {
        b.children
            .iter()
            .filter_map(|c| match &c.content {
                BoxContent::Text(t) => Some(t.as_str()),
                _ => c.children.first().and_then(|cc| match &cc.content {
                    BoxContent::Text(t) => Some(t.as_str()),
                    _ => None,
                }),
            })
            .collect()
    }

    #[test]
    fn generated_inline_block_uses_its_own_ch_for_negative_margins() {
        let mut doc = dom::Document::new();
        let div = doc.append_element(doc.root(), "div");
        doc.append_child(div, dom::NodeData::Text("next".into()));
        let mut cs = block_style(true);
        let mut before = pseudo_style("abc");
        before.font_size = 20.;
        before.display = style::Display::InlineBlock;
        before.margin_ch[3] = -3.;
        cs.before = Some(Box::new(before));
        let styles = HashMap::from([(div, cs)]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        assert_eq!(runs[0].dimensions.content.x, -36.);
        assert_eq!(runs[1].dimensions.content.x, 0.);
    }

    #[test]
    fn bidi_overrides_span_generated_content_and_source_text() {
        for (before, text, expected) in [
            ("\u{202e}", "txeT relliF", "Filler Text"),
            ("\u{202e}", ".(d c) b a", "a b (c d)."),
            ("", "x \u{202e} x \u{202c} x", "x  xx"),
            ("\u{202e}d c ", "\u{202d}ab\u{202c}", "ab c d"),
        ] {
            let mut doc = dom::Document::new();
            let div = doc.append_element(doc.root(), "div");
            doc.append_child(div, dom::NodeData::Text(text.into()));
            let mut cs = block_style(true);
            cs.before = Some(Box::new(pseudo_style(before)));
            let styles = HashMap::from([(div, cs)]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let runs = collect_text_boxes(&tree);
            let actual = runs
                .iter()
                .filter_map(|b| match &b.content {
                    BoxContent::Text(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(" ");
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn css_bidi_embedding_keeps_latin_runs_in_logical_order() {
        let mut doc = dom::Document::new();
        let div = doc.append_element(doc.root(), "div");
        doc.append_child(div, dom::NodeData::Text("IJ K ".into()));
        let span = doc.append_element(div, "span");
        doc.append_child(span, dom::NodeData::Text("DEF GH".into()));
        doc.append_child(div, dom::NodeData::Text(" AB C".into()));
        let mut block = block_style(true);
        block.direction = style::Direction::Rtl;
        let mut inline = block_style(false);
        inline.direction = style::Direction::Rtl;
        inline
            .extra_properties
            .insert("unicode-bidi".into(), "embed".into());
        let styles = HashMap::from([(div, block), (span, inline)]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let runs = collect_text_boxes(&tree);
        let actual = runs.iter().map(|b| tb_text(b)).collect::<Vec<_>>();
        assert_eq!(actual, ["AB C", "DEF GH", "IJ K"]);
    }

    #[test]
    fn percentage_indent_uses_the_line_container_and_logical_start() {
        let mut doc = dom::Document::new();
        let div = doc.append_element(doc.root(), "div");
        let text = doc.append_child(div, dom::NodeData::Text("X".into()));
        for rtl in [false, true] {
            let mut cs = block_style(true);
            cs.width = Some(200.);
            cs.text_indent = style::InsetValue::Percent(10.);
            if rtl {
                cs.direction = style::Direction::Rtl;
                cs.text_align = style::TextAlign::Start;
            }
            let styles = HashMap::from([(div, cs)]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let rect = find_box(&tree, &|b| b.node == Some(text))
                .unwrap()
                .dimensions
                .content;
            let gap = if rtl {
                200. - rect.x - rect.width
            } else {
                rect.x
            };
            assert!((gap - 20.).abs() < 0.001, "{gap}");
        }
    }

    #[test]
    fn justification_expands_soft_wraps_but_preserves_the_final_line() {
        let mut doc = dom::Document::new();
        let div = doc.append_element(doc.root(), "div");
        doc.append_child(div, dom::NodeData::Text("aa bb cc dd".into()));
        let mut cs = block_style(true);
        cs.width = Some(40.);
        cs.font_size = 10.;
        cs.extra_properties
            .insert("text-align".into(), "justify".into());
        let styles = HashMap::from([(div, cs)]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let runs = collect_text_boxes(&tree);
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[1].dimensions.content.x, 28.);
        assert_eq!(tb_text(runs[2]), "cc dd");
    }

    #[test]
    fn an_indent_is_not_part_of_a_float_only_intrinsic_width() {
        let mut doc = dom::Document::new();
        let div = doc.append_element(doc.root(), "div");
        let left = doc.append_element(div, "i");
        let right = doc.append_element(div, "i");
        let mut cs = block_style(true);
        cs.text_indent = style::InsetValue::Length(20.);
        let styles = HashMap::from([
            (div, cs),
            (left, floated(50., 10., style::Float::Left)),
            (right, floated(30., 10., style::Float::Right)),
        ]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let b = find_box(&tree, &|b| b.node == Some(div)).unwrap();
        assert_eq!(intrinsic_width(b, &styles, &Stub), 80.);
    }

    #[test]
    fn relative_pseudos_sharing_a_node_keep_independent_offsets() {
        let mut doc = dom::Document::new();
        let div = doc.append_element(doc.root(), "div");
        doc.append_child(div, dom::NodeData::Text("middle".into()));
        let relative = |text: &str, top| {
            let mut ps = pseudo_style(text);
            ps.position = style::Position::Relative;
            ps.top = Some(top);
            Box::new(ps)
        };
        let mut cs = block_style(true);
        cs.before = Some(relative("before", -5.));
        cs.after = Some(relative("after", 10.));
        let styles = HashMap::from([(div, cs)]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let runs = collect_text_boxes(&tree);
        assert_eq!(
            runs[0].dimensions.content.y,
            runs[1].dimensions.content.y - 5.
        );
        assert_eq!(
            runs[2].dimensions.content.y,
            runs[1].dimensions.content.y + 10.
        );
    }

    #[test]
    fn generated_text_keeps_inline_paint_order_when_its_border_overlaps_a_block() {
        let mut doc = dom::Document::new();
        let element = doc.append_element(doc.root(), "div");
        let mut before = pseudo_style("first");
        before.border = style::Edges::all(2.);
        let mut after = pseudo_style("second");
        after.display = style::Display::Block;
        after.display_block = true;
        let mut block = block_style(true);
        block.display = style::Display::Block;
        block.before = Some(Box::new(before));
        block.after = Some(Box::new(after));
        let styles = HashMap::from([(element, block)]);
        let tree = layout_document(&doc, &styles, 300., 200., &Stub, &HashMap::new(), None);
        let runs = collect_text_box_list(&tree);
        assert_eq!(
            runs.iter().map(|b| tb_text(b)).collect::<Vec<_>>(),
            ["first", "second"]
        );
    }

    #[test]
    fn before_text_precedes_real_text() {
        // <div class=x>hi</div> with ::before content "→".
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let div = doc.append_element(body, "div");
        doc.append_child(div, dom::NodeData::Text("hi".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            div,
            style::ComputedStyle {
                display_block: true,
                before: Some(Box::new(pseudo_style("→"))),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let dbox = find_box(&root_box, &|x| x.node == Some(div)).unwrap();
        // The ::before "→" text must appear before "hi" in document order.
        let texts = collect_text_boxes(dbox)
            .iter()
            .filter_map(|b| match &b.content {
                BoxContent::Text(t) => Some(t.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(texts, vec!["→".to_string(), "hi".to_string()]);
    }

    #[test]
    fn after_text_follows_real_text() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let div = doc.append_element(body, "div");
        doc.append_child(div, dom::NodeData::Text("hi".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            div,
            style::ComputedStyle {
                display_block: true,
                after: Some(Box::new(pseudo_style("world"))),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let dbox = find_box(&root_box, &|x| x.node == Some(div)).unwrap();
        let texts = collect_text_boxes(dbox)
            .iter()
            .filter_map(|b| match &b.content {
                BoxContent::Text(t) => Some(t.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        // "hi" and "world" are separate inline words on the same line; ::after comes last.
        assert!(texts.iter().any(|t| t.contains("hi")));
        let joined = texts.join(" ");
        let hi_pos = joined.find("hi").unwrap();
        let world_pos = joined.find("world").unwrap();
        assert!(
            hi_pos < world_pos,
            "::after text must follow the element's own text"
        );
    }

    #[test]
    fn empty_content_emits_no_text_box() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let div = doc.append_element(body, "div");
        doc.append_child(div, dom::NodeData::Text("hi".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            div,
            style::ComputedStyle {
                display_block: true,
                after: Some(Box::new(pseudo_style(""))),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let dbox = find_box(&root_box, &|x| x.node == Some(div)).unwrap();
        let texts: Vec<_> = collect_text_boxes(dbox)
            .iter()
            .filter_map(|b| match &b.content {
                BoxContent::Text(t) => Some(t.clone()),
                _ => None,
            })
            .collect();
        // Only the real "hi" text — the empty ::after contributes a box but no text child.
        assert_eq!(texts, vec!["hi".to_string()]);
        let _ = child_text_at(dbox);
    }

    #[test]
    fn inline_pseudo_text_carries_its_own_color() {
        // An inline ::before is flattened into text runs; the run carries the pseudo's color.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let div = doc.append_element(body, "div");

        let mut pseudo = pseudo_style("x");
        pseudo.color = (255, 0, 0);

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            div,
            style::ComputedStyle {
                display_block: true,
                color: (0, 0, 255),
                before: Some(Box::new(pseudo)),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let dbox = find_box(&root_box, &|x| x.node == Some(div)).unwrap();
        let tb = collect_text_boxes(dbox)
            .into_iter()
            .find(|b| matches!(&b.content, BoxContent::Text(t) if t == "x"))
            .expect("::before text box");
        assert_eq!(tb.style.color, (255, 0, 0)); // pseudo red, distinct from element blue
    }

    #[test]
    fn carousel_slide_uses_generated_padding_and_centers_oversized_image() {
        let mut doc = dom::Document::new();
        let track = doc.append_element(doc.root(), "div");
        let slide = doc.append_element(track, "div");
        let image = doc.append_element(slide, "img");
        set_attr(&mut doc, track, "style", "width:1600px");
        set_attr(
            &mut doc,
            slide,
            "style",
            "width:320px;height:100%;min-height:1px;float:left;position:relative;overflow:hidden",
        );
        set_attr(
            &mut doc,
            image,
            "style",
            "display:block;position:absolute;inset:0;margin:auto;max-width:100%;height:auto",
        );
        let mut styles = style::cascade(&doc, &[]);
        let mut before = pseudo_style("");
        before.display = style::Display::Block;
        before.width_pct = Some(1.);
        before.padding_pct.top = 0.5625;
        styles.get_mut(&slide).unwrap().before = Some(Box::new(before));
        let tree = layout_document(
            &doc,
            &styles,
            800.,
            600.,
            &Stub,
            &HashMap::from([(image, (640., 480.))]),
            None,
        );
        let r = rect_of(&tree, image);
        let b = rect_of(&tree, slide);
        assert_eq!(
            (b.height, r.width, r.height, r.y - b.y),
            (180., 320., 240., -30.)
        );
    }

    #[test]
    fn carousel_inline_block_logo_respects_max_height() {
        let mut doc = dom::Document::new();
        let parent = doc.append_element(doc.root(), "div");
        let image = doc.append_element(parent, "img");
        set_attr(&mut doc, parent, "style", "width:125px;text-align:center");
        set_attr(
            &mut doc,
            image,
            "style",
            "display:inline-block;width:auto;max-height:36px",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(
            &doc,
            &styles,
            800.,
            600.,
            &Stub,
            &HashMap::from([(image, (600., 180.))]),
            None,
        );
        let r = rect_of(&tree, image);
        assert_eq!((r.width, r.height), (120., 36.));
    }

    #[test]
    fn empty_generated_flex_item_retains_its_size_and_alignment() {
        let mut doc = dom::Document::new();
        let button = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            button,
            "style",
            "display:flex;width:32px;height:32px;align-items:center;justify-content:center",
        );
        let mut styles = style::cascade(&doc, &[]);
        let mut before = pseudo_style("");
        before.display = style::Display::Block;
        before.width = Some(24.);
        before.height = Some(2.);
        styles.get_mut(&button).unwrap().before = Some(Box::new(before));
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let pseudo = find_box(&tree, &|b| b.generated_pseudo.is_some()).unwrap();
        let r = pseudo.dimensions.content;
        assert_eq!((r.x, r.y, r.width, r.height), (4., 15., 24., 2.));
        assert!(pseudo.node.is_none());
    }

    #[test]
    fn generated_table_clears_floats_at_end_of_block() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        let item = doc.append_element(row, "div");
        let mut after = pseudo_style("");
        after.display = style::Display::Table;
        after.clear = style::Clear::Both;
        let mut wrapper = block_style(true);
        wrapper.after = Some(Box::new(after));
        let styles = HashMap::from([
            (row, wrapper),
            (item, floated(80., 40., style::Float::Left)),
        ]);
        let tree = layout_document(&doc, &styles, 400., 300., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, row).height, 40.);
    }

    #[test]
    fn block_pseudo_box_carries_background() {
        // A `display: block` ::before keeps its own box (not flattened), so its background applies.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let div = doc.append_element(body, "div");

        let mut pseudo = pseudo_style("x");
        pseudo.display = style::Display::Block;
        pseudo.display_block = true;
        pseudo.background_color = Some((0, 255, 0));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            div,
            style::ComputedStyle {
                display_block: true,
                before: Some(Box::new(pseudo)),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let dbox = find_box(&root_box, &|x| x.node == Some(div)).unwrap();
        let pseudo_box = dbox
            .children
            .iter()
            .find(|c| c.node.is_none() && matches!(c.content, BoxContent::Block))
            .expect("anonymous ::before block box");
        assert_eq!(pseudo_box.style.background_color, Some((0, 255, 0)));
    }

    // ------------------------------------------------------------------------------------------
    // Table layout
    // ------------------------------------------------------------------------------------------

    /// A computed style with a given `display` value (everything else default).
    fn disp(d: style::Display) -> style::ComputedStyle {
        style::ComputedStyle {
            display: d,
            ..Default::default()
        }
    }

    /// Build a `tr`-of-cells row under `parent`, returning the cell node ids. `cell_tag` is `td`/`th`.
    /// Each cell gets a single text node. `styles` is populated with table-* display values.
    fn build_row(
        doc: &mut dom::Document,
        styles: &mut HashMap<dom::NodeId, style::ComputedStyle>,
        parent: dom::NodeId,
        cell_tag: &str,
        texts: &[&str],
    ) -> Vec<dom::NodeId> {
        let tr = doc.append_element(parent, "tr");
        styles.insert(tr, disp(style::Display::TableRow));
        let mut cells = Vec::new();
        for t in texts {
            let cell = doc.append_element(tr, cell_tag);
            let mut cs = disp(style::Display::TableCell);
            if cell_tag == "th" {
                cs.font_weight = 700.;
                cs.text_align = style::TextAlign::Center;
            }
            styles.insert(cell, cs);
            doc.append_child(cell, dom::NodeData::Text((*t).into()));
            cells.push(cell);
        }
        cells
    }

    #[test]
    fn inline_table_keeps_columns_and_stays_on_the_text_line() {
        let mut doc = dom::Document::new();
        let root = doc.append_element(doc.root(), "div");
        let prefix = doc.append_child(root, dom::NodeData::Text("before ".into()));
        let table = doc.append_element(root, "span");
        set_attr(
            &mut doc,
            table,
            "style",
            "display:inline-table;height:1px;border-spacing:0",
        );
        let row = doc.append_element(table, "span");
        set_attr(&mut doc, row, "style", "display:table-row");
        let [left, right] = ["left", "right"].map(|word| {
            let cell = doc.append_element(row, "span");
            set_attr(&mut doc, cell, "style", "display:table-cell");
            doc.append_child(cell, dom::NodeData::Text(word.into()));
            cell
        });
        let suffix = doc.append_child(root, dom::NodeData::Text(" after".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let [before, a, b, after] = [prefix, left, right, suffix].map(|id| rect_of(&tree, id));
        assert_eq!(a.y, b.y);
        assert!(a.x >= before.x + before.width);
        assert!(b.x >= a.x + a.width);
        assert!(after.x >= b.x + b.width);
        assert_eq!(before.y, after.y);
        assert!(rect_of(&tree, table).height >= a.height);
    }

    #[test]
    fn implicit_rows_and_cells_preserve_content_in_row_groups() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "table");
        let group = doc.append_element(table, "tbody");
        let a = doc.append_element(group, "td");
        doc.append_child(a, dom::NodeData::Text("first".into()));
        let b = doc.append_element(group, "td");
        doc.append_child(b, dom::NodeData::Text("second".into()));
        let row = doc.append_element(group, "tr");
        let text = doc.append_child(row, dom::NodeData::Text("third".into()));
        let d = doc.append_element(row, "td");
        doc.append_child(d, dom::NodeData::Text("fourth".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let [a, b, c, d] = [a, b, text, d].map(|id| rect_of(&tree, id));
        assert_eq!(a.y, b.y);
        assert!(b.x > a.x);
        assert!(c.y > a.y);
        assert_eq!(d.x, b.x);
    }

    #[test]
    fn shrink_to_fit_wrapper_reserves_all_table_columns_and_spacing() {
        let mut doc = dom::Document::new();
        let wrapper = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, wrapper, "style", "position:absolute;left:0");
        let table = doc.append_element(wrapper, "table");
        set_attr(&mut doc, table, "style", "border-spacing:4px");
        for widths in [[80, 20], [20, 100]] {
            let group = doc.append_element(table, "tbody");
            let row = doc.append_element(group, "tr");
            for width in widths {
                let cell = doc.append_element(row, "td");
                set_attr(
                    &mut doc,
                    cell,
                    "style",
                    &format!("width:{width}px;padding:0"),
                );
            }
        }
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&tree, wrapper).width, 192.);
        assert_eq!(rect_of(&tree, table).width, 192.);
    }

    #[test]
    fn positioned_css_tables_keep_columns_and_minimum_row_height() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "div");
        let mut cells = Vec::new();
        for row_tag in ["main", "footer"] {
            let row = doc.append_element(table, row_tag);
            set_attr(&mut doc, row, "style", "display:table-row");
            for tag in ["nav", "article"] {
                let cell = doc.append_element(row, tag);
                set_attr(&mut doc, cell, "style", "display:table-cell");
                doc.append_child(cell, dom::NodeData::Text(tag.into()));
                cells.push(cell);
            }
        }
        for position in ["absolute", "fixed"] {
            set_attr(
                &mut doc,
                table,
                "style",
                &format!(
                    "display:table;position:{position};left:10px;bottom:20px;width:200px;height:5px"
                ),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let bounds = rect_of(&tree, table);
            let [a, b, c, d] = [0, 1, 2, 3].map(|i| rect_of(&tree, cells[i]));
            assert_eq!(bounds.x, 10.);
            assert_eq!(bounds.y + bounds.height, 580.);
            assert!(bounds.height > 5.);
            assert_eq!(a.y, b.y);
            assert!(b.x >= a.x + a.width);
            assert_eq!(a.x, c.x);
            assert_eq!(b.x, d.x);
            assert!(c.y >= a.y + a.height);
        }
    }

    #[test]
    fn css_table_wraps_stray_flex_children_and_direct_cells() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            table,
            "style",
            "display:table;width:400px;border-spacing:0",
        );
        let hero = doc.append_element(table, "div");
        set_attr(&mut doc, hero, "style", "display:flex;height:80px");
        let logo = doc.append_element(hero, "div");
        set_attr(&mut doc, logo, "style", "width:50px;height:50px");
        let text = doc.append_element(table, "div");
        set_attr(&mut doc, text, "style", "height:20px");
        let side = doc.append_element(table, "div");
        set_attr(&mut doc, side, "style", "display:table-cell;width:100px");
        let row = doc.append_element(table, "div");
        set_attr(&mut doc, row, "style", "display:table-row");
        let cell = doc.append_element(row, "div");
        set_attr(&mut doc, cell, "style", "display:table-cell;height:30px");
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&root, logo).width, 50.);
        assert_eq!(rect_of(&root, text).y, 80.);
        assert!(rect_of(&root, side).x >= 50.);
        assert_eq!(rect_of(&root, cell).y, 100.);
    }

    #[test]
    fn table_3x3_columns_align_rows_share_y() {
        // A 3x3 table: cells in the same column share x + width; cells in the same row share y.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let table = doc.append_element(body, "table");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(table, disp(style::Display::Table));

        let mut rows: Vec<Vec<dom::NodeId>> = vec![build_row(
            &mut doc,
            &mut styles,
            table,
            "td",
            &["aa", "bbbb", "c"],
        )];
        rows.push(build_row(
            &mut doc,
            &mut styles,
            table,
            "td",
            &["dddddd", "e", "ff"],
        ));
        rows.push(build_row(
            &mut doc,
            &mut styles,
            table,
            "td",
            &["g", "hh", "iii"],
        ));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);

        let cell_rect = |n: dom::NodeId| {
            find_box(&root_box, &|x| {
                x.node == Some(n) && matches!(x.content, BoxContent::Block)
            })
            .unwrap()
            .dimensions
            .border_box()
        };

        // Columns: x + width match down each column.
        for col in 0..3 {
            let r0 = cell_rect(rows[0][col]);
            for row in 1..3 {
                let r = cell_rect(rows[row][col]);
                assert!(
                    (r.x - r0.x).abs() < 0.01,
                    "col {col} x mismatch: {} vs {}",
                    r.x,
                    r0.x
                );
                assert!(
                    (r.width - r0.width).abs() < 0.01,
                    "col {col} width mismatch"
                );
            }
        }
        // Rows: y matches across each row.
        for row in 0..3 {
            let r0 = cell_rect(rows[row][0]);
            for col in 1..3 {
                let r = cell_rect(rows[row][col]);
                assert!(
                    (r.y - r0.y).abs() < 0.01,
                    "row {row} y mismatch: {} vs {}",
                    r.y,
                    r0.y
                );
            }
        }
        // Column 0's width is driven by its widest cell ("dddddd").
        let c00 = cell_rect(rows[0][0]);
        let c01 = cell_rect(rows[0][1]);
        assert!(c00.x < c01.x, "column 0 sits left of column 1");
    }

    #[test]
    fn table_cell_percentage_child_uses_the_final_row_height() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        let table = doc.append_element(body, "table");
        let mut styles = HashMap::new();
        styles.insert(body, disp(style::Display::Block));
        styles.insert(table, disp(style::Display::Table));
        let cells = build_row(&mut doc, &mut styles, table, "td", &["", ""]);
        styles.get_mut(&cells[0]).unwrap().height = Some(80.);
        let child = doc.append_element(cells[1], "div");
        let mut block = disp(style::Display::Block);
        block.height_pct = Some(0.5);
        styles.insert(child, block);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&root, child).height, 40.);
    }

    #[test]
    fn nested_table_preserves_rows_through_cell_measurement() {
        for parent_display in [
            style::Display::Block,
            style::Display::Flex,
            style::Display::Grid,
        ] {
            let mut doc = dom::Document::new();
            let root = doc.root();
            let body = doc.append_element(root, "body");
            let outer = doc.append_element(body, "table");
            let mut styles = HashMap::new();
            styles.insert(body, disp(parent_display));
            styles.insert(outer, disp(style::Display::Table));
            let header = build_row(&mut doc, &mut styles, outer, "td", &["Header"]);
            let outer_cells = build_row(&mut doc, &mut styles, outer, "td", &[""]);
            let inner = doc.append_element(outer_cells[0], "table");
            styles.insert(inner, disp(style::Display::Table));
            let first = build_row(&mut doc, &mut styles, inner, "td", &["Story title", "link"]);
            let second = build_row(
                &mut doc,
                &mut styles,
                inner,
                "td",
                &["Story comments", "next"],
            );
            let root_box =
                layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
            let rects = node_rects(&root_box, &doc, &styles);
            for node in first.iter().chain(second.iter()).chain([&inner]) {
                let r = rects.get(&node.0).expect("nested table cell retained");
                assert!(r.width > 0.0 && r.height > 0.0, "{node:?}: {r:?}");
            }
            let top = rects[&header[0].0];
            assert!(rects[&first[0].0].y >= top.y + top.height);
            assert!(rects[&second[0].0].y > rects[&first[0].0].y);
            assert!(collect_text_boxes(&root_box).iter().any(|b| {
                matches!(&b.content, BoxContent::Text(text) if text.contains("comments"))
            }));
        }
    }

    #[test]
    fn flex_row_group_keeps_cells_in_shared_columns() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        let table = doc.append_element(body, "table");
        let group = doc.append_element(table, "tbody");
        let mut styles = HashMap::new();
        set_attr(
            &mut doc,
            table,
            "style",
            "display:flex;border-collapse:collapse",
        );
        let a = build_row(&mut doc, &mut styles, group, "td", &["Wednesday", "1"]);
        let b = build_row(&mut doc, &mut styles, group, "td", &["2", "Thursday"]);
        for &cell in a.iter().chain(&b) {
            set_attr(
                &mut doc,
                cell,
                "style",
                "width:100px;padding:0;border:1px solid",
            );
        }
        let styles = style::cascade(&doc, &[]);
        assert_eq!(styles[&group].display, style::Display::Block);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let first = rect_of(&tree, a[0]);
        let second = rect_of(&tree, a[1]);
        assert_eq!(first.y, second.y);
        assert!(second.x >= first.x + first.width);
        assert_eq!(second.x - first.x, 101.);
        assert_eq!(rect_of(&tree, b[1]).x, second.x);
        assert!(rect_of(&tree, b[0]).y > first.y);
        assert!(rect_of(&tree, group).width >= first.width + second.width);
    }

    #[test]
    fn table_thead_tbody_renders_all_cells() {
        // A table whose rows live inside <thead>/<tbody> must render every cell (regression: row
        // groups used to be inline and their rows vanished).
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let table = doc.append_element(body, "table");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(table, disp(style::Display::Table));

        let thead = doc.append_element(table, "thead");
        styles.insert(thead, disp(style::Display::TableHeaderGroup));
        let h = build_row(&mut doc, &mut styles, thead, "th", &["H1", "H2"]);

        let tbody = doc.append_element(table, "tbody");
        styles.insert(tbody, disp(style::Display::TableRowGroup));
        let r1 = build_row(&mut doc, &mut styles, tbody, "td", &["a", "b"]);
        let r2 = build_row(&mut doc, &mut styles, tbody, "td", &["c", "d"]);

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);

        for n in h.iter().chain(r1.iter()).chain(r2.iter()) {
            assert!(
                find_box(&root_box, &|x| x.node == Some(*n)).is_some(),
                "cell {n:?} should produce a box"
            );
        }
        // Header sits above the body rows.
        let hy = find_box(&root_box, &|x| x.node == Some(h[0]))
            .unwrap()
            .dimensions
            .content
            .y;
        let by = find_box(&root_box, &|x| x.node == Some(r1[0]))
            .unwrap()
            .dimensions
            .content
            .y;
        assert!(hy < by, "thead row ({hy}) above tbody row ({by})");
    }

    #[test]
    fn nested_percentage_tables_reserve_text_and_cell_padding() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "table");
        set_attr(&mut doc, table, "style", "width:100px;border-spacing:0");
        let tr = doc.append_element(table, "tr");
        let first = doc.append_element(tr, "td");
        let second = doc.append_element(tr, "td");
        doc.append_child(second, dom::NodeData::Text("another column".into()));
        let mut cell = first;
        for _ in 0..2 {
            let nested = doc.append_element(cell, "table");
            set_attr(&mut doc, nested, "style", "width:100%;border-spacing:2px");
            let row = doc.append_element(nested, "tr");
            cell = doc.append_element(row, "td");
            set_attr(&mut doc, cell, "style", "padding:10px;font-size:10px");
        }
        doc.append_child(cell, dom::NodeData::Text("Navigation".into()));
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        // 60px of text plus two sets of 20px padding and 4px spacing.
        assert!(rect_of(&root, second).x - rect_of(&root, first).x >= 108.);
    }

    #[test]
    fn table_th_is_bold_and_centered() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let table = doc.append_element(body, "table");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(table, disp(style::Display::Table));
        let h = build_row(&mut doc, &mut styles, table, "th", &["Header"]);
        // Give the cell an explicit width wider than its text so centering has room to show.
        if let Some(cs) = styles.get_mut(&h[0]) {
            cs.width = Some(200.0);
        }

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let cell = find_box(&root_box, &|x| {
            x.node == Some(h[0]) && matches!(x.content, BoxContent::Block)
        })
        .unwrap();
        // The cell's text run is bold.
        let text = find_box(cell, &|x| matches!(x.content, BoxContent::Text(_))).unwrap();
        assert!(text.style.font_weight >= 600., "th text should be bold");
        // Centered: the text run is horizontally centered within the cell content box.
        let cell_box = cell.dimensions.content;
        let tr = text.dimensions.content;
        let left_gap = tr.x - cell_box.x;
        let right_gap = (cell_box.x + cell_box.width) - (tr.x + tr.width);
        assert!(
            left_gap > 0.5,
            "expected left padding from centering, got {left_gap}"
        );
        assert!(
            (left_gap - right_gap).abs() < 1.0,
            "text not centered: L={left_gap} R={right_gap}"
        );
    }

    #[test]
    fn table_colspan_spans_two_columns() {
        // Row 1: two cells (define two columns). Row 2: one cell with colspan=2 spanning both.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let table = doc.append_element(body, "table");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(table, disp(style::Display::Table));

        let r1 = build_row(&mut doc, &mut styles, table, "td", &["aaaa", "bbbb"]);

        let tr2 = doc.append_element(table, "tr");
        styles.insert(tr2, disp(style::Display::TableRow));
        let wide = doc.append_element(tr2, "td");
        let mut wcs = disp(style::Display::TableCell);
        wcs.font_weight = 400.;
        styles.insert(wide, wcs);
        if let dom::NodeData::Element(el) = &mut doc.get_mut(wide).data {
            el.attrs.insert("colspan".into(), "2".into());
        }
        doc.append_child(wide, dom::NodeData::Text("spanning".into()));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);

        let c0 = find_box(&root_box, &|x| {
            x.node == Some(r1[0]) && matches!(x.content, BoxContent::Block)
        })
        .unwrap()
        .dimensions
        .border_box();
        let c1 = find_box(&root_box, &|x| {
            x.node == Some(r1[1]) && matches!(x.content, BoxContent::Block)
        })
        .unwrap()
        .dimensions
        .border_box();
        let span = find_box(&root_box, &|x| {
            x.node == Some(wide) && matches!(x.content, BoxContent::Block)
        })
        .unwrap()
        .dimensions
        .border_box();

        // The spanning cell's border box covers both columns: from col0.x to col1's right edge.
        assert!(
            (span.x - c0.x).abs() < 0.5,
            "spanning cell starts at col0 x"
        );
        let two_col_w = c0.width + c1.width;
        assert!(
            (span.width - two_col_w).abs() < 0.5,
            "colspan=2 width {} != {}",
            span.width,
            two_col_w
        );
    }

    #[test]
    fn table_caption_sits_above_first_row() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let table = doc.append_element(body, "table");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(table, disp(style::Display::Table));

        let caption = doc.append_element(table, "caption");
        styles.insert(caption, disp(style::Display::TableCaption));
        doc.append_child(caption, dom::NodeData::Text("My Caption".into()));

        let r1 = build_row(&mut doc, &mut styles, table, "td", &["a", "b"]);

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let cap_box = find_box(&root_box, &|x| x.node == Some(caption)).unwrap();
        let cell_box = find_box(&root_box, &|x| {
            x.node == Some(r1[0]) && matches!(x.content, BoxContent::Block)
        })
        .unwrap();
        assert!(
            cap_box.dimensions.content.y < cell_box.dimensions.content.y,
            "caption ({}) should sit above the first cell ({})",
            cap_box.dimensions.content.y,
            cell_box.dimensions.content.y
        );
    }

    #[test]
    fn table_caption_intrinsic_width_enlarges_table() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let table = doc.append_element(body, "table");
        let caption = doc.append_element(table, "caption");
        let wide = doc.append_element(caption, "span");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            table,
            style::ComputedStyle {
                display: style::Display::Table,
                width: Some(50.0),
                border: style::Edges::all(2.0),
                ..Default::default()
            },
        );
        styles.insert(caption, disp(style::Display::TableCaption));
        styles.insert(wide, inline_block(100.0, 10.0));
        build_row(&mut doc, &mut styles, table, "td", &[""]);

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let table_box = find_box(&root_box, &|x| x.node == Some(table)).unwrap();
        assert_eq!(table_box.dimensions.border_box().width, 100.0);
    }

    #[test]
    fn table_caption_side_bottom_sits_below_rows() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let table = doc.append_element(body, "table");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(table, disp(style::Display::Table));

        let r1 = build_row(&mut doc, &mut styles, table, "td", &["a", "b"]);
        let caption = doc.append_element(table, "caption");
        styles.insert(
            caption,
            style::ComputedStyle {
                display: style::Display::TableCaption,
                caption_side_bottom: true,
                ..Default::default()
            },
        );
        doc.append_child(caption, dom::NodeData::Text("Bottom".into()));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let cap_y = find_box(&root_box, &|x| x.node == Some(caption))
            .unwrap()
            .dimensions
            .content
            .y;
        let cell_y = find_box(&root_box, &|x| {
            x.node == Some(r1[0]) && matches!(x.content, BoxContent::Block)
        })
        .unwrap()
        .dimensions
        .content
        .y;
        assert!(
            cap_y > cell_y,
            "caption-side:bottom caption ({cap_y}) should sit below the first cell ({cell_y})"
        );
    }

    #[test]
    fn table_column_reserves_only_non_shrinkable_image_width() {
        for nested in [false, true] {
            for (rule, expected, margin) in [
                ("", 160., 6.),
                ("max-width:80px", 80., 6.),
                ("max-width:100%", 0., 0.),
            ] {
                let mut doc = dom::Document::new();
                let table = doc.append_element(doc.root(), "table");
                set_attr(&mut doc, table, "style", "width:240px");
                let tr = doc.append_element(table, "tr");
                let cell = doc.append_element(tr, "td");
                let cell = if nested {
                    let inner = doc.append_element(cell, "table");
                    set_attr(&mut doc, inner, "style", "width:100%");
                    let row = doc.append_element(inner, "tr");
                    doc.append_element(row, "td")
                } else {
                    cell
                };
                let link = doc.append_element(cell, "a");
                let img = doc.append_element(link, "img");
                set_attr(
                    &mut doc,
                    img,
                    "style",
                    &format!("margin-right:{margin}px;{rule}"),
                );
                let other = doc.append_element(tr, "td");
                doc.append_child(other, dom::NodeData::Text("word ".repeat(40)));
                let styles = style::cascade(&doc, &[]);
                let images = HashMap::from([(img, (160., 90.))]);
                let root = layout_document(&doc, &styles, 800., 600., &Stub, &images, None);
                let image = rect_of(&root, img);
                assert!(
                    image.x + image.width + margin <= rect_of(&root, other).x + 0.01,
                    "{rule}"
                );
                if expected > 0. {
                    assert_eq!(image.width, expected);
                } else {
                    assert!(image.width < 160.);
                }
            }
        }
    }

    #[test]
    fn nowrap_cells_measure_the_widest_forced_line() {
        for nested in [false, true] {
            let mut doc = dom::Document::new();
            let table = doc.append_element(doc.root(), "table");
            set_attr(&mut doc, table, "style", "width:30px;border-spacing:0");
            let row = doc.append_element(table, "tr");
            let cell = doc.append_element(row, "td");
            set_attr(&mut doc, cell, "nowrap", "");
            set_attr(&mut doc, cell, "style", "font-size:10px;padding:0");
            let parent = if nested {
                doc.append_element(cell, "span")
            } else {
                cell
            };
            doc.append_child(parent, dom::NodeData::Text("one two three".into()));
            doc.append_element(parent, "br");
            doc.append_child(parent, dom::NodeData::Text("four five".into()));
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&root, cell).width, 78., "nested={nested}");
        }
    }

    #[test]
    fn table_column_keeps_inline_links_and_nonbreaking_spaces_together() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "table");
        set_attr(&mut doc, table, "style", "width:20px");
        let tr = doc.append_element(table, "tr");
        let cell = doc.append_element(tr, "td");
        set_attr(&mut doc, cell, "style", "font-size:10px");
        doc.append_child(cell, dom::NodeData::Text("[".into()));
        let link = doc.append_element(cell, "a");
        doc.append_child(link, dom::NodeData::Text("view\u{a0}diff".into()));
        doc.append_child(cell, dom::NodeData::Text("]".into()));
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        assert!(rect_of(&root, cell).width >= 66.);
    }

    #[test]
    fn table_column_reserves_nowrap_heading_width() {
        for nested in [true, false] {
            let mut doc = dom::Document::new();
            let table = doc.append_element(doc.root(), "table");
            set_attr(&mut doc, table, "style", "width:80px");
            let tr = doc.append_element(table, "tr");
            let cell = doc.append_element(tr, "td");
            let heading = if nested {
                doc.append_element(cell, "div")
            } else {
                cell
            };
            set_attr(
                &mut doc,
                heading,
                "style",
                "white-space:nowrap;font-size:10px",
            );
            doc.append_child(heading, dom::NodeData::Text("one two three four".into()));
            let other = doc.append_element(tr, "td");
            doc.append_child(other, dom::NodeData::Text("another column".into()));
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert!(rect_of(&root, other).x - rect_of(&root, cell).x >= 108.);
        }
    }

    #[test]
    fn table_cell_content_wraps_within_column_width() {
        // A narrow fixed-width cell forces its long text to wrap onto multiple lines, making the
        // cell (and its row) taller than a single line.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let table = doc.append_element(body, "table");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        let mut tcs = disp(style::Display::Table);
        tcs.width = Some(60.0); // narrow table → narrow column → wrapping
        styles.insert(table, tcs);

        let tr = doc.append_element(table, "tr");
        styles.insert(tr, disp(style::Display::TableRow));
        let cell = doc.append_element(tr, "td");
        styles.insert(cell, disp(style::Display::TableCell));
        doc.append_child(
            cell,
            dom::NodeData::Text("one two three four five six".into()),
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let cell_box = find_box(&root_box, &|x| {
            x.node == Some(cell) && matches!(x.content, BoxContent::Block)
        })
        .unwrap();
        // More than one line box of text => wrapped.
        let lines = collect_text_boxes(cell_box);
        assert!(
            lines.len() > 1,
            "cell content should wrap to multiple lines, got {}",
            lines.len()
        );
        // The cell content width should not exceed the (narrow) column.
        assert!(
            cell_box.dimensions.content.width <= 60.0 + 0.5,
            "cell wider than column"
        );
    }

    #[test]
    fn table_border_collapse_cells_are_flush() {
        // In the collapsed model adjacent cells sit flush: the right edge of one cell == the left
        // edge (x) of the next, with no inter-cell gap.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let table = doc.append_element(body, "table");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        let mut tcs = disp(style::Display::Table);
        tcs.border_collapse = style::BorderCollapse::Collapse;
        styles.insert(table, tcs);

        let cells = build_row(&mut doc, &mut styles, table, "td", &["aa", "bb", "cc"]);
        // Give each cell a 1px border (the collapsed line) — inherits collapse from the table.
        for &c in &cells {
            if let Some(cs) = styles.get_mut(&c) {
                cs.border = style::Edges {
                    top: 1.0,
                    right: 1.0,
                    bottom: 1.0,
                    left: 1.0,
                };
                cs.border_collapse = style::BorderCollapse::Collapse;
            }
        }

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let bx = |n: dom::NodeId| {
            find_box(&root_box, &|x| {
                x.node == Some(n) && matches!(x.content, BoxContent::Block)
            })
            .unwrap()
            .dimensions
            .border_box()
        };
        let c0 = bx(cells[0]);
        let c1 = bx(cells[1]);
        let c2 = bx(cells[2]);
        // Flush: next cell's x == previous cell's right edge.
        assert!(
            (c1.x - (c0.x + c0.width)).abs() < 0.01,
            "cell1 not flush with cell0: {} vs {}",
            c1.x,
            c0.x + c0.width
        );
        assert!(
            (c2.x - (c1.x + c1.width)).abs() < 0.01,
            "cell2 not flush with cell1"
        );
    }

    #[test]
    fn collapsed_grid_resolves_group_edges_and_suppresses_hidden_lines() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "table");
        let group = doc.append_element(table, "tbody");
        let row = doc.append_element(group, "tr");
        let a = doc.append_element(row, "td");
        let b = doc.append_element(row, "td");
        set_attr(
            &mut doc,
            table,
            "style",
            "border-collapse:collapse;width:100px",
        );
        set_attr(&mut doc, group, "style", "border:4px solid green");
        set_attr(
            &mut doc,
            a,
            "style",
            "height:96px;border-right:12px solid red",
        );
        set_attr(&mut doc, b, "style", "border-left:hidden");
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let left = find_box(&tree, &|b| b.node == Some(a)).unwrap();
        assert_eq!(left.dimensions.border.left, 2.);
        assert_eq!(left.dimensions.border.right, 0.);
        assert_eq!(left.style.border_colors.unwrap()[0].g, 128);
        assert_eq!(
            rect_of(&tree, b).x,
            rect_of(&tree, a).x + rect_of(&tree, a).width
        );
    }

    #[test]
    fn separated_table_uses_independent_row_and_column_gaps() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "table");
        let mut styles = HashMap::new();
        set_attr(
            &mut doc,
            table,
            "style",
            "display:table;border-spacing:10px 3px",
        );
        let top = build_row(&mut doc, &mut styles, table, "td", &["a", "b"]);
        let lower = build_row(&mut doc, &mut styles, table, "td", &["c", "d"]);
        let computed = style::cascade(&doc, &[]);
        assert_eq!(computed[&table].get_property("border-spacing"), "10px 3px");
        styles.insert(table, computed[&table].clone());
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let a = rect_of(&tree, top[0]);
        assert_eq!(rect_of(&tree, top[1]).x - a.x - a.width, 10.);
        assert_eq!(rect_of(&tree, lower[0]).y - a.y - a.height, 3.);
    }

    #[test]
    fn table_border_spacing_opens_a_gap() {
        // With the separated model + border-spacing, adjacent cells have a gap == the spacing.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let table = doc.append_element(body, "table");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        let mut tcs = disp(style::Display::Table);
        tcs.border_spacing = 10.0; // separate is the default
        styles.insert(table, tcs);

        let cells = build_row(&mut doc, &mut styles, table, "td", &["aa", "bb"]);
        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let bx = |n: dom::NodeId| {
            find_box(&root_box, &|x| {
                x.node == Some(n) && matches!(x.content, BoxContent::Block)
            })
            .unwrap()
            .dimensions
            .border_box()
        };
        let c0 = bx(cells[0]);
        let c1 = bx(cells[1]);
        let gap = c1.x - (c0.x + c0.width);
        assert!(
            (gap - 10.0).abs() < 0.5,
            "expected 10px border-spacing gap, got {gap}"
        );
        // And the cells are offset from the table content left by the leading spacing.
        let table_box = find_box(&root_box, &|x| x.node == Some(table))
            .unwrap()
            .dimensions
            .content;
        assert!(
            (c0.x - (table_box.x + 10.0)).abs() < 0.5,
            "first cell not offset by leading spacing"
        );
    }

    #[test]
    fn table_cells_ignore_element_margins_and_fill_their_track() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            table,
            "style",
            "display:table;width:240px;border-spacing:0",
        );
        let [top, bottom] = ["nav", "figure"].map(|tag| {
            let row = doc.append_element(table, "div");
            set_attr(&mut doc, row, "style", "display:table-row");
            let cell = doc.append_element(row, tag);
            set_attr(
                &mut doc,
                cell,
                "style",
                if tag == "figure" {
                    "display:table-cell;margin:16px 40px;height:40px"
                } else {
                    "display:table-cell;height:40px"
                },
            );
            cell
        });
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 500., 400., &Stub, &HashMap::new(), None);
        let (a, b) = (rect_of(&root, top), rect_of(&root, bottom));
        assert_eq!((b.x, b.y, b.width), (a.x, a.y + a.height, a.width));
    }

    #[test]
    fn block_table_with_column_group_keeps_cells_in_one_row() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "table");
        set_attr(
            &mut doc,
            table,
            "style",
            "display:block;overflow-x:auto;width:100%",
        );
        let group = doc.append_element(table, "colgroup");
        for _ in 0..2 {
            doc.append_element(group, "col");
        }
        let body = doc.append_element(table, "tbody");
        let row = doc.append_element(body, "tr");
        let [a, b] = ["Installer", "Images"].map(|text| {
            let cell = doc.append_element(row, "td");
            doc.append_child(cell, dom::NodeData::Text(text.into()));
            cell
        });
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 500., 400., &Stub, &HashMap::new(), None);
        let (a, b) = (rect_of(&root, a), rect_of(&root, b));
        assert_eq!(a.y, b.y);
        assert!(b.x >= a.x + a.width && a.width > 0.);
    }

    #[test]
    fn percentage_table_columns_share_space_despite_different_text_lengths() {
        for (percentages, expected) in [
            ([30, 30, 30], [100., 100., 100.]),
            ([20, 30, 50], [60., 90., 150.]),
        ] {
            let mut doc = dom::Document::new();
            let table = doc.append_element(doc.root(), "table");
            set_attr(
                &mut doc,
                table,
                "style",
                if percentages[0] == 30 {
                    "border-spacing:2px"
                } else {
                    "width:100%;border-spacing:2px"
                },
            );
            let row = doc.append_element(table, "tr");
            let mut cells = Vec::new();
            for (pct, txt) in
                percentages
                    .into_iter()
                    .zip(["a much longer line of text with enough words to fill all the available space in the table", "two", "three"])
            {
                let cell = doc.append_element(row, "td");
                set_attr(
                    &mut doc,
                    cell,
                    "style",
                    &format!("width:{pct}%;font-size:10px"),
                );
                doc.append_child(cell, dom::NodeData::Text(txt.into()));
                cells.push(cell);
            }
            let styles = style::cascade(&doc, &[]);
            let root = layout_document(&doc, &styles, 308., 600., &Stub, &HashMap::new(), None);
            for (cell, width) in cells.into_iter().zip(expected) {
                let actual = rect_of(&root, cell).width;
                assert!((actual - width).abs() < 0.01, "{actual} vs {width}");
            }
        }
    }

    #[test]
    fn mixed_table_columns_align_nested_tables_within_their_share() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "table");
        set_attr(&mut doc, table, "style", "width:100%;border-spacing:0");
        set_attr(&mut doc, table, "cellpadding", "0");
        let row = doc.append_element(table, "tr");
        let left = doc.append_element(row, "td");
        set_attr(&mut doc, left, "width", "55%");
        set_attr(&mut doc, left, "align", "center");
        let right = doc.append_element(row, "td");
        set_attr(&mut doc, right, "align", "right");
        for cell in [left, right] {
            let nested = doc.append_element(cell, "table");
            set_attr(&mut doc, nested, "style", "width:100px;border-spacing:0");
            let tr = doc.append_element(nested, "tr");
            let td = doc.append_element(tr, "td");
            doc.append_child(td, dom::NodeData::Text("x".into()));
        }
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 600., 400., &Stub, &HashMap::new(), None);
        assert_eq!(rect_of(&root, left).width, 330.);
        assert_eq!(rect_of(&root, doc.get(left).children[0]).x, 115.);
        assert_eq!(rect_of(&root, doc.get(right).children[0]).x, 500.);
    }

    #[test]
    fn percentage_columns_reserve_fixed_dividers() {
        let mut doc = dom::Document::new();
        let table = doc.append_element(doc.root(), "table");
        set_attr(&mut doc, table, "style", "width:100%;border-spacing:0");
        let row = doc.append_element(table, "tr");
        let mut cells = Vec::new();
        for (width, text) in [
            ("49%", "a longer headline with several words"),
            ("4", ""),
            ("49%", "short"),
        ] {
            let cell = doc.append_element(row, "td");
            set_attr(&mut doc, cell, "width", width);
            doc.append_child(cell, dom::NodeData::Text(text.into()));
            cells.push(cell);
        }
        let styles = style::cascade(&doc, &[]);
        let root = layout_document(&doc, &styles, 304., 600., &Stub, &HashMap::new(), None);
        for (cell, expected) in cells.into_iter().zip([149., 6., 149.]) {
            assert_eq!(rect_of(&root, cell).width, expected);
        }
    }

    #[test]
    fn table_explicit_cell_width_sizes_column() {
        // A cell with an explicit width (what the `width="200"` presentational hint maps to) sizes
        // its column to that width.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let table = doc.append_element(body, "table");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(table, disp(style::Display::Table));

        let cells = build_row(&mut doc, &mut styles, table, "td", &["a", "b"]);
        if let Some(cs) = styles.get_mut(&cells[0]) {
            cs.width = Some(200.0);
        }
        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let c0 = find_box(&root_box, &|x| {
            x.node == Some(cells[0]) && matches!(x.content, BoxContent::Block)
        })
        .unwrap();
        assert!(
            (c0.dimensions.content.width - 200.0).abs() < 1.0,
            "explicit cell width not honored: {}",
            c0.dimensions.content.width
        );
    }

    #[test]
    fn table_colgroup_col_width_sizes_columns() {
        // <colgroup><col width=150><col width=50> sets the two column widths.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let table = doc.append_element(body, "table");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(table, disp(style::Display::Table));

        let cg = doc.append_element(table, "colgroup");
        styles.insert(cg, disp(style::Display::TableColumnGroup));
        let col0 = doc.append_element(cg, "col");
        let mut c0s = disp(style::Display::TableColumn);
        c0s.width = Some(150.0);
        styles.insert(col0, c0s);
        let col1 = doc.append_element(cg, "col");
        let mut c1s = disp(style::Display::TableColumn);
        c1s.width = Some(50.0);
        styles.insert(col1, c1s);

        let cells = build_row(&mut doc, &mut styles, table, "td", &["a", "b"]);
        // A larger cell width is also a column measure and wins over the narrower `<col>` width.
        styles.get_mut(&cells[0]).unwrap().width = Some(200.0);

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let bx = |n: dom::NodeId| {
            find_box(&root_box, &|x| {
                x.node == Some(n) && matches!(x.content, BoxContent::Block)
            })
            .unwrap()
            .dimensions
            .border_box()
        };
        let w0 = bx(cells[0]).width;
        let w1 = bx(cells[1]).width;
        assert!((w0 - 200.0).abs() < 1.5, "cell width should win, got {w0}");
        assert!((w1 - 50.0).abs() < 1.5, "col1 width should be 50, got {w1}");
    }

    #[test]
    fn box_sizing_border_box_subtracts_padding_border() {
        // A 200px-wide div with 20px padding + 5px border: border-box keeps the border-box at 200;
        // content-box would make the border-box 250 (200 + 2*20 + 2*5).
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let bb = doc.append_element(body, "div");
        let cb = doc.append_element(body, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        let mk = |sizing| {
            let mut s = block_style(true);
            s.width = Some(200.0);
            s.padding = style::Edges::all(20.0);
            s.border = style::Edges::all(5.0);
            s.box_sizing = sizing;
            s
        };
        styles.insert(bb, mk(style::BoxSizing::BorderBox));
        styles.insert(cb, mk(style::BoxSizing::ContentBox));

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        assert!(
            (rect_of(&root_box, bb).width - 200.0).abs() < 0.5,
            "border-box width stays 200, got {}",
            rect_of(&root_box, bb).width
        );
        assert!(
            (rect_of(&root_box, cb).width - 250.0).abs() < 0.5,
            "content-box border-box = 250, got {}",
            rect_of(&root_box, cb).width
        );
    }

    #[test]
    fn flex_column_intrinsic_width_uses_widest_inline_item() {
        let mut doc = dom::Document::new();
        let body = doc.append_element(doc.root(), "body");
        let row = doc.append_element(body, "div");
        let column = doc.append_element(row, "div");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            row,
            style::ComputedStyle {
                display: style::Display::Flex,
                ..Default::default()
            },
        );
        styles.insert(
            column,
            style::ComputedStyle {
                display: style::Display::Flex,
                flex_direction: style::FlexDirection::Column,
                ..Default::default()
            },
        );
        for label in ["short", "longest"] {
            let link = doc.append_element(column, "a");
            doc.append_child(link, dom::NodeData::Text(label.into()));
            styles.insert(
                link,
                style::ComputedStyle {
                    display: style::Display::Inline,
                    font_size: 10.,
                    ..Default::default()
                },
            );
        }
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let width = rect_of(&tree, column).width;
        assert!((width - 42.).abs() < 0.01, "{width}");
    }

    #[test]
    fn flex_shrink_is_weighted_by_base_size() {
        // Items 300 + 100 (shrink 1 each) in a 200px flex row: the deficit (-200) is split by scaled
        // shrink (flex-shrink × base), so the larger item gives up more → 150 and 50, not 100 and 0.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let row = doc.append_element(body, "div");
        let a = doc.append_element(row, "div");
        let b = doc.append_element(row, "div");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            row,
            style::ComputedStyle {
                display: style::Display::Flex,
                width: Some(200.0),
                ..Default::default()
            },
        );
        let item = |w: f32| style::ComputedStyle {
            width: Some(w),
            height: Some(20.0),
            ..Default::default()
        };
        styles.insert(a, item(300.0));
        styles.insert(b, item(100.0));
        let rb = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        assert!(
            (rect_of(&rb, a).width - 150.0).abs() < 1.0,
            "a={}",
            rect_of(&rb, a).width
        );
        assert!(
            (rect_of(&rb, b).width - 50.0).abs() < 1.0,
            "b={}",
            rect_of(&rb, b).width
        );
    }

    #[test]
    fn column_justification_uses_laid_out_item_heights() {
        for (align, start, end) in [
            (style::JustifyContent::SpaceBetween, 0., 70.),
            (style::JustifyContent::Center, 20., 50.),
        ] {
            let mut doc = dom::Document::new();
            let body = doc.append_element(doc.root(), "body");
            let column = doc.append_element(body, "div");
            let mut styles = HashMap::new();
            styles.insert(body, block_style(true));
            styles.insert(
                column,
                style::ComputedStyle {
                    display: style::Display::Flex,
                    flex_direction: style::FlexDirection::Column,
                    height: Some(100.),
                    justify_content: align,
                    ..Default::default()
                },
            );
            let items = [0, 1].map(|_| {
                let item = doc.append_element(column, "div");
                let child = doc.append_element(item, "div");
                styles.insert(item, block_style(true));
                styles.insert(
                    child,
                    style::ComputedStyle {
                        height: Some(30.),
                        ..block_style(true)
                    },
                );
                item
            });
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let top = rect_of(&tree, column).y;
            assert_eq!(rect_of(&tree, items[0]).y - top, start);
            assert_eq!(rect_of(&tree, items[1]).y - top, end);
        }
    }

    #[test]
    fn flex_basis_percentage_resolves_against_container() {
        // `flex: 1 1 50%` items in a 400px flex row each get 200px (basis = 50% of the container).
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let row = doc.append_element(body, "div");
        let a = doc.append_element(row, "div");
        let b = doc.append_element(row, "div");
        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        styles.insert(
            row,
            style::ComputedStyle {
                display: style::Display::Flex,
                width: Some(400.0),
                ..Default::default()
            },
        );
        let item = || style::ComputedStyle {
            flex_grow: 1.0,
            flex_shrink: 1.0,
            flex_basis_pct: Some(0.5),
            height: Some(20.0),
            ..Default::default()
        };
        styles.insert(a, item());
        styles.insert(b, item());
        let rb = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        assert!(
            (rect_of(&rb, a).width - 200.0).abs() < 1.0,
            "a={}",
            rect_of(&rb, a).width
        );
        assert!(
            (rect_of(&rb, b).width - 200.0).abs() < 1.0,
            "b={}",
            rect_of(&rb, b).width
        );
    }

    #[test]
    fn inline_block_percentage_width_resolves_against_container() {
        // An inline-block with width:50% inside a 400px block is 200px (not shrink-to-fit to its
        // content). Regression: percentage widths used to resolve against the box's intrinsic width.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let wrap = doc.append_element(body, "div");
        let ib = doc.append_element(wrap, "span");
        doc.append_child(ib, dom::NodeData::Text("hi".into()));

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        let mut wrap_s = block_style(true);
        wrap_s.width = Some(400.0);
        styles.insert(wrap, wrap_s);
        styles.insert(
            ib,
            style::ComputedStyle {
                display: style::Display::InlineBlock,
                width_pct: Some(0.5),
                height: Some(20.0),
                ..Default::default()
            },
        );

        let root_box = layout_document(&doc, &styles, 800.0, 600.0, &Stub, &HashMap::new(), None);
        let w = rect_of(&root_box, ib).width;
        assert!(
            (w - 200.0).abs() < 1.0,
            "inline-block width:50% of 400px should be 200px, got {w}"
        );
    }

    // ---- Floats ----

    /// Two `float:left` blocks pack side by side on the same row.
    #[test]
    fn zero_basis_text_wraps_after_a_full_width_flex_item() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        set_attr(
            &mut doc,
            row,
            "style",
            "display:flex;flex-wrap:wrap;width:500px",
        );
        let icon = doc.append_element(row, "div");
        set_attr(
            &mut doc,
            icon,
            "style",
            "flex:1;flex-basis:100%;height:80px",
        );
        let label = doc.append_element(row, "div");
        set_attr(
            &mut doc,
            label,
            "style",
            "display:flex;flex-direction:column;flex:4",
        );
        let heading = doc.append_element(label, "h2");
        let link = doc.append_element(heading, "a");
        doc.append_child(link, dom::NodeData::Text("People".into()));
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 600., 800., &Stub, &HashMap::new(), None);
        let first = rect_of(&tree, icon);
        let second = rect_of(&tree, label);
        assert_eq!(first.x, second.x);
        assert_eq!(first.width, second.width);
        assert!(second.y >= first.y + first.height);
    }

    #[test]
    fn floated_columns_keep_percentage_gap_and_ignore_auto_margin() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, row, "style", "width:800px;overflow:hidden");
        let a = doc.append_element(row, "div");
        let b = doc.append_element(row, "div");
        set_attr(&mut doc, a, "style", "float:left;width:47.5%;height:80px");
        set_attr(
            &mut doc,
            b,
            "style",
            "float:left;width:47.5%;height:80px;margin:auto;margin-left:5%",
        );
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let first = rect_of(&tree, a);
        let second = rect_of(&tree, b);
        assert_eq!(first.y, second.y);
        assert_eq!(second.x - first.x, 420.);
    }

    #[test]
    fn positioned_descendants_use_the_containing_padding_box() {
        for (rule, position) in [
            ("contain:paint", "absolute"),
            ("transform:translateX(5px)", "fixed"),
        ] {
            let mut doc = dom::Document::new();
            let parent = doc.append_element(doc.root(), "div");
            set_attr(
                &mut doc,
                parent,
                "style",
                &format!("width:200px;height:100px;{rule}"),
            );
            let child = doc.append_element(parent, "div");
            set_attr(
                &mut doc,
                child,
                "style",
                &format!("position:{position};inset:10%"),
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let r = rect_of(&tree, child);
            assert_eq!((r.width, r.height), (160., 80.), "{rule}");
        }
    }

    #[test]
    fn static_float_does_not_move_viewport_anchored_popups() {
        for positioned in [false, true] {
            let mut doc = dom::Document::new();
            let sidebar = doc.append_element(doc.root(), "div");
            let position = if positioned { "relative" } else { "static" };
            set_attr(
                &mut doc,
                sidebar,
                "style",
                &format!("float:right;width:200px;position:{position}"),
            );
            let wrapper = doc.append_element(sidebar, "div");
            let popup = doc.append_element(wrapper, "div");
            set_attr(
                &mut doc,
                popup,
                "style",
                "position:absolute;left:10%;top:20px;width:60px;height:40px",
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            assert_eq!(rect_of(&tree, popup).x, if positioned { 620. } else { 80. });
        }
    }

    #[test]
    fn trailing_right_float_shares_a_line_only_when_it_fits() {
        for width in [150, 250] {
            let mut doc = dom::Document::new();
            let row = doc.append_element(doc.root(), "div");
            set_attr(&mut doc, row, "style", &format!("width:{width}px"));
            let label = doc.append_element(row, "label");
            set_attr(
                &mut doc,
                label,
                "style",
                "display:inline-block;width:80px;height:24px",
            );
            let field = doc.append_element(row, "input");
            set_attr(
                &mut doc,
                field,
                "style",
                "float:right;width:100px;height:24px",
            );
            let styles = style::cascade(&doc, &[]);
            let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
            let a = rect_of(&tree, label);
            let b = rect_of(&tree, field);
            if width == 250 {
                assert_eq!(a.y, b.y);
            } else {
                assert!(b.y >= a.y + a.height);
            }
        }
    }

    #[test]
    fn consecutive_right_floats_share_inline_space_until_one_wraps() {
        let mut doc = dom::Document::new();
        let row = doc.append_element(doc.root(), "div");
        set_attr(&mut doc, row, "style", "width:300px");
        let label = doc.append_element(row, "span");
        set_attr(
            &mut doc,
            label,
            "style",
            "display:inline-block;width:100px;height:24px",
        );
        let fields = [110, 80, 60, 5].map(|width| {
            doc.append_child(row, dom::NodeData::Text(" ".into()));
            let field = doc.append_element(row, "div");
            set_attr(
                &mut doc,
                field,
                "style",
                &format!("float:right;width:{width}px;height:20px"),
            );
            field
        });
        let styles = style::cascade(&doc, &[]);
        let tree = layout_document(&doc, &styles, 800., 600., &Stub, &HashMap::new(), None);
        let label = rect_of(&tree, label);
        let [first, second, third, last] = fields.map(|id| rect_of(&tree, id));
        assert_eq!(first.y, label.y);
        assert_eq!(second.y, label.y);
        assert_eq!(second.x + second.width, first.x);
        assert!(third.y >= label.y + label.height);
        assert!(last.y >= third.y);
    }

    #[test]
    fn two_left_floats_pack_side_by_side() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let wrap = doc.append_element(body, "div");
        let a = doc.append_element(wrap, "div");
        let b = doc.append_element(wrap, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        let mut wrap_s = block_style(true);
        wrap_s.width = Some(900.0);
        styles.insert(wrap, wrap_s);
        styles.insert(a, floated(300.0, 100.0, style::Float::Left));
        styles.insert(b, floated(300.0, 100.0, style::Float::Left));

        let root_box = layout_document(&doc, &styles, 900.0, 600.0, &Stub, &HashMap::new(), None);
        let ra = rect_of(&root_box, a);
        let rb = rect_of(&root_box, b);
        assert!(
            (ra.x - 0.0).abs() < 0.5,
            "first float at left edge, x={}",
            ra.x
        );
        assert!(
            (rb.x - 300.0).abs() < 0.5,
            "second float packs beside the first, x={} (want 300)",
            rb.x
        );
        assert!((ra.y - rb.y).abs() < 0.5, "both on the same row");
    }

    /// A left float + a right float sit on the same row at opposite edges.
    #[test]
    fn left_and_right_floats_oppose() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let wrap = doc.append_element(body, "div");
        let l = doc.append_element(wrap, "div");
        let r = doc.append_element(wrap, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        let mut wrap_s = block_style(true);
        wrap_s.width = Some(900.0);
        styles.insert(wrap, wrap_s);
        styles.insert(l, floated(200.0, 80.0, style::Float::Left));
        styles.insert(r, floated(200.0, 80.0, style::Float::Right));

        let root_box = layout_document(&doc, &styles, 900.0, 600.0, &Stub, &HashMap::new(), None);
        let rl = rect_of(&root_box, l);
        let rr = rect_of(&root_box, r);
        assert!((rl.x - 0.0).abs() < 0.5, "left float at x=0, got {}", rl.x);
        assert!(
            (rr.x - 700.0).abs() < 0.5,
            "right float flush right (900-200), got {}",
            rr.x
        );
    }

    /// Three 33%-wide left floats fit on one row; the fourth wraps to a second row.
    #[test]
    fn percent_floats_wrap_after_three() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let wrap = doc.append_element(body, "div");
        let cols: Vec<_> = (0..4).map(|_| doc.append_element(wrap, "div")).collect();

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        let mut wrap_s = block_style(true);
        wrap_s.width = Some(900.0);
        styles.insert(wrap, wrap_s);
        for &c in &cols {
            styles.insert(c, floated_pct(0.33, 60.0, style::Float::Left));
        }

        let root_box = layout_document(&doc, &styles, 900.0, 600.0, &Stub, &HashMap::new(), None);
        let r: Vec<Rect> = cols.iter().map(|&c| rect_of(&root_box, c)).collect();
        // 0.33 * 900 = 297; three fit (891 <= 900), the fourth wraps.
        assert!(
            (r[0].width - 297.0).abs() < 1.0,
            "33% width, got {}",
            r[0].width
        );
        assert!(
            (r[0].y - r[1].y).abs() < 0.5 && (r[1].y - r[2].y).abs() < 0.5,
            "first three on row 1"
        );
        assert!(
            r[3].y > r[0].y + 0.5,
            "fourth wraps to a new row, y={}",
            r[3].y
        );
        assert!(
            (r[3].x - 0.0).abs() < 0.5,
            "wrapped float returns to the left edge"
        );
    }

    /// Floats inside an `inline-block` are contained within it (positioned relative to its content
    /// box), not escaping to an ancestor formatting context.
    #[test]
    fn floats_are_contained_by_inline_block() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        // A left float sidebar, then an inline-block "main" beside it containing its own floats.
        let wrap = doc.append_element(body, "div");
        let main = doc.append_element(wrap, "div");
        let c1 = doc.append_element(main, "div");
        let c2 = doc.append_element(main, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        let mut wrap_s = block_style(true);
        wrap_s.width = Some(900.0);
        styles.insert(wrap, wrap_s);
        styles.insert(main, inline_block(600.0, 200.0));
        styles.insert(c1, floated(200.0, 60.0, style::Float::Left));
        styles.insert(c2, floated(200.0, 60.0, style::Float::Left));

        let root_box = layout_document(&doc, &styles, 900.0, 600.0, &Stub, &HashMap::new(), None);
        let rm = rect_of(&root_box, main);
        let r1 = rect_of(&root_box, c1);
        let r2 = rect_of(&root_box, c2);
        // The inline-block's own floats live inside its content box, side by side.
        assert!(
            r1.x >= rm.x - 0.5 && r1.x < rm.x + rm.width,
            "float c1 (x={}) should sit inside main [{}, {})",
            r1.x,
            rm.x,
            rm.x + rm.width
        );
        assert!(
            (r2.x - (r1.x + 200.0)).abs() < 0.5,
            "float c2 packs beside c1 inside main, x={} (want {})",
            r2.x,
            r1.x + 200.0
        );
    }

    /// A `float:left` sidebar with an `inline-block` main beside it: the main starts after the
    /// sidebar's right edge (the classic two-column footer pattern).
    #[test]
    fn float_sidebar_then_inline_block_main() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let body = doc.append_element(root, "body");
        let wrap = doc.append_element(body, "div");
        let side = doc.append_element(wrap, "div");
        let main = doc.append_element(wrap, "div");

        let mut styles = HashMap::new();
        styles.insert(body, block_style(true));
        let mut wrap_s = block_style(true);
        wrap_s.width = Some(900.0);
        styles.insert(wrap, wrap_s);
        styles.insert(side, floated(300.0, 160.0, style::Float::Left));
        styles.insert(main, inline_block(500.0, 160.0));

        let root_box = layout_document(&doc, &styles, 900.0, 600.0, &Stub, &HashMap::new(), None);
        let rs = rect_of(&root_box, side);
        let rm = rect_of(&root_box, main);
        assert!(
            (rs.x - 0.0).abs() < 0.5,
            "sidebar floats to x=0, got {}",
            rs.x
        );
        assert!(
            rm.x >= 300.0 - 0.5,
            "inline-block main starts after the float (x={} want >=300)",
            rm.x
        );
    }
}
