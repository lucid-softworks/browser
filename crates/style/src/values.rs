use crate::*;
use std::collections::HashMap;
use std::sync::Arc;

/// Definite dimensions and inherited values of an ancestor query container.
/// Descendants share the chain until another eligible container is encountered.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryContainer {
    pub names: String,
    pub anchored: bool,
    pub fallback: Option<Arc<str>>,
    pub size: (Option<f32>, Option<f32>),
    pub font_size: f32,
    pub variables: Arc<HashMap<String, String>>,
    pub outer: Option<Arc<QueryContainer>>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct GridAreas {
    pub rows: usize,
    pub columns: usize,
    pub placements: HashMap<String, (GridPlacement, GridPlacement)>,
}

thread_local! {
    static EMPTY_VARS: Arc<HashMap<String, String>> = Arc::new(HashMap::new());
}

/// A shared, empty custom-property environment. Returns a cheap `Arc` clone of a per-thread
/// singleton so constructing a default [`ComputedStyle`] (or a node that inherits no vars) doesn't
/// allocate a fresh map.
pub(crate) fn empty_vars() -> Arc<HashMap<String, String>> {
    EMPTY_VARS.with(Arc::clone)
}

/// The four sides of a box (margin / border / padding thicknesses, or content insets), in px.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Edges {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Edges {
    /// All four sides set to the same value.
    pub fn all(v: f32) -> Self {
        Edges {
            top: v,
            right: v,
            bottom: v,
            left: v,
        }
    }
}

/// The `display` mode of an element. Drives which layout algorithm lays out its children
/// and how the element itself participates in its parent's flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    /// No principal box. Children participate in the surrounding formatting context.
    Contents,
    None,
    Block,
    Inline,
    InlineBlock,
    Flex,
    InlineFlex,
    Grid,
    InlineGrid,
    /// `display: table` — establishes a table formatting context (a grid of rows/cells).
    Table,
    /// `display: table-row` (`<tr>`).
    TableRow,
    /// `display: table-cell` (`<td>`/`<th>`).
    TableCell,
    /// `display: table-row-group` (`<tbody>`).
    TableRowGroup,
    /// `display: table-header-group` (`<thead>`).
    TableHeaderGroup,
    /// `display: table-footer-group` (`<tfoot>`).
    TableFooterGroup,
    /// `display: table-caption` (`<caption>`).
    TableCaption,
    /// `display: table-column` (`<col>`).
    TableColumn,
    /// `display: table-column-group` (`<colgroup>`).
    TableColumnGroup,
}

/// CSS `box-sizing`: whether a specified `width`/`height` includes padding+border (`border-box`)
/// or just the content (`content-box`, the initial value). Not inherited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BoxSizing {
    #[default]
    ContentBox,
    BorderBox,
}

/// CSS `visibility`. Inherits. `hidden`/`collapse` keep the box in layout but hide its own content
/// (a descendant can opt back in with `visibility: visible`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Visibility {
    #[default]
    Visible,
    Hidden,
    Collapse,
}

/// CSS `position`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

/// CSS `float`. `none` = in normal flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Float {
    #[default]
    None,
    Left,
    Right,
}

/// CSS `clear`: which side(s) a block moves below earlier floats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Clear {
    #[default]
    None,
    Left,
    Right,
    Both,
}

/// The *specified* value of an inset longhand (`top`/`right`/`bottom`/`left`), retained so the
/// CSSOM "resolved value" algorithm can be applied at `getComputedStyle` time. Absolute lengths
/// (incl. `em`/`rem`) are absolutized to px during the cascade; percentages and `calc()` mixing a
/// percentage are kept symbolic because their basis (the containing block) isn't known until then.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InsetValue {
    /// `auto` (or unset).
    Auto,
    /// An absolute length, already resolved to CSS px.
    Length(f32),
    /// A percentage, stored as the raw number (e.g. `10%` → `10.0`).
    Percent(f32),
    /// `calc()` mixing a percentage and a length: `pct`% of the basis plus `px` px.
    Calc { pct: f32, px: f32 },
    /// Two (percentage, px) sums whose ordering depends on the inset axis.
    Compare {
        minimum: bool,
        terms: [(f32, f32); 2],
    },
}

impl InsetValue {
    /// Serialize the *specified* value as CSSOM would for a box-less / percentage-preserving case.
    pub fn serialize_specified(&self) -> String {
        match self {
            InsetValue::Auto => "auto".to_string(),
            InsetValue::Length(v) => px(*v),
            InsetValue::Percent(p) => format!("{}%", num(*p)),
            InsetValue::Compare { minimum, terms } => {
                let name = if *minimum { "min" } else { "max" };
                let [a, b] = terms.map(|(pct, length)| {
                    if pct == 0. {
                        px(length)
                    } else if length == 0. {
                        format!("{}%", num(pct))
                    } else {
                        let sign = if length < 0. { "-" } else { "+" };
                        format!("{}% {sign} {}", num(pct), px(length.abs()))
                    }
                });
                format!("{name}({a}, {b})")
            }
            // calc() with a percentage serializes in canonical form.
            InsetValue::Calc { pct, px: l } => {
                if *l == 0.0 {
                    format!("calc({}%)", num(*pct))
                } else if *l > 0.0 {
                    format!("calc({}% + {}px)", num(*pct), num(*l))
                } else {
                    format!("calc({}% - {}px)", num(*pct), num(-*l))
                }
            }
        }
    }

    /// Resolve to a used px length given the percentage `basis` (the containing-block extent on the
    /// relevant axis). `Auto` yields `None`.
    pub fn resolve_px(&self, basis: f32) -> Option<f32> {
        match self {
            InsetValue::Auto => None,
            InsetValue::Length(v) => Some(*v),
            InsetValue::Percent(p) => Some(p / 100.0 * basis),
            InsetValue::Calc { pct, px: l } => Some(pct / 100.0 * basis + l),
            InsetValue::Compare { minimum, terms } => {
                let [a, b] = terms.map(|(pct, px)| pct / 100. * basis + px);
                Some(if *minimum { a.min(b) } else { a.max(b) })
            }
        }
    }
}

/// Flex container main-axis direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

/// Flex container wrapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexWrap {
    NoWrap,
    Wrap,
    WrapReverse,
}

/// Main-axis distribution of flex items / cross-axis distribution of flex lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JustifyContent {
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// Cross-axis alignment of flex items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignItems {
    Stretch,
    FlexStart,
    FlexEnd,
    Center,
    /// `baseline` / `first baseline`.
    Baseline,
    /// `last baseline`.
    LastBaseline,
}

