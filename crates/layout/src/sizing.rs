use crate::*;
use std::collections::HashMap;

/// Lines are counted across normal-flow descendants in the same block
/// formatting context. Independent formatting contexts have their own count.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LineClamp {
    pub owner: dom::NodeId,
    pub remaining: u32,
    pub end: Option<f32>,
    pub more: bool,
}

// Visible computes to auto alongside a scrollable axis, but clip
// retains a content-based automatic minimum on its own axis.
pub(crate) fn scrollable_axis(s: &style::ComputedStyle, axis: &str) -> bool {
    s.overflow_scrollport && !s.extra_properties.get(axis).is_some_and(|v| v == "clip")
}

/// Positioning context threaded through layout:
/// - `positioned`: the padding box of the nearest positioned ancestor (the containing block for
///   `position: absolute` descendants). Starts as the viewport (the initial containing block).
/// - `viewport`: the viewport rect (the containing block for `position: fixed`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ctx<'a> {
    pub(crate) grid_probes: &'a std::cell::RefCell<HashMap<dom::NodeId, GridProbe>>,
    pub(crate) table_probes: &'a std::cell::RefCell<HashMap<dom::NodeId, TableProbe>>,
    pub(crate) flex_probes: &'a std::cell::RefCell<HashMap<dom::NodeId, FlexProbe>>,
    /// A temporary flex measurement needs item extents but discards descendant positions.
    pub(crate) measuring_flex: bool,
    pub(crate) document_element: Option<dom::NodeId>,
    /// Available physical height for an orthogonal inline formatting context
    /// when the containing block has an indefinite block size.
    pub(crate) orthogonal_height: f32,
    /// The nearest scroll container limits descendants across intervening auto blocks.
    pub(crate) scroll_height_limit: f32,
    pub(crate) measuring_cyclic_padding: bool,
    /// Logical axes for anonymous line boxes and out-of-flow static positions.
    pub(crate) parent_flow: (style::WritingMode, style::Direction),
    pub(crate) clamp: Option<LineClamp>,
    /// A vertical shrink-to-fit float can inherit a min-content constraint.
    pub(crate) min_content_height: bool,
    pub(crate) positioned: Rect,
    pub(crate) positioned_flow: (style::WritingMode, style::Direction),
    pub(crate) fixed_flow: (style::WritingMode, style::Direction),
    /// Grid lines remain available through intervening static wrappers.
    pub(crate) positioned_grid: Option<&'a GridGeometry>,
    pub(crate) fixed: Rect,
    /// Stretch nested absolute boxes only after their containing block is sized.
    pub(crate) defer_stretch: bool,
    /// Nearest size query container's content height, falling back to the viewport.
    pub(crate) query_height: f32,
    /// Percentage basis for tables through auto-height blocks in a quirks body.
    pub(crate) quirks_table_basis: Option<f32>,
    pub(crate) viewport: Rect,
    pub(crate) scrollport: Option<Rect>,
}

pub(crate) fn isolates_layout(cs: &style::ComputedStyle) -> bool {
    cs.extra_properties.get("contain").is_some_and(|value| {
        value
            .split_whitespace()
            .any(|v| matches!(v, "layout" | "paint" | "content" | "strict"))
    })
}
pub(crate) fn captures_fixed(cs: &style::ComputedStyle) -> bool {
    cs.transform.is_some()
        || cs.translate.is_some()
        || isolates_layout(cs)
        || ["rotate", "scale", "perspective", "filter"]
            .iter()
            .any(|key| cs.extra_properties.get(*key).is_some_and(|v| v != "none"))
}
impl Ctx<'_> {
    pub(crate) fn for_children(
        mut self,
        parent: &LayoutBox,
        styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    ) -> Self {
        if let Some(cs) = style_of(parent, styles) {
            if parent.node != self.document_element {
                self.parent_flow = (cs.writing_mode, cs.used_direction());
            }
            if cs.position != style::Position::Static || captures_fixed(cs) {
                self.positioned_flow = self.parent_flow;
            }
            self.clamp = None;
            self.min_content_height = cs.writing_mode != style::WritingMode::HorizontalTb
                && (cs
                    .extra_properties
                    .get("height")
                    .is_some_and(|h| h == "min-content")
                    || (self.min_content_height
                        && cs.float != style::Float::None
                        && cs.height.is_none()
                        && cs.height_pct.is_none()
                        && !cs.extra_properties.contains_key("height")));
            if cs.position != style::Position::Static || captures_fixed(cs) {
                self.positioned_grid = None;
            }
            if captures_fixed(cs) {
                self.fixed_flow = self.positioned_flow;
                self.fixed = parent.dimensions.padding_box();
                self.positioned = self.fixed;
            }
        }
        if style_of(parent, styles)
            .and_then(|s| s.extra_properties.get("container-type"))
            .is_some_and(|v| v == "size")
        {
            self.query_height = parent.dimensions.content.height;
        }
        self
    }
}