/// Per-item cross-axis alignment override.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignSelf {
    Auto,
    Stretch,
    FlexStart,
    FlexEnd,
    Center,
    /// `baseline` / `first baseline`.
    Baseline,
    /// `last baseline`.
    LastBaseline,
}

/// A minmax() endpoint whose used size can depend on the grid container.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TrackBound {
    Auto,
    MinContent,
    MaxContent,
    Length(InsetValue),
    Flex(f32),
}

impl TrackBound {
    pub(crate) fn css(self) -> String {
        match self {
            Self::Auto => "auto".into(),
            Self::MinContent => "min-content".into(),
            Self::MaxContent => "max-content".into(),
            Self::Flex(f) => format!("{}fr", num(f)),
            Self::Length(value) => value.serialize_specified(),
        }
    }
}

/// A grid track size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TrackSize {
    /// Font-relative width, with a fallback for hosts without a text measurer.
    Ch {
        count: f32,
        fallback: f32,
    },
    /// minmax(<length>, auto)
    MinAuto(f32),
    /// minmax(<length>, min-content)
    MinIntrinsic(f32),
    /// minmax(<length>, max-content)
    MaxIntrinsic(f32),
    /// minmax(min-content, <length>)
    MinContentCapped(f32),
    /// minmax(max-content, <length>)
    MaxContentCapped(f32),
    /// minmax(max-content, <flex>)
    MaxContentFr(f32),
    MaxContent,
    MinContent,
    /// minmax(0, <length>)
    Capped(f32),
    /// A length-percentage with a fixed offset.
    Calc {
        pct: f32,
        offset: f32,
    },
    FitContentPct {
        pct: f32,
        offset: f32,
    },
    /// Bounds awaiting a percentage basis or intrinsic measurement.
    MinMax(TrackBound, TrackBound),
    /// minmax(<length>, <length>) with a nonzero minimum.
    FixedRange(f32, f32),
    /// minmax(auto, <length>)
    AutoCapped(f32),
    /// fit-content(<length>), capped by the item's max-content contribution.
    FitContent(f32),
    Px(f32),
    Fr(f32),
    /// minmax(<length>, <flex>)
    MinFr(f32, f32),
    Pct(f32),
    Auto,
    AutoRepeatFill(f32),
    AutoRepeatFit(f32),
    AutoRepeatMinFr {
        fit: bool,
        min: f32,
        fr: f32,
    },
    /// Empty auto-fit track after placement. Unlike a 0px track it has no gutter.
    Collapsed,
}

/// A grid line placement: `(start_line, GridSpan)`. Lines are 1-based as in CSS.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridPlacement {
    /// 1-based start line (`None` = auto-place).
    pub start: Option<i32>,
    /// `span N` on the start side of a placement like `span 2 / 4`.
    pub start_span: Option<i32>,
    /// End placement.
    pub end: GridEnd,
}

/// The end side of a grid placement.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GridEnd {
    /// Auto (single cell unless a span widens it).
    Auto,
    /// An explicit 1-based end line.
    Line(i32),
    /// Span N tracks from the start.
    Span(i32),
}

impl Default for GridPlacement {
    fn default() -> Self {
        GridPlacement {
            start: None,
            start_span: None,
            end: GridEnd::Auto,
        }
    }
}

/// CSS `direction` (inline base direction). Inherited.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Direction {
    Ltr,
    Rtl,
}

/// Inherited CSS writing mode. Logical alignment and edges use the same axis directions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WritingMode {
    HorizontalTb,
    VerticalRl,
    VerticalLr,
    SidewaysLr,
    SidewaysRl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextOrientation {
    #[default]
    Mixed,
    Upright,
    Sideways,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextCombineUpright {
    #[default]
    None,
    All,
    Digits(u8),
}

impl TextCombineUpright {
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim().to_ascii_lowercase();
        match value.as_str() {
            "none" => Some(Self::None),
            "all" => Some(Self::All),
            "digits" => Some(Self::Digits(2)),
            _ => {
                let rest = value.strip_prefix("digits")?;
                // A sign starts a number token even without separating whitespace.
                if !rest.starts_with(['+', ' ', '\t', '\n', '\r', '\x0c']) {
                    return None;
                }
                let suffix = rest.trim();
                let count = if let Some(expr) = suffix.strip_prefix("calc(") {
                    // The digits grammar requires integer operands, including
                    // inside a calculation. A decimal or exponent is a number.
                    if expr.contains(['.', 'e']) {
                        return None;
                    }
                    let result = math::number(suffix)?;
                    if result.fract() != 0. {
                        return None;
                    }
                    result as u8
                } else {
                    suffix.parse().ok()?
                };
                (2..=4).contains(&count).then_some(Self::Digits(count))
            }
        }
    }
}

impl WritingMode {
    pub fn block_reversed(self) -> bool {
        matches!(self, Self::VerticalRl | Self::SidewaysRl)
    }

    pub fn inline_reversed(self, dir: Direction) -> bool {
        (dir == Direction::Rtl) ^ (self == Self::SidewaysLr)
    }

    /// The physical edges (block-start, inline-start) for this writing mode + `direction`.
    pub fn start_edges(self, dir: Direction) -> (EdgeSide, EdgeSide) {
        let rtl = self.inline_reversed(dir);
        match self {
            WritingMode::HorizontalTb => (
                EdgeSide::Top,
                if rtl { EdgeSide::Right } else { EdgeSide::Left },
            ),
            WritingMode::VerticalLr | WritingMode::SidewaysLr => (
                EdgeSide::Left,
                if rtl { EdgeSide::Bottom } else { EdgeSide::Top },
            ),
            WritingMode::VerticalRl | WritingMode::SidewaysRl => (
                EdgeSide::Right,
                if rtl { EdgeSide::Bottom } else { EdgeSide::Top },
            ),
        }
    }
}

/// Authored underline geometry in CSS pixels. None keeps the automatic value.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct UnderlineStyle {
    /// A line propagated from an ancestor stays on its original baseline.
    pub propagated: bool,
    pub offset: Option<f32>,
    pub thickness: Option<f32>,
    pub color: Option<Rgba>,
}

/// The computed style for a single element.
#[derive(Debug, Clone, PartialEq)]
pub struct ComputedStyle {
    /// Canonical computed values for CSSOM-facing properties that do not yet affect layout.
    pub extra_properties: HashMap<String, String>,
    /// Candidate styles for named position fallbacks, evaluated only on overflow.
    pub position_tries: Option<Arc<[ComputedStyle]>>,
    /// Named fallback for an anchored container with definite geometry.
    pub anchored_fallback: Option<Arc<str>>,
    /// `direction` / `writing-mode` (both inherited); used for the CSSOM resolved value of insets.
    pub direction: Direction,
    pub writing_mode: WritingMode,
    pub text_orientation: TextOrientation,
    pub text_combine_upright: TextCombineUpright,
    /// Text color (r, g, b).
    pub color: (u8, u8, u8),
    pub color_alpha: u8,
    /// Background color, if any (r, g, b). `None` means transparent.
    pub background_color: Option<(u8, u8, u8)>,
    /// Alpha (0..=255) of `background_color`. Forced colors replaces the RGB with Canvas but keeps
    /// this alpha, so a translucent background stays translucent.
    pub background_alpha: u8,
    /// Whether `background-color` was authored as `currentColor`; it then follows the element's
    /// (possibly forced) `color` rather than a value frozen at cascade time.
    pub bg_is_currentcolor: bool,
    /// A visited link in forced colors mode. `color`/`border_color` keep LinkText (so getComputedStyle
    /// can't leak visited state — a privacy requirement); the painter maps that LinkText to VisitedText.
    pub visited_link: bool,
    /// `forced-color-adjust`: when `true` (the `none`/`preserve-parent-color` keywords), this
    /// element opts out of the forced-colors system-color override.
    pub forced_color_adjust_off: bool,
    /// Whether `font-variant-emoji` is the `emoji` keyword (inherited). In forced colors mode every
    /// other value computes to `text`; `emoji` is preserved.
    pub font_variant_emoji_emoji: bool,
    /// `accent-color` (inherited): `None` = `auto`; `Some((rgb, is_system_color))` for a set color.
    /// In forced colors mode it computes to `auto` unless it's a system color or forced-color-adjust
    /// is none.
    pub accent_color: Option<((u8, u8, u8), bool)>,
    /// The author `(color, background_color, border_color)` captured before the forced-colors
    /// override replaced them. `Some` only on elements the override touched. Lets `computedStyleMap`
    /// report the *computed* value (forced colors apply at used-value time, not computed-value time).
    pub pre_forced: Option<((u8, u8, u8), Option<(u8, u8, u8)>, (u8, u8, u8))>,
    /// Whether `color` was set to an explicit color value on this element (not `inherit` /
    /// `currentColor` / `unset` / `initial`). A `forced-color-adjust:none` element keeps an explicit
    /// color, but an inherited one still follows the forced ancestor (so `currentColor` resolves to
    /// the forced color even inside a `none` subtree).
    pub color_explicit: bool,
    /// Whether `color` (inherited), `background-color`, and `border-color` were authored with a CSS
    /// *system color* keyword. Forced colors preserves author system colors rather than re-mapping
    /// them.
    pub color_is_system: bool,
    pub bg_is_system: bool,
    pub border_is_system: bool,
    /// Whether SVG `fill`/`stroke` were authored as `currentColor` (inherited). They then follow the
    /// element's (possibly forced) `color` at paint time rather than a value frozen at cascade time.
    pub svg_fill_current: bool,
    pub svg_stroke_current: bool,
    /// Author-declared colors for properties the engine doesn't otherwise model (fill, stroke,
    /// flood/lighting/stop-color, column-rule-color, text-decoration-color, the -webkit-* emphasis/
    /// tap colors). Lazily allocated (rare). Keyed by the kebab-case property name.
    pub extra_colors: Option<Box<std::collections::HashMap<String, Rgba>>>,
    /// Font size in pixels.
    pub font_size: f32,
    /// The medium keyword follows the generic family across inheritance.
    pub font_size_medium: bool,
    /// Whether relative keywords should follow the absolute keyword steps.
    pub font_size_keyword: bool,
    /// The specified `font-family` list, serialized to CSSOM canonical form (quoting normalized).
    /// `None` = the UA/initial default (reported as the empty string). Inherited.
    pub font_family: Option<String>,
    /// Computed CSS weight, independent of the weights installed for the selected family.
    pub font_weight: f32,
    pub italic: bool,
    pub text_align: TextAlign,
    /// Layout is suppressed by this element or an ancestor with `display: none`.
    pub display_none: bool,
    /// Whether this element participates in block flow (`display: block`) vs inline.
    /// Derived from [`display`](Self::display); kept for existing readers.
    pub display_block: bool,
    /// Hypothetical outer display for absolute positioning, before blockification.
    pub static_position_block: bool,
    /// The full display mode. Drives layout dispatch.
    pub display: Display,
    /// Canonical display spelling when the formatting context alone loses information.
    pub display_detail: Option<&'static str>,
    /// Nearest box-generating ancestor, for blockification across display:contents.
    pub box_parent_display: Display,
    /// Writing mode of the nearest ancestor that generates a box.
    pub box_parent_writing_mode: WritingMode,
    /// CSS `box-sizing`: whether `width`/`height` include padding+border. Not inherited.
    pub box_sizing: BoxSizing,
    /// CSS `visibility`. Inherited.
    pub visibility: Visibility,
    /// Legacy CSS clip rectangle, in top/right/bottom/left order. None edges are auto.
    pub clip_rect: Option<Box<[Option<f32>; 4]>>,
    /// CSS `position`. Not inherited.
    pub position: Position,
    /// CSS `float`. Not inherited.
    pub float: Float,
    /// CSS `clear`. Not inherited.
    pub clear: Clear,
    /// Inset `top` in px (`None` = auto). Percentages unsupported (stored as None).
    pub top: Option<f32>,
    pub right: Option<f32>,
    pub bottom: Option<f32>,
    pub left: Option<f32>,
    /// *Specified* inset values (px-absolutized lengths, plus symbolic percentages/`calc()` and
    /// `auto`), retained for the CSSOM resolved-value algorithm. Mirror the order above.
    pub top_spec: InsetValue,
    pub right_spec: InsetValue,
    pub bottom_spec: InsetValue,
    pub left_spec: InsetValue,
    /// Stacking `z-index` (`None` = auto), used for positioned sibling paint ordering.
    pub z_index: Option<i32>,
    /// Explicit content `width` in px (`None` = auto/percentage; see `width_pct`).
    pub width: Option<f32>,
    /// Explicit content `height` in px (`None` = auto/percentage; see `height_pct`).
    pub height: Option<f32>,
    /// `width` as a fraction (`50%` → `0.5`) when specified as a percentage; resolved against the
    /// containing block's content width in layout. `None` unless `width` is a percentage.
    pub width_pct: Option<f32>,
    /// Pixel term of a percentage-based calc() width.
    pub width_pct_offset: f32,
    /// Percentage comparisons need the containing block before selecting a branch.
    pub width_math: Option<Box<str>>,
    /// Font-relative counts resolved using the selected face at layout time.
    pub width_ch: Option<f32>,
    pub height_ch: Option<f32>,
    pub min_height_ch: Option<f32>,
    pub max_height_ch: Option<f32>,
    pub max_width_ch: Option<f32>,
    pub margin_ch: [f32; 4],
    pub padding_ch: [f32; 4],
    pub border_ch: [f32; 4],
    /// Percentage points, in top, right, bottom, left order.
    pub margin_pct: [Option<f32>; 4],
    pub margin_math: Option<Box<math::MarginExpressions>>,
    /// `height` as a fraction; resolved against the containing block's (definite) content height.
    pub height_pct: Option<f32>,
    /// Pixel term of a percentage-based calc() height.
    pub height_pct_offset: f32,
    /// Whether CSS explicitly supplied each size, including `auto`. Replaced elements use this to
    /// distinguish CSS `height:auto` from a missing declaration that may use the HTML attribute.
    pub width_authored: bool,
    pub width_min_content: bool,
    pub width_fit_content: bool,
    pub width_max_content: bool,
    pub height_max_content: bool,
    pub height_authored: bool,
    /// Physical intrinsic-size substitutes used when size containment suppresses an axis.
    pub contain_intrinsic_width: Option<f32>,
    pub contain_intrinsic_height: Option<f32>,
    /// Whether `contain` applies physical width/height size containment. `content-visibility:
    /// hidden` also suppresses both axes and uses the same substitutes.
    pub contain_width: bool,
    /// Nearest definite size query container, in physical CSS pixels.
    pub query_size: (Option<f32>, Option<f32>),
    pub query_containers: Option<Arc<QueryContainer>>,
    pub contain_height: bool,
    /// Whether `aspect-ratio` specifies a ratio (not just `auto`). Used for the CSSOM resolved value
    /// of `min-width`/`min-height: auto`, which stays `auto` when a box has a preferred aspect ratio.
    pub aspect_ratio_set: bool,
    /// Preferred width / height ratio and whether `auto` requests a replaced element's natural
    /// ratio instead of the supplied fallback ratio.
    pub aspect_ratio: Option<f32>,
    pub aspect_ratio_auto: bool,
    /// `min-width` constraint (`None` = 0/unset). Resolved against the containing block in layout.
    pub min_width: Option<SizeConstraint>,
    /// `max-width` constraint (`None`/`none` = no maximum).
    pub max_width: Option<SizeConstraint>,
    /// `min-height` constraint (`None` = 0/unset).
    pub min_height: Option<SizeConstraint>,
    /// `max-height` constraint (`None`/`none` = no maximum).
    pub max_height: Option<SizeConstraint>,
    /// Margin thicknesses (px). Not inherited. `auto` margins resolve to 0 here; see `margin_auto`.
    pub margin: Edges,
    /// A UA top margin eligible for suppression at the start of a quirks body or cell.
    pub quirky_margin_top: bool,
    /// A default paragraph margin that can be discarded at a quirks cell's end.
    pub quirky_margin_bottom: bool,
    /// Which margins were specified as `auto` ([top, right, bottom, left]) — needed for the layout to
    /// resolve them (centering / over-constrained boxes) and for `getComputedStyle`'s used value.
    pub margin_auto: [bool; 4],
    /// Padding thicknesses (px). Not inherited.
    pub padding: Edges,
    /// Fractions of the containing inline size, resolved during layout.
    pub padding_pct: Edges,
    /// Border *widths* (px). Not inherited.
    pub border: Edges,
    /// Specified widths survive a none/hidden style until another declaration
    /// makes the edge visible. Sides follow CSS top, right, bottom, left order.
    pub specified_border_widths: Edges,
    pub border_styles: [BorderStyle; 4],
    /// TRBL bits for sides whose computed color remains currentColor.
    pub border_current: u8,
    /// Border color (r, g, b).
    pub border_color: (u8, u8, u8),
    /// Overrides for transparent and independently colored edges in TRBL order.
    pub border_colors: Option<[Rgba; 4]>,
    /// Whether `overflow` (x or y) is anything other than `visible` (i.e. `hidden`/`scroll`/`auto`/
    /// `clip`). Such a box is a *scroll container* / scrollport — the containing block against which a
    /// `position: sticky` descendant's inset percentages resolve (CSSOM resolved value). Not inherited.
    pub overflow_scrollport: bool,
    /// Authored vertical scrollbar width and horizontal scrollbar height.
    pub scrollbar_dimensions: [Option<f32>; 2],