/// The explicit content width set on a box's node (if any).
pub(crate) fn explicit_width(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Option<f32> {
    boxx.measured_ch_width
        .or_else(|| style_of(boxx, styles).and_then(|cs| cs.width))
}

/// The used content width: an explicit px `width`, or a percentage `width` resolved against the
/// containing block's content width (`cb_width`). `None` when width is `auto`.
pub(crate) fn resolved_width(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
    cb_width: f32,
) -> Option<f32> {
    boxx.measured_ch_width
        .or_else(|| style_of(boxx, styles).and_then(|cs| cs.resolve_width(cb_width)))
}

/// The explicit content height set on a box's node (if any).
pub(crate) fn explicit_height(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> Option<f32> {
    boxx.measured_ch_height
        .or_else(|| style_of(boxx, styles).and_then(|cs| cs.height))
}

/// The box's `box-sizing` (content-box for anonymous / style-less boxes).
pub(crate) fn box_sizing_of(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> style::BoxSizing {
    style_of(boxx, styles)
        .map(|cs| cs.box_sizing)
        .unwrap_or_default()
}

/// The computed style for a box's node, if any.
pub(crate) fn style_of<'a>(
    boxx: &LayoutBox,
    styles: &'a HashMap<dom::NodeId, style::ComputedStyle>,
) -> Option<&'a style::ComputedStyle> {
    match boxx.generated_pseudo {
        // A sole replacement image owns the pseudo's box. An image
        // embedded among generated text is an anonymous child instead.
        Some(GeneratedPseudo::BeforeImage(id, 0)) => styles
            .get(&id)?
            .before
            .as_deref()
            .filter(|s| s.generated_images.is_empty()),
        Some(GeneratedPseudo::AfterImage(id, 0)) => styles
            .get(&id)?
            .after
            .as_deref()
            .filter(|s| s.generated_images.is_empty()),
        Some(
            GeneratedPseudo::Marker(_)
            | GeneratedPseudo::BeforeImage(..)
            | GeneratedPseudo::AfterImage(..),
        ) => None,
        Some(GeneratedPseudo::ScrollButton(id, index)) => {
            styles.get(&id)?.scroll_buttons.as_ref()?[index].as_deref()
        }
        Some(GeneratedPseudo::ScrollMarkerGroup(id)) => styles.get(&id)?.marker_group.as_deref(),
        Some(GeneratedPseudo::ColumnMarker(id, _, current)) => {
            let styles = styles.get(&id)?.column_markers.as_ref()?;
            styles[usize::from(current)]
                .as_deref()
                .or(styles[0].as_deref())
        }
        Some(GeneratedPseudo::ScrollMarker(id, current)) => {
            let s = styles.get(&id)?;
            if current {
                s.current_marker.as_deref().or(s.scroll_marker.as_deref())
            } else {
                s.scroll_marker.as_deref()
            }
        }
        Some(GeneratedPseudo::Element(id)) => styles.get(&id),
        Some(GeneratedPseudo::Before(id)) => styles.get(&id)?.before.as_deref(),
        Some(GeneratedPseudo::After(id)) => styles.get(&id)?.after.as_deref(),
        None => boxx.node.and_then(|n| styles.get(&n)),
    }
}

/// Clamp a used content `width` to the box's `[min-width, max-width]` (resolved against the
/// containing block content width `cb_width`). `max-width` applies first per CSS, then
/// `min-width` (so min wins on conflict). A box with no node leaves the width unchanged.
pub(crate) fn clamp_width(
    boxx: &LayoutBox,
    width: f32,
    cb_width: f32,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> f32 {
    let cs = match style_of(boxx, styles) {
        Some(cs) => cs,
        None => return width,
    };
    let edges = if cs.box_sizing == style::BoxSizing::BorderBox {
        let d = &boxx.dimensions;
        d.padding.left + d.padding.right + d.border.left + d.border.right
    } else {
        0.0
    };
    let mut w = width;
    if let Some(max) = boxx.max_width(cs) {
        w = w.min(max.resolve(cb_width) - edges);
    }
    if let Some(min) = cs.min_width {
        w = w.max(min.resolve(cb_width) - edges);
    }
    w.max(0.0)
}

/// Transfer a definite content width through the preferred aspect ratio.
/// An authored ratio uses the sizing box, while an intrinsic one uses content.
pub(crate) fn ratio_content_height(
    cs: &style::ComputedStyle,
    content_width: f32,
    horizontal_edges: f32,
    vertical_edges: f32,
) -> Option<f32> {
    let ratio = cs.aspect_ratio.filter(|ratio| *ratio > 0.)?;
    Some(
        if cs.box_sizing == style::BoxSizing::BorderBox && !cs.aspect_ratio_auto {
            ((content_width + horizontal_edges) / ratio - vertical_edges).max(0.)
        } else {
            (content_width / ratio).max(0.)
        },
    )
}

/// Clamp a used content `height` to the box's `[min-height, max-height]` (resolved against the
/// containing block height `cb_height`). Percentages of an indefinite container height resolve
/// against `cb_height` (which may be 0 → percentage min/max effectively unset).
pub(crate) fn clamp_height(
    boxx: &LayoutBox,
    height: f32,
    cb_height: f32,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> f32 {
    let cs = match style_of(boxx, styles) {
        Some(cs) => cs,
        None => return height,
    };
    let edges = if cs.box_sizing == style::BoxSizing::BorderBox {
        let d = &boxx.dimensions;
        d.padding.top + d.padding.bottom + d.border.top + d.border.bottom
    } else {
        0.0
    };
    let mut h = height;
    // An indefinite block size cannot resolve a percentage constraint.
    // Keep absolute limits even when the percentage basis is unavailable.
    let applicable = |limit: &style::SizeConstraint| {
        cb_height > 0. || matches!(limit, style::SizeConstraint::Px(_))
    };
    if let Some(max) = cs
        .max_height_ch
        .zip(boxx.ch_advance)
        .map(|(n, ch)| style::SizeConstraint::Px(n * ch))
        .or(cs.max_height)
        .filter(applicable)
    {
        h = h.min(max.resolve(cb_height) - edges);
    }
    if let Some(min) = cs
        .min_height_ch
        .zip(boxx.ch_advance)
        .map(|(n, ch)| style::SizeConstraint::Px(n * ch))
        .or(cs.min_height)
        .filter(applicable)
    {
        h = h.max(min.resolve(cb_height) - edges);
    }
    h.max(0.0)
}

/// The `display` mode of a box (defaults to Block for anonymous/root boxes).
///
/// Reconciles the legacy `display_block`/`display_none` flags with the richer `display` enum:
/// a style constructed the old way (only `display_block: true`) still lays out as a block, and
/// `display_none` always wins. This keeps externally-constructed `ComputedStyle`s working.
pub(crate) fn display_of(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> style::Display {
    match style_of(boxx, styles) {
        None if boxx.anonymous_table => {
            if matches!(boxx.content, BoxContent::Inline) {
                style::Display::InlineBlock
            } else {
                style::Display::Table
            }
        }
        None => style::Display::Block, // anonymous / root
        Some(cs) => {
            if cs.display_none {
                style::Display::None
            } else if matches!(boxx.content, BoxContent::Image(_) | BoxContent::Widget(_))
                && crate::table::is_table_part(cs.display)
            {
                // CSS Display §2.4. Replaced elements cannot generate
                // internal table boxes and use inline layout instead.
                style::Display::Inline
            } else if cs.display == style::Display::Inline && cs.display_block {
                // Legacy flag set without the enum being updated.
                style::Display::Block
            } else if boxx.style.is_button && cs.display == style::Display::Inline {
                // An inline button keeps its own formatting context and control
                // chrome instead of flattening into the surrounding text.
                style::Display::InlineBlock
            } else if boxx.style.is_single_line_input {
                // The outer display participates in its parent's formatting
                // context. The editor itself always lays out one inline line.
                match cs.display {
                    style::Display::Flex | style::Display::Grid => style::Display::Block,
                    // The editor is an atomic inline even with display:inline. Flattening
                    // it into its parent would discard its size, background and clipping.
                    style::Display::Inline
                    | style::Display::InlineFlex
                    | style::Display::InlineGrid => style::Display::InlineBlock,
                    _ => cs.display,
                }
            } else {
                cs.display
            }
        }
    }
}

/// Compute an image's content-box size (width, height) from any CSS `width`/`height` and its
/// intrinsic size. Rules:
///   * both CSS dimensions set → use them;
///   * one CSS dimension set + an intrinsic aspect ratio known → scale the other to preserve it;
///   * one CSS dimension set, no intrinsic → use it for that axis, 0 for the other (skipped);
///   * no CSS dimensions → use the intrinsic size, or (0,0) if unknown.
pub(crate) fn image_content_size(
    css_w: Option<f32>,
    css_h: Option<f32>,
    intrinsic: Option<(f32, f32)>,
) -> (f32, f32) {
    match (css_w, css_h) {
        (Some(w), Some(h)) => (w.max(0.0), h.max(0.0)),
        (Some(w), None) => {
            let h = match intrinsic {
                Some((iw, ih)) if iw > 0.0 => w * (ih / iw),
                _ => 0.0,
            };
            (w.max(0.0), h.max(0.0))
        }
        (None, Some(h)) => {
            let w = match intrinsic {
                Some((iw, ih)) if ih > 0.0 => h * (iw / ih),
                _ => 0.0,
            };
            (w.max(0.0), h.max(0.0))
        }
        (None, None) => match intrinsic {
            Some((iw, ih)) => (iw.max(0.0), ih.max(0.0)),
            None => (0.0, 0.0),
        },
    }
}

/// True if an Image box is block-level (computed display block/flex/grid, the legacy
/// `display_block` flag, or out-of-flow). Otherwise the image is atomic inline-level.
pub(crate) fn image_is_block(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> bool {
    match style_of(boxx, styles) {
        None => false,
        Some(cs) => {
            let block_display = matches!(
                cs.display,
                style::Display::Block | style::Display::Flex | style::Display::Grid
            ) || (cs.display == style::Display::Inline && cs.display_block);
            let out_of_flow = matches!(
                cs.position,
                style::Position::Absolute | style::Position::Fixed
            );
            block_display || out_of_flow
        }
    }
}

/// True for `display` values that produce a block-level box in their parent's flow (for box-tree
/// construction purposes): block/flex/grid, plus `table` (a table box is block-level) and the
/// table-internal display types (`table-row`, `table-cell`, row groups, caption, columns). The
/// table-internal boxes are kept as structural (Block-content) boxes so `layout_table` can walk
/// them; they are never wrapped in anonymous blocks because they only appear under a table.
pub(crate) fn is_block_level_display(d: style::Display) -> bool {
    matches!(
        d,
        style::Display::Block
            | style::Display::Flex
            | style::Display::Grid
            | style::Display::Table
            | style::Display::TableRow
            | style::Display::TableCell
            | style::Display::TableRowGroup
            | style::Display::TableHeaderGroup
            | style::Display::TableFooterGroup
            | style::Display::TableCaption
            | style::Display::TableColumn
            | style::Display::TableColumnGroup
    )
}

/// The `position` of a box (defaults to Static).
pub(crate) fn position_of(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> style::Position {
    // Generated text and carets carry the originating node for hit testing.
    // Only its principal box participates in positioning.
    if matches!(boxx.content, BoxContent::Text(_) | BoxContent::Caret) {
        return style::Position::Static;
    }
    style_of(boxx, styles)
        .map(|cs| cs.position)
        .unwrap_or(style::Position::Static)
}

/// True if a box is taken out of normal flow (absolutely or fixed positioned).
pub(crate) fn is_out_of_flow(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> bool {
    matches!(
        position_of(boxx, styles),
        style::Position::Absolute | style::Position::Fixed
    )
}

/// This box's `float` (defaults to `None`). The cascade already clears `float` on absolutely /
/// fixed positioned boxes, so a non-`None` result here means a real, in-flow-affecting float.
pub(crate) fn float_of(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> style::Float {
    style_of(boxx, styles)
        .map(|cs| cs.float)
        .unwrap_or(style::Float::None)
}

/// This box's `clear` (defaults to `None`).
pub(crate) fn clear_of(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> style::Clear {
    style_of(boxx, styles)
        .map(|cs| cs.clear)
        .unwrap_or(style::Clear::None)
}

/// The text alignment of a box's node (defaults to Left).
pub(crate) fn text_align_of(
    node: Option<dom::NodeId>,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> TextAlignLocal {
    match node
        .and_then(|n| styles.get(&n))
        .map(|cs| cs.text_align.resolve(cs.used_direction()))
    {
        Some(style::TextAlign::Center | style::TextAlign::LegacyCenter) => TextAlignLocal::Center,
        Some(style::TextAlign::Right | style::TextAlign::LegacyRight) => TextAlignLocal::Right,
        _ => TextAlignLocal::Left,
    }
}

/// The `text-indent` (px) of a box's node — the first-line indent of the block container (0 when
/// none / box-less). Inline layout offsets the first line's start by this amount.
pub(crate) fn text_indent_of(
    boxx: &LayoutBox,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> f32 {
    style_of(boxx, styles)
        .and_then(|cs| {
            cs.text_indent
                .resolve_px(if cs.writing_mode == style::WritingMode::HorizontalTb {
                    boxx.dimensions.content.width
                } else {
                    boxx.dimensions.content.height
                })
        })
        .unwrap_or(0.0)
}

/// Paint containment clips to the padding edge without making the element
/// a scroll container. Both the content and strict shorthands include paint.
pub(crate) fn contains_paint(cs: &style::ComputedStyle) -> bool {
    cs.extra_properties
        .get("content-visibility")
        .is_some_and(|v| matches!(v.as_str(), "auto" | "hidden"))
        || cs.extra_properties.get("contain").is_some_and(|v| {
            v.split_ascii_whitespace()
                .any(|t| matches!(t, "content" | "strict" | "paint"))
        })
}