    // --- Table properties ---
    /// `border-collapse` (`separate` default | `collapse`). On a `display: table`, `Collapse`
    /// switches the layout to the collapsed-borders model (cells flush, single shared edge lines).
    /// Inherits (per CSS — it's set on the table and read by its cells in layout/paint).
    pub border_collapse: BorderCollapse,
    /// `border-spacing` in px (the gap between adjacent cells in the separated-borders model).
    /// Inherits. Ignored when `border_collapse == Collapse`.
    pub border_spacing: f32,
    /// Second length, when specified. Otherwise both axes use border_spacing.
    pub border_spacing_y: Option<f32>,

    // --- Flex container properties ---
    pub flex_direction: FlexDirection,
    pub flex_wrap: FlexWrap,
    pub justify_content: JustifyContent,
    /// Canonical computed content-distribution values; layout uses the compact enum alongside them.
    pub justify_content_css: String,
    pub align_items: AlignItems,
    /// Canonical computed `align-items` value. Kept separately because layout folds values such as
    /// `safe end` / `self-start` into its smaller alignment enum.
    pub align_items_css: String,
    /// Canonical computed `justify-items` value (including `legacy left|center|right`).
    pub justify_items: String,
    /// Cross-axis distribution of flex lines (multi-line). `None` = default (stretch-ish).
    pub align_content: Option<JustifyContent>,
    pub align_content_css: String,

    // --- Flex item properties ---
    pub flex_grow: f32,
    pub flex_shrink: f32,
    /// Flex basis in px (`None` = auto).
    pub flex_basis: Option<f32>,
    /// Flex basis as a fraction of the container's main size (from a percentage `flex-basis`/`flex`),
    /// resolved in layout. `None` unless a percentage was given. Takes effect when `flex_basis` (px)
    /// is `None`.
    pub flex_basis_pct: Option<f32>,
    /// Canonical computed `flex-basis`, including intrinsic keywords and percentage-bearing calc().
    pub flex_basis_css: String,
    pub align_self: AlignSelf,
    /// Canonical computed self-alignment values; layout folds these into `align_self` where needed.
    pub align_self_css: String,
    pub justify_self: String,
    pub order: i32,

    // --- Gaps (flex & grid) ---
    /// Layout uses zero for normal flex/grid gaps. CSSOM distinguishes
    /// that keyword from a specified zero length.
    pub row_gap_normal: bool,
    pub column_gap_normal: bool,
    pub row_gap: f32,
    pub column_gap: f32,
    /// Row and column gap fractions. None distinguishes normal from an explicit zero on subgrids.
    pub gap_fractions: [Option<f32>; 2],

    // --- Multi-column layout ---
    /// `column-count` (from `column-count` or the `columns` shorthand). `None` = `auto`.
    pub column_count: Option<u32>,
    pub column_width: Option<f32>,
    /// `break-before: column` — this box starts a new column.
    pub break_before_column: bool,
    /// `break-after: column` — the next sibling starts a new column.
    pub break_after_column: bool,
    /// `column-span: all` — this box spans all columns (full width) and resets the column flow.
    pub column_span_all: bool,
    /// `caption-side: bottom` — a table caption rendered below the grid instead of above.
    pub caption_side_bottom: bool,

    // --- Grid container properties ---
    /// The grid formatting context packs items along the untracked axis.
    pub grid_lanes: bool,
    /// None means infinite. Auto is the initial one-em tie threshold.
    pub fit_tolerance: Option<InsetValue>,
    pub grid_patterns: [Option<Arc<crate::GridPattern>>; 2],
    pub grid_template_columns: Vec<TrackSize>,
    pub grid_areas: Option<Arc<GridAreas>>,
    pub grid_template_rows: Vec<TrackSize>,
    pub grid_auto_rows: Vec<TrackSize>,
    pub grid_auto_columns: Vec<TrackSize>,

    // --- Grid item placement ---
    pub grid_column: Option<GridPlacement>,
    pub grid_row: Option<GridPlacement>,

    // --- Text / typography extras ---
    /// Resolved `line-height` in px (`None` = use the font metric default). Inherits.
    pub line_height: Option<f32>,
    /// Unitless values inherit as a ratio, even through a zero-sized font.
    pub line_height_ratio: Option<f32>,
    pub line_height_ch: Option<f32>,
    /// `-webkit-line-clamp` line count (`None` = unset). Truncates the box to N lines; here used so a
    /// clamped box's *last* baseline comes from its Nth line rather than its true final line.
    pub line_clamp: Option<u32>,
    /// `text-transform`. Inherits.
    pub text_transform: TextTransform,
    /// `letter-spacing` in px added per character (0 = normal). Inherits.
    pub letter_spacing: f32,
    pub word_spacing: f32,
    /// First-line indentation. Descendants inherit percentages before layout resolves them.
    pub text_indent: InsetValue,
    /// `white-space` processing mode (collapse vs preserve spaces/newlines). Inherits.
    pub white_space: WhiteSpace,
    /// `word-break` soft-wrap opportunity policy (whether CJK may break, whether every character
    /// may). Inherits.
    pub word_break: WordBreak,
    /// `list-style-type` marker style for `display: list-item` boxes (`ul`/`ol`/`li`). Inherits.
    pub list_style_type: ListStyleType,

    // --- Paint extras ---
    /// `text-decoration` underline flag. Inherits.
    pub underline: bool,
    /// Underline established by an ancestor. Propagates through inline content
    /// independently of this element's computed text-decoration-line.
    pub propagated_underline: Option<UnderlineStyle>,
    pub underline_style: UnderlineStyle,
    /// `text-decoration` line-through flag. Inherits.
    pub line_through: bool,
    /// `text-decoration` overline flag (line above the text). Inherits.
    pub overline: bool,
    /// `vertical-align` for inline-level boxes. Drives `sub`/`super` baseline shifts. Not inherited.
    pub vertical_align: VerticalAlign,
    /// `opacity` in 0.0..=1.0 (1.0 = fully opaque). Not inherited (composited per-box).
    pub opacity: f32,
    /// Uniform `border-radius` in px (0 = square corners). Not inherited.
    pub border_radius: f32,
    /// Uniform percentage radius as a 0..1 fraction, resolved from the box dimensions at paint.
    pub border_radius_pct: Option<f32>,
    /// Nonuniform circular radii, clockwise from top left, in pixels.
    pub corner_radii: Option<[f32; 4]>,
    /// A `background-image` gradient (linear/radial), if any. `None` = no gradient. Painted as the
    /// box's background fill (over any solid `background-color`). Not inherited.
    pub background_gradient: Option<Gradient>,
    /// A `background-image: url(...)` source, resolved to an absolute URL against the correct base
    /// (the stylesheet base for a rule, the document base for an inline style). `None` = no image
    /// url. Reported by `getComputedStyle` as the CSSOM resolved value. Not inherited.
    pub background_image_url: Option<String>,
    /// `background-size` for the image url (gradients ignore it). Not inherited.
    pub background_size: BgSize,
    /// `background-repeat` for the image url. Not inherited.
    pub background_repeat: BgRepeat,
    /// `background-position` as (x, y) components (px/percentage; default top-left `0% 0%`). Not
    /// inherited.
    pub background_position: (BgLen, BgLen),
    /// `box-shadow` layers (outer + inset), painted back-to-front. Empty = none. Not inherited.
    pub box_shadows: Vec<BoxShadow>,
    /// Uniform outline painted outside the border without affecting layout.
    pub outline: Option<(f32, Rgba)>,
    /// Width and color survive a temporarily invisible outline.
    pub outline_width: f32,
    pub outline_color: Option<Rgba>,
    pub outline_style: &'static str,
    pub outline_offset: f32,
    pub text_shadows: Option<std::sync::Arc<[BoxShadow]>>,
    /// A composed 2D affine `transform` `[a b c d e f]` (maps (x,y)→(a*x+c*y+e, b*x+d*y+f)),
    /// expressed in the box's local coordinate space *before* origin adjustment. `None` = identity
    /// (no transform). A paint-time remap only; does not affect layout. Not inherited.
    pub transform: Option<[f32; 6]>,
    /// Contributions of border-box width and height to (dx, dy), in column-major order.
    pub transform_percent: [f32; 4],
    /// Individual 2D translation, x/y pixels followed by border-box fractions.
    pub translate: Option<[f32; 4]>,
    /// Pivot for the transform, resolved against the border box.
    pub transform_origin: TransformOrigin,

    /// A `mask-image` / `mask` / `-webkit-mask` source (the icon technique), if any. `None` = no
    /// mask. When set, the painter composites the box's background/content only through the mask's
    /// opaque pixels. Not inherited.
    pub mask_image: Option<MaskImage>,
    /// Gradient alpha mask for the element and its descendants.
    pub mask_gradient: Option<Box<Gradient>>,

    /// The resolved `content` string for a generated pseudo-element box. `None` for ordinary
    /// elements and for pseudo-elements whose `content` is `none`/`normal`/unsupported (no box).
    pub content: Option<String>,
    /// Byte offsets in resolved generated text and their replacement URLs, in source order.
    pub generated_images: Box<[(usize, String)]>,
    /// Foreground of the placeholder, independent of the field value.
    pub placeholder_color: Option<Rgba>,
    /// Style for the first typographic letter, applied when building inline runs.
    pub first_letter: Option<Box<ComputedStyle>>,
    pub first_line_height: Option<f32>,
    pub first_line_font: Option<std::sync::Arc<FirstLineFont>>,
    /// Applied after line breaking to text inheriting the block foreground.
    pub first_line_color: Option<Rgba>,
    pub first_line_background: Option<Rgba>,
    pub first_line_align: VerticalAlign,
    /// Present for modal dialogs, including a transparent backdrop.
    pub modal_backdrop: Option<Rgba>,
    pub fullscreen: bool,
    pub absolute_backdrop: bool,
    /// Computed style of the `::before` pseudo-element, set only when a matching `::before` rule
    /// supplied a `content`. Boxed to keep `ComputedStyle` small. Inherits from this element.
    pub before: Option<Box<ComputedStyle>>,
    /// Generated boxes for a scroll container and its marked descendants.
    pub scroll_buttons: Option<Box<[Option<Box<ComputedStyle>>; 4]>>,
    pub marker_group: Option<Box<ComputedStyle>>,
    pub scroll_marker: Option<Box<ComputedStyle>>,
    pub current_marker: Option<Box<ComputedStyle>>,
    /// Normal and current styles of a generated column marker.
    pub column_snap_align: Option<Box<str>>,
    pub column_markers: Option<Box<[Option<Box<ComputedStyle>>; 2]>>,
    /// Computed style of the `::after` pseudo-element (see [`before`](Self::before)).
    pub after: Option<Box<ComputedStyle>>,

    /// The CSS `color-scheme` value for this element. Inherits (initial `Normal`). Only the
    /// root's value is used — [`cascade`] reads it off `<html>` (falling back to `<body>` /
    /// `<meta name="color-scheme">`) and combines it with the OS appearance to decide whether the
    /// page opts into a dark UA canvas/text (see [`ColorScheme::resolves_dark`] and
    /// [`root_used_scheme_dark`]).
    pub color_scheme: ColorScheme,

    /// This element's resolved custom properties (`--name` -> value), case-sensitive. Populated
    /// from the cascade's `var` environment so `getComputedStyle(el).getPropertyValue("--x")`
    /// can read them. Not enumerated by [`property_names`](Self::property_names).
    ///
    /// Stored behind an [`Arc`] so the (often large — hundreds of entries on token-heavy sites
    /// like wikipedia.org) inherited environment is shared, not deep-cloned, across the ~99% of
    /// elements that declare no custom property of their own. The cascade only allocates a new map
    /// when an element actually changes the environment (copy-on-write).
    pub custom_props: Arc<HashMap<String, String>>,
}

/// Parsed CSS `color-scheme` value. The property lists the schemes a page supports; the browser
/// then picks one (here, light vs dark) for UA-rendered surfaces (canvas background, default text).
/// We model only the three states our UA theming cares about; the `only` keyword and any unknown
/// custom idents are ignored (they don't change which of light/dark we can pick).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorScheme {
    /// `normal` or unset — no opt-in; UA renders light.
    #[default]
    Normal,
    /// `light` (only light supported) — always light.
    Light,
    /// `dark` (only dark supported) — always dark.
    Dark,
    /// `light dark` / `dark light` (both supported) — follow the OS appearance.
    LightDark,
}

impl ColorScheme {
    /// Resolve to a used scheme (true = dark) given the OS appearance (`os_dark`):
    /// `Dark` → dark; `Light`/`Normal` → light; `LightDark` → follow the OS.
    pub fn resolves_dark(self, os_dark: bool) -> bool {
        match self {
            ColorScheme::Dark => true,
            ColorScheme::Light | ColorScheme::Normal => false,
            ColorScheme::LightDark => os_dark,
        }
    }
}

/// Parse a CSS `color-scheme` value (lowercased). Accepts `normal`, and one or both of
/// `light`/`dark` in any order with an optional `only` keyword and unknown custom idents (both
/// ignored). Returns `None` for empty/`inherit`-like input so the caller keeps the existing value.
/// `normal` mixed with `light`/`dark` is treated as the light/dark selection (the keywords win).
pub(crate) fn parse_color_scheme(val: &str) -> Option<ColorScheme> {
    let mut light = false;
    let mut dark = false;
    let mut saw_any = false;
    for tok in val.split_whitespace() {
        saw_any = true;
        match tok {
            "light" => light = true,
            "dark" => dark = true,
            // `only`, `normal`, and unknown custom idents don't change which scheme we can pick.
            _ => {}
        }
    }
    if !saw_any {
        return None;
    }
    Some(match (light, dark) {
        (true, true) => ColorScheme::LightDark,
        (false, true) => ColorScheme::Dark,
        (true, false) => ColorScheme::Light,
        // Only `normal`/`only`/unknown idents → no light/dark opt-in.
        (false, false) => ColorScheme::Normal,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    /// Legacy HTML centering also positions tables within the block.
    LegacyCenter,
    /// HTML right alignment also positions descendant tables.
    LegacyRight,
    Start,
    End,
    Left,
    Center,
    Right,
}

impl TextAlign {
    /// Logical alignment inherits as a keyword. Resolve it in the direction of
    /// the block formatting the line, which can differ from its parent's.
    pub fn resolve(self, direction: Direction) -> Self {
        match (self, direction) {
            (Self::Start, Direction::Ltr) | (Self::End, Direction::Rtl) => Self::Left,
            (Self::Start, Direction::Rtl) | (Self::End, Direction::Ltr) => Self::Right,
            _ => self,
        }
    }
}

/// CSS `border-collapse`. `Separate` (default) keeps the classic spaced/double-bordered model;
/// `Collapse` makes adjacent cells share a single border edge (a clean single-line grid). Inherits
/// from the table down to its cells so the layout/painter can read it off any cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BorderCollapse {
    #[default]
    Separate,
    Collapse,
}

/// Vertical alignment for inline runs and table cells.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum VerticalAlign {
    #[default]
    Baseline,
    Raise(f32),
    /// Percentage of the element’s own line height.
    Percent(f32),
    TextTop,
    TextBottom,
    Sub,
    Super,
    Top,
    Middle,
    Bottom,
}

/// An RGBA color used by gradients and shadows (where alpha is significant, unlike the opaque
/// `(u8,u8,u8)` used elsewhere). Channels are 0..=255.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

/// A resolved gradient color stop: a color and its position as a 0..1 fraction of the gradient
/// line (distributed evenly when the author omits positions).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientStop {
    pub color: Rgba,
    /// Percentage component along the gradient line, as a 0.0..=1.0 fraction.
    pub pos: f32,
    /// Absolute component in CSS px, resolved against the actual gradient line during paint.
    pub px: f32,
}

/// A `background-image` gradient. Explicit percentage ellipses use box-relative radii and centers.
/// Other radial sizes fall back to a centered circle;
/// `repeating-linear-gradient` is treated as a plain `linear-gradient`.
#[derive(Debug, Clone, PartialEq)]
pub enum Gradient {
    /// Gradient-only background layers in CSS order, front to back.
    Layers(Vec<Gradient>),
    /// A linear gradient. `angle_deg` follows the CSS convention: 0deg = to top, 90deg = to
    /// right, 180deg = to bottom.
    Linear {
        angle_deg: f32,
        stops: Vec<GradientStop>,
    },
    /// Corner keywords require the painted box aspect ratio to resolve the axis.
    LinearCorner {
        right: bool,
        bottom: bool,
        stops: Vec<GradientStop>,
    },
    /// Clockwise turns from the upward ray through the box center.
    Conic { from: f32, stops: Vec<GradientStop> },
    /// Fractions of box width and height for the radii and center, respectively.
    Radial {
        stops: Vec<GradientStop>,
        ellipse: Option<([f32; 2], [f32; 2])>,
    },
}

/// How a `mask-image` is scaled to the box. Parsed from the `/ <size>` part of the `mask`
/// shorthand. `Contain`/`Cover` honor the mask's aspect ratio; `Stretch` (the default when no
/// size keyword is given) fits the mask to the border box. (Pixel sizes and `auto` collapse to
/// `Contain`, the common icon case.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MaskSize {
    /// Scale the mask to fit inside the border box, preserving aspect ratio (letterboxed).
    #[default]
    Contain,
    /// Scale the mask to cover the border box, preserving aspect ratio (cropped).
    Cover,
    /// Stretch the mask to exactly fill the border box (ignore aspect ratio).
    Stretch,
}

/// A resolved `mask-image` / `mask` / `-webkit-mask` source. Only the image `url(...)` source is
/// modeled (after `var()` resolution): a `data:` URL (percent-encoded or base64 SVG / raster) or a
/// same-origin relative/absolute URL the engine fetches like an `<img>`. `size` records the
/// `contain`/`cover` keyword; position is assumed `center` (the icon convention). Out of scope:
/// gradients-as-mask, multiple comma-separated images (first only), `mask-mode: luminance`,
/// `mask-composite`, and `<mask>`-element references — all treated as alpha masks / no-ops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaskImage {
    /// The image source `url(...)` contents, with surrounding quotes stripped and `var()` already
    /// resolved. Either a `data:` URL or a relative/absolute URL to fetch.
    pub url: String,
    /// How the mask is scaled to the box.
    pub size: MaskSize,
}

/// A `background-size`/`background-position` component: a pixel length, a percentage (stored as a
/// 0..1 fraction), or `auto`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BgLen {
    Auto,
    Px(f32),
    /// Percentage as a fraction (0.5 = 50%).
    Pct(f32),
    /// Percentage fraction plus a CSS pixel offset.
    Calc(f32, f32),
}

/// `background-size`.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum BgSize {
    /// Natural image size (`auto` / unset).
    #[default]
    Auto,
    /// Scale to cover the box, preserving aspect ratio (cropped).
    Cover,
    /// Scale to fit inside the box, preserving aspect ratio (letterboxed).
    Contain,
    /// Explicit per-axis size (px / percentage / `auto`).
    Exact(BgLen, BgLen),
    /// Comparisons involving percentages need the final positioning area.
    Calculated(std::sync::Arc<CalculatedBgSize>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct CalculatedBgSize {
    pub(crate) metrics: crate::math::Metrics,
    pub(crate) axes: [String; 2],
}

impl CalculatedBgSize {
    pub fn resolve(&self, width: f32, height: f32) -> (Option<f32>, Option<f32>) {
        let axis = |token: &str, basis| match token {
            "auto" => None,
            "0" => Some(0.),
            _ => self.metrics.length(token, Some(basis)).map(|v| v.max(0.)),
        };
        (axis(&self.axes[0], width), axis(&self.axes[1], height))
    }
}

/// `background-repeat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BgRepeat {
    #[default]
    Repeat,
    RepeatX,
    RepeatY,
    NoRepeat,
}

/// A resolved URL background layer, including the longhands that apply to it.
#[derive(Debug, Clone, PartialEq)]
pub struct BgImage {
    pub fixed: bool,
    pub lighten: bool,
    /// The image source url (quotes stripped, `var()` resolved): a `data:` URL or a URL to fetch.
    pub url: String,
    pub size: BgSize,
    pub repeat: BgRepeat,
    /// Position as (x, y) components (px / percentage). Default `0% 0%` (top-left). Pixel offsets are
    /// what CSS sprites use (e.g. `background-position: 0 -260px`).
    pub position: (BgLen, BgLen),
}

/// A single `box-shadow` layer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxShadow {
    /// Inner (`inset`) shadow vs outer (default).
    pub inset: bool,
    /// Horizontal offset (px).
    pub dx: f32,
    /// Vertical offset (px).
    pub dy: f32,
    /// Blur radius (px); 0 = hard edge.
    pub blur: f32,
    /// Spread radius (px); inflates (outer) / deflates (inset) the rect.
    pub spread: f32,
    /// Shadow color (rgba).
    pub color: Rgba,
}

/// CSS `text-transform`. Inherits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextTransform {
    None,
    Uppercase,
    Lowercase,
    Capitalize,
    MathAuto,
}

/// CSS math-auto substitutes just a single character, never part of a
/// multi-letter identifier. The Greek capital theta symbol occupies the
/// gap at U+03A2, and italic h lives in Letterlike Symbols.
pub fn math_auto(s: &str) -> Option<char> {
    let mut chars = s.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    char::from_u32(match c {
        'h' => 0x210e,
        'A'..='Z' => 0x1d434 + (c as u32 - 'A' as u32),
        'a'..='z' => 0x1d44e + (c as u32 - 'a' as u32),
        'ı' => 0x1d6a4,
        'ȷ' => 0x1d6a5,
        'Α'..='Ρ' | 'Σ'..='Ω' => 0x1d6e2 + (c as u32 - 0x391),
        'ϴ' => 0x1d6f3,
        '∇' => 0x1d6fb,
        'α'..='ω' => 0x1d6fc + (c as u32 - 0x3b1),
        '∂' => 0x1d715,
        'ϵ' => 0x1d716,
        'ϑ' => 0x1d717,
        'ϰ' => 0x1d718,
        'ϕ' => 0x1d719,
        'ϱ' => 0x1d71a,
        'ϖ' => 0x1d71b,
        _ => return None,
    })
}

/// CSS `white-space` processing mode. Inherits. Controls whitespace collapsing and whether the
/// source newlines / spaces are preserved by layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WhiteSpace {
    /// Collapse runs of whitespace to a single space; newlines are whitespace; wrap as needed.
    #[default]
    Normal,
    /// Collapse whitespace but never wrap (single line).
    Nowrap,
    /// Preserve spaces and newlines; do NOT wrap (newlines are forced breaks).
    Pre,
    /// Preserve spaces and newlines; DO wrap long lines too.
    PreWrap,
    /// Preserve spaces, count them at line ends, and allow wrapping after each.
    BreakSpaces,
    /// Collapse runs of spaces/tabs (like `normal`) but preserve newlines as forced breaks.
    PreLine,
}

impl WhiteSpace {
    /// Whether runs of spaces are preserved (not collapsed) under this mode.
    pub fn preserves_spaces(self) -> bool {
        matches!(
            self,
            WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces
        )
    }
    /// Whether `\n` in the source is a forced line break under this mode.
    pub fn preserves_newlines(self) -> bool {
        matches!(
            self,
            WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces | WhiteSpace::PreLine
        )
    }
}

/// CSS `word-break`: which soft-wrap opportunities exist *within* a word. Inherits.
///
/// Only the opportunities differ between these; the line-breaking algorithm proper (UAX #14, in
/// `layout::linebreak`) still decides which pairs of characters may be separated, so e.g. `break-all`
/// does not license a break before a closing bracket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WordBreak {
    /// Break at ordinary opportunities: between words, and between ideographs (CJK text has no
    /// spaces, so this is the only thing that keeps it inside its container).
    #[default]
    Normal,
    /// Break between *any* two characters, including within Latin words. Used to force long
    /// unbreakable strings to wrap.
    BreakAll,
    /// Never break between ideographs — CJK runs behave like a single unbreakable word, and only
    /// spaces and explicit opportunities remain. The inverse of `normal` for CJK.
    KeepAll,
}

/// CSS `list-style-type`: the marker drawn before a `display: list-item` box. Inherits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListStyleType {
    /// A filled bullet `•` (the `ul` default).
    #[default]
    Disc,
    /// A hollow bullet `◦`.
    Circle,
    /// A filled square `▪`.
    Square,
    /// `1.`, `2.`, `3.` … (the `ol` default).
    Decimal,
    DisclosureOpen,
    DisclosureClosed,
    /// No marker.
    None,
}

/// A length that may be a fixed px value or a percentage of the containing block. Used for
/// min/max sizing constraints so percentages can be resolved in layout (like `width`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SizeConstraint {
    /// A resolved pixel value.
    Px(f32),
    /// A percentage of the containing block's size (0..=100 → 0.0..=1.0 already divided here).
    Pct(f32),
    /// Mixed length and percentage, resolved against the containing block.
    Calc { fraction: f32, px: f32 },
    /// Compare a length with a percentage once the basis is known.
    Compare {
        minimum: bool,
        fraction: f32,
        length: f32,
    },
}

impl SizeConstraint {
    /// Resolve to px given the containing block size along the relevant axis.
    pub fn resolve(&self, basis: f32) -> f32 {
        match self {
            SizeConstraint::Px(v) => *v,
            SizeConstraint::Pct(p) => basis * p,
            SizeConstraint::Calc { fraction, px } => (basis * fraction + px).max(0.),
            SizeConstraint::Compare {
                minimum,
                fraction,
                length,
            } => {
                let pct = basis * fraction;
                if *minimum {
                    pct.min(*length)
                } else {
                    pct.max(*length)
                }
                .max(0.)
            }
        }
    }
}

/// Ordered by CSS 2 collapsed-border conflict precedence. Hidden suppresses
/// every competing border, even when the competing edge is wider.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum BorderStyle {
    #[default]
    None,
    Inset,
    Groove,
    Outset,
    Ridge,
    Dotted,
    Dashed,
    Solid,
    Double,
    Hidden,
}
impl BorderStyle {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "none" => Self::None,
            "inset" => Self::Inset,
            "groove" => Self::Groove,
            "outset" => Self::Outset,
            "ridge" => Self::Ridge,
            "dotted" => Self::Dotted,
            "dashed" => Self::Dashed,
            "solid" => Self::Solid,
            "double" => Self::Double,
            "hidden" => Self::Hidden,
            _ => return None,
        })
    }
    pub fn keyword(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Inset => "inset",
            Self::Groove => "groove",
            Self::Outset => "outset",
            Self::Ridge => "ridge",
            Self::Dotted => "dotted",
            Self::Dashed => "dashed",
            Self::Solid => "solid",
            Self::Double => "double",
            Self::Hidden => "hidden",
        }
    }
    pub fn visible(self) -> bool {
        !matches!(self, Self::None | Self::Hidden)
    }
}

/// Fixed offsets are independent of the size of the transform reference box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransformOrigin {
    pub fraction: (f32, f32),
    pub offset: (f32, f32),
}

impl Default for TransformOrigin {
    fn default() -> Self {
        Self {
            fraction: (0.5, 0.5),
            offset: (0., 0.),
        }
    }
}

/// Font changes applied to the first formatted line, before measuring runs.
#[derive(Clone, Debug, PartialEq)]
pub struct FirstLineFont {
    pub size: f32,
    pub weight: f32,
    pub italic: bool,
    pub height: Option<f32>,
    pub family: Option<String>,
}
