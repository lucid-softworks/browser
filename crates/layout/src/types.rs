/// An axis-aligned rectangle in CSS pixels (top-left origin, y grows downward).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// The four sides of a box (margin / border / padding thicknesses), in pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Edges {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

/// The box-model geometry of a single box: its content rect plus the surrounding
/// padding / border / margin thicknesses.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Dimensions {
    pub content: Rect,
    pub padding: Edges,
    pub border: Edges,
    pub margin: Edges,
}

impl Dimensions {
    /// The padding box = content expanded by padding.
    pub fn padding_box(&self) -> Rect {
        expand(self.content, self.padding)
    }
    /// The border box = padding box expanded by border. This is what backgrounds fill.
    pub fn border_box(&self) -> Rect {
        expand(self.padding_box(), self.border)
    }
    /// The margin box = border box expanded by margin.
    pub fn margin_box(&self) -> Rect {
        expand(self.border_box(), self.margin)
    }
}

fn expand(r: Rect, e: Edges) -> Rect {
    Rect {
        x: r.x - e.left,
        y: r.y - e.top,
        width: r.width + e.left + e.right,
        height: r.height + e.top + e.bottom,
    }
}

/// Measurements for one logical grid axis exposed to CSSOM.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsedGridAxis {
    /// Distance to the final grid line including padding on both ends.
    pub scroll_extent: f32,
    pub sizes: Vec<f32>,
    pub subgrid: bool,
    pub implicit_before: usize,
    pub repetitions: usize,
}

/// Resolved grid line geometry for a laid-out grid container, in physical coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct GridGeometry {
    /// End of the grid in logical axis order, relative to the content start.
    pub track_end: [f32; 2],
    /// Children at the first and last packing edges, for baseline export.
    pub lane_edges: [Box<[usize]>; 2],
    /// Vertical first and last baselines measured from the content left.
    pub vertical_baselines: [Option<f32>; 2],
    /// First and last baseline groups in shared rows, each measured
    /// above and below its baseline from the row edges.
    pub(crate) row_groups: Vec<[[f32; 2]; 2]>,
    /// Shared vertical baseline distances from physical left and right.
    pub(crate) column_groups: Vec<[f32; 2]>,
    /// Child indices in grid order for fallback baseline synthesis.
    pub baseline_items: [Option<usize>; 2],
    pub tracks: [Vec<f32>; 2],
    pub subgrid: [bool; 2],
    pub implicit_before: [usize; 2],
    pub explicit_tracks: [usize; 2],
    /// Expanded logical line names, including inherited subgrid lines,
    /// for absolutely positioned descendants of the grid.
    pub line_names: [Box<[Vec<String>]>; 2],
    pub repetitions: [usize; 2],
    pub writing_mode: style::WritingMode,
    pub column_lines: Vec<f32>,
    pub row_lines: Vec<f32>,
    pub direction: style::Direction,
}

impl GridGeometry {
    pub(crate) fn physical_track_end(&self) -> [f32; 2] {
        let [inline, block] = self.track_end;
        if self.writing_mode == style::WritingMode::HorizontalTb {
            [inline, block]
        } else {
            [block, inline]
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ImageFit {
    Natural,
    ScaleDown,
    Cover,
    Contain,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RelativePseudo {
    Before,
    After,
}

/// Everything the painter needs to draw a box, lifted out of the computed style so the
/// painter never has to re-consult the style map.
#[derive(Debug, Clone, PartialEq)]
pub struct PaintStyle {
    pub fixed: bool,
    pub color: (u8, u8, u8),
    pub color_alpha: u8,
    pub text_fill: Option<style::Rgba>,
    pub text_shadows: Option<std::sync::Arc<[style::BoxShadow]>>,
    pub font_size: f32,
    pub font_weight: f32,
    pub kerning: bool,
    pub italic: bool,
    pub background_color: Option<(u8, u8, u8)>,
    /// Background alpha is independent of the opacity of the whole element.
    pub background_alpha: u8,
    /// Table rows are flattened during layout. Paint their color behind each cell.
    pub row_background: Option<style::Rgba>,
    pub border_color: (u8, u8, u8),
    pub border_colors: Option<[style::Rgba; 4]>,
    pub border_styles: [style::BorderStyle; 4],
    /// Collapsed cells reserve half a shared grid stroke on each side.
    pub border_collapse: style::BorderCollapse,
    pub is_table_cell: bool,
    /// True for a `<legend>` element. Its fieldset parent lays it out inside the block-start border
    /// (rather than as a normal in-flow child) and offsets the following content by the legend height.
    pub is_legend: bool,
    /// The primary body of a quirks-mode HTML document.
    pub quirks_body: bool,
    pub is_button: bool,
    pub is_single_line_input: bool,
    /// Video element displaying its poster before playback.
    pub is_video_poster: bool,
    /// Computed color operations on replaced image content.
    pub image_filters: Option<Box<[style::ColorMatrix]>>,
    /// Aspect-preserving image fit. None stretches to the content box.
    pub image_fit: Option<ImageFit>,
    /// Iframes have an independent viewport, without an intrinsic aspect ratio.
    pub is_iframe: bool,
    pub is_canvas: bool,
    /// Height of the font content area before line-height adds leading.
    pub normal_text_height: Option<f32>,
    pub is_svg: bool,
    /// A scalable SVG or embedded SVG document with neither natural dimension.
    pub svg_ratio_only: bool,
    /// SVG without a natural aspect ratio.
    pub independent_image_axes: bool,
    /// Ratio for sizing an image with one percentage dimension and one auto dimension.
    pub auto_image_ratio: Option<f32>,
    /// Draw an underline under text runs (`text-decoration: underline`).
    /// Preserve relative positioning when an inline pseudo loses its wrapper.
    pub relative_pseudo: Option<RelativePseudo>,
    pub underline: bool,
    pub underline_style: style::UnderlineStyle,
    pub skip_ink: bool,
    /// Collapsed space before a separately painted run on the same decorated line.
    pub underline_leading: f32,
    /// Draw a strike-through line over text runs (`text-decoration: line-through`).
    pub line_through: bool,
    /// Draw an overline above text runs (`text-decoration: overline`).
    pub overline: bool,
    /// `vertical-align` (sub/super) for inline runs. Drives the painter's baseline shift.
    pub vertical_align: style::VerticalAlign,
    /// `white-space` mode (collapse vs preserve spaces/newlines). Read by inline layout to decide
    /// whether a text run's spaces are preserved and `\n`s are forced breaks.
    pub white_space: style::WhiteSpace,
    /// `word-break` mode. Read by inline layout to decide which soft-wrap opportunities exist inside
    /// a text run — notably whether an ideographic run may break at all.
    pub word_break: style::WordBreak,
    /// Allow an emergency break inside a run that cannot fit on its own line.
    pub emergency_wrap: bool,
    /// Per-box opacity (0.0..=1.0); the painter multiplies painted alpha by this (and threads it
    /// to the subtree). 1.0 = fully opaque.
    pub opacity: f32,
    /// `visibility: visible`. `false` for `hidden`/`collapse`: the box keeps its layout box but the
    /// painter skips its own content (background, border, text, image). Because `visibility`
    /// inherits, descendants are `false` too unless one opts back in with `visibility: visible` —
    /// so the painter still recurses into children rather than culling the subtree.
    pub visible: bool,
    /// Skip this box in pointer hit tests. Descendants may opt back in.
    pub pointer_events_none: bool,
    /// A visited link in forced colors mode: the painter maps its LinkText to VisitedText (kept out
    /// of the computed style so getComputedStyle can't leak visited state).
    pub visited_link: bool,
    /// `display: block`-level (establishes a line-box context for inline descendants).
    pub display_block: bool,
    /// `overflow` is not `visible` (hidden/clip/scroll/auto): the painter clips this box's
    /// descendants to its padding box. Drives CSS `overflow` clipping (and hides `sr-only` content).
    pub clips_overflow: bool,
    /// Non-scrollable overflow:clip can apply to just one physical axis.
    pub clip_axes: [bool; 2],
    /// Horizontal and vertical overflow measured before reserving tracks.
    pub auto_scrollbar: [bool; 2],
    /// Physical track thickness. Negative values indicate top/left.
    pub scroll_tracks: [i8; 2],
    pub ellipsis_rtl: bool,
    pub text_ellipsis: Option<std::sync::Arc<str>>,
    /// Extra px advance added per character (`letter-spacing`). Painter uses it to space glyphs.
    pub letter_spacing: f32,
    /// Only vertical (not sideways) lines can mix upright and rotated glyphs.
    pub text_orientation: Option<style::TextOrientation>,
    pub vertical_flow: bool,
    pub inline_reversed: bool,
    pub text_combine_upright: style::TextCombineUpright,
    pub word_spacing: f32,
    /// Resolved `line-height` in px (`None` = use the font metric). Drives inline line advance.
    pub line_height: Option<f32>,
    /// The computed `font-family` list (CSSOM-serialized), used to pick a loaded `@font-face` web
    /// font when measuring/painting this run's text. `None` = the system/default font.
    pub font_family: Option<Box<str>>,
    /// Rarely-used paint features (gradients / shadows / transforms / border-radius), boxed so the
    /// common box stays small (one pointer) and allocates nothing — `None` = none of them set.
    pub extras: Option<Box<PaintExtras>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BackgroundBox {
    Border,
    Padding,
    Content,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OverflowClipMargin {
    Content(f32),
    Padding(f32),
    Border(f32),
}

/// Gradient / box-shadow / transform paint data, kept behind an `Option<Box<…>>` on [`PaintStyle`]
/// so unstyled boxes (the overwhelming majority) carry only a null pointer and never allocate.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PaintExtras {
    /// ::first-line foreground for an end marker painted on this text run.
    pub overflow_marker_color: Option<style::Rgba>,
    pub overflow_clip_margin: Option<OverflowClipMargin>,
    /// Caption extents at the top and bottom of a table wrapper. The grid
    /// paints its own border and background inside these extents.
    pub table_captions: Option<(f32, f32)>,
    pub is_caption: bool,
    /// Cell border boxes relative to a separated table track's background.
    /// The image tiles across the track, but gaps expose the table below.
    pub table_cell_clips: Option<Box<[Rect]>>,
    /// The winning grid strokes at the four cell corners, clockwise from top left.
    pub collapsed_corners: Option<[style::Rgba; 4]>,
    /// Horizontal scroll range and current offset, in layout pixels.
    pub scrollbar_colors: Option<[style::Rgba; 2]>,
    pub horizontal_scroll: Option<(f32, f32)>,
    /// Scroll owner for a separate, clipped foreground paint fragment.
    pub scroll_owner: Option<dom::NodeId>,
    pub clip_path: Option<Box<str>>,
    pub hit_corner_radii: Option<Box<[String; 4]>>,
    pub backface_hidden: bool,
    pub modal_backdrop: Option<style::Rgba>,
    pub clip_rect: Option<[Option<f32>; 4]>,
    /// Position of fitted image content within the content box. Defaults to center.
    pub object_position: Option<(style::BgLen, style::BgLen)>,
    /// Explicit tile geometry for a non-repeating gradient.
    pub gradient_tile: Option<([style::BgLen; 2], (style::BgLen, style::BgLen))>,
    /// Positioning and clipping boxes in CSS image order, when specified.
    pub gradient_boxes: Vec<(BackgroundBox, BackgroundBox)>,
    /// The bottom background layer also clips the solid color.
    pub color_clip: Option<BackgroundBox>,
    /// Restrict the background paint to glyph coverage.
    pub clip_to_text: bool,
    /// A `background-image` gradient (linear/radial), if any. Painted as the box's background.
    pub background_gradient: Option<style::Gradient>,
    /// `box-shadow` layers, painted back-to-front. Empty = none.
    pub box_shadows: Vec<style::BoxShadow>,
    pub outline: Option<(f32, style::Rgba, f32)>,
    /// Composed 2D affine `transform` `[a b c d e f]` (local space, pre-origin). `None` = identity.
    pub transform: Option<[f32; 6]>,
    /// Contributions of border-box width and height to (dx, dy), in column-major order.
    pub transform_percent: [f32; 4],
    pub transform_origin: style::TransformOrigin,
    /// Uniform corner radius (px) for the background/border (0 = square). Lives here (rather than on
    /// the hot `PaintStyle`) to keep the per-box paint style small for deeply nested layouts.
    pub border_radius: f32,
    /// Uniform radius percentage, resolved against the smaller border-box dimension at paint.
    pub border_radius_pct: Option<f32>,
    /// Nonuniform circular radii, clockwise from top left, in pixels.
    pub corner_radii: Option<[f32; 4]>,
    /// A `mask-image` source (the icon technique), if any. When set, the painter composites the
    /// box's background through the mask's opaque (alpha) pixels. `None` = unmasked.
    pub mask_image: Option<style::MaskImage>,
    pub backdrop_blur: f32,
    /// Ordered color operations applied after blurring the backdrop.
    pub backdrop_colors: Box<[style::ColorMatrix]>,
    /// Ordered color operations applied to the rendered subtree.
    pub group_filters: Option<Box<[style::ColorMatrix]>>,
    pub mask_gradient: Option<Box<style::Gradient>>,
    /// URL background layers in front-to-back CSS order. The engine fetches/decodes it and composes a
    /// per-box bitmap (honoring size/repeat/position) the painter blits as the background.
    pub background_images: Vec<style::BgImage>,
}

impl Default for PaintStyle {
    fn default() -> Self {
        PaintStyle {
            fixed: false,
            color: (0, 0, 0),
            color_alpha: 255,
            text_fill: None,
            text_shadows: None,
            font_size: 0.0,
            font_weight: 400.,
            italic: false,
            background_color: None,
            background_alpha: 255,
            row_background: None,
            border_colors: None,
            border_styles: [style::BorderStyle::None; 4],
            border_color: (0, 0, 0),
            border_collapse: style::BorderCollapse::Separate,
            is_table_cell: false,
            is_legend: false,
            quirks_body: false,
            is_button: false,
            is_single_line_input: false,
            is_video_poster: false,
            image_filters: None,
            image_fit: None,
            is_iframe: false,
            is_canvas: false,
            normal_text_height: None,
            is_svg: false,
            svg_ratio_only: false,
            independent_image_axes: false,
            auto_image_ratio: None,
            relative_pseudo: None,
            underline: false,
            underline_style: Default::default(),
            skip_ink: true,
            underline_leading: 0.,
            line_through: false,
            overline: false,
            vertical_align: style::VerticalAlign::Baseline,
            white_space: style::WhiteSpace::Normal,
            word_break: style::WordBreak::Normal,
            emergency_wrap: false,
            opacity: 1.0,
            visible: true,
            pointer_events_none: false,
            visited_link: false,
            display_block: false,
            clips_overflow: false,
            clip_axes: [false; 2],
            auto_scrollbar: [false; 2],
            scroll_tracks: [0; 2],
            ellipsis_rtl: false,
            text_ellipsis: None,
            kerning: true,
            letter_spacing: 0.0,
            text_orientation: None,
            vertical_flow: false,
            inline_reversed: false,
            text_combine_upright: style::TextCombineUpright::None,
            word_spacing: 0.0,
            line_height: None,
            font_family: None,
            extras: None,
        }
    }
}

impl PaintStyle {
    pub fn overflow_clip_axes(&self) -> [bool; 2] {
        if self.clips_overflow {
            [true; 2]
        } else {
            self.clip_axes
        }
    }

    pub fn has_overflow_clip(&self) -> bool {
        self.clips_overflow || self.clip_axes != [false; 2]
    }

    /// Test this box only. A descendant can override either inherited property.
    pub fn accepts_pointer_events(&self) -> bool {
        self.visible && !self.pointer_events_none
    }

    /// The uniform corner radius (px); 0 when no `border-radius` is set (it lives in [`PaintExtras`]
    /// to keep the common `PaintStyle` small).
    pub fn border_radius_for(&self, width: f32, height: f32) -> f32 {
        self.extras.as_deref().map_or(0.0, |e| {
            e.border_radius_pct
                .map(|p| p * width.min(height))
                .unwrap_or(e.border_radius)
        })
    }
}

/// What a box contains.
#[derive(Debug, Clone, PartialEq)]
pub enum BoxContent {
    /// A block-level box (stacks vertically, fills available width).
    Block,
    /// An inline-level box (flows horizontally into line boxes).
    Inline,
    /// An anonymous box created to hold inline content / line boxes.
    Anonymous,
    /// A run of laid-out text. The string is the text to paint. Normally whitespace-collapsed; under
    /// `white-space: pre`/`pre-wrap` (per the box's `style.white_space`) spaces are preserved and the
    /// run is treated atomically by line layout.
    Text(String),
    /// A list-item marker (the bullet / number string for an `<li>`). Positioned by layout in the
    /// list's left padding (to the left of the li content) and painted as a shape or text. `Box<str>` (16B,
    /// not 24B) so this extra variant doesn't widen `BoxContent` past its niche-packed 24 bytes.
    Marker(Box<str>),
    /// A forced line break (`<br>`, or a preserved `\n` under `white-space: pre`). Carries no
    /// glyphs; inline layout ends the current line box and starts a new one.
    LineBreak,
    /// A replaced image box for the given DOM node. Sized from CSS width/height and/or the
    /// node's intrinsic size; the painter blits the decoded pixels into its content rect.
    Image(dom::NodeId),
    /// The text-insertion caret of a focused text-like control: a thin vertical bar. The painter
    /// fills its content rect with the box's foreground (`style.color`); its width/height are set
    /// at build time (a ~2px-wide bar ≈ the font's cap height). It flows inline (atomically) so it
    /// sits immediately after the value text (or at the start of an empty field).
    Caret,
    /// A native-looking form widget the painter draws as shapes (no glyphs), sized at build time:
    /// a checkbox/radio box, a range slider, a color swatch, or a progress/meter bar. The
    /// element's attributes (`checked`/`value`/`min`/`max`) are resolved to the variant's fields at
    /// build time so the painter only draws. Flows atomically (like an image) so it sits inline.
    Widget(WidgetKind),
}

/// A form control the painter renders as primitive shapes (rects/circles/lines) rather than text.
/// Built from the element's attributes in `build_replaced_or_control`; the painter only draws.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WidgetKind {
    /// `<input type=checkbox>`: a small square; `checked` → a filled check mark.
    Checkbox {
        checked: bool,
    },
    Switch {
        checked: bool,
    },
    /// `<input type=radio>`: a small circle; `checked` → a filled inner dot.
    Radio {
        checked: bool,
    },
    /// `<input type=range>`: a horizontal track with a thumb at `fraction` (0..=1) along it.
    Range {
        fraction: f32,
    },
    /// `<input type=color>`: a swatch filled with `rgb`, thin border.
    Color {
        rgb: (u8, u8, u8),
    },
    /// `<progress>`: a track with a fill = `fraction` (0..=1); `None` = indeterminate (full fill).
    Progress {
        fraction: Option<f32>,
        native: bool,
    },
    /// `<meter>`: a track with a greenish fill = `fraction` (0..=1).
    Meter {
        fraction: f32,
    },
}

/// A node in the layout tree: geometry + paint info + children.
#[derive(Debug, Clone)]
pub struct LayoutBox {
    pub dimensions: Dimensions,
    pub content: BoxContent,
    /// The DOM node this box came from, if any (anonymous/line boxes have none).
    pub node: Option<dom::NodeId>,
    pub style: PaintStyle,
    pub children: Vec<LayoutBox>,
    /// A descendant may extend above or below this box, including during scrolling.
    pub may_overflow_vertically: bool,
    /// The viewport scrolls leftward from the principal block-start edge.
    pub viewport_reversed_x: bool,
    /// Rotation from the shaped horizontal run to the physical line.
    pub glyph_rotation: GlyphRotation,
    /// Preserve flex/grid item stack levels when moved to an ancestor paint context.
    pub(crate) stacked_item: bool,
    pub(crate) empty_anchor: bool,
    /// Foreground inherited when this box owns an ancestor's first line.
    pub(crate) first_line_font: Option<std::sync::Arc<style::FirstLineFont>>,
    pub(crate) first_line_color: Option<style::Rgba>,
    pub(crate) first_line_background: Option<style::Rgba>,
    /// A collapsed separator after an atomic inline, consumed only if another item follows on the line.
    pub(crate) trailing_space: bool,
    /// The next hypothetical inline begins on a new line.
    pub(crate) ends_with_break: bool,
    /// End of the final horizontal line, relative to the content box.
    /// Positioned siblings need the line origin before vertical alignment.
    pub(crate) last_line_end: Option<(f32, f32)>,
    /// Line boxes contributed to a surrounding clamp scope, excluding
    /// nested formatting contexts, and whether content was discarded.
    pub(crate) clamp_lines: u32,
    /// Actual fragment count and inline stride of a multicolumn box.
    pub(crate) column_geometry: Option<(usize, f32)>,
    pub(crate) was_clamped: bool,
    /// Baseline of the last middle-aligned line relative to the content top.
    /// Its children may all be atomic, leaving no text leaf to measure.
    pub(crate) middle_baseline: Option<f32>,
    /// Offset and height of a text fragment inside its line, excluding leading.
    /// Inline ancestor client rects follow the font, even on tight lines.
    pub inline_font_box: Option<(f32, f32)>,
    /// CSS pixels available below a sticky box in its original containing block.
    pub(crate) sticky_travel: f32,
    /// The eligible inline behind pointer-transparent text, or the
    /// inline whose anonymous block contains this in-flow block. Its
    /// margins still hit the inline even though the boxes are laid out as siblings.
    pub(crate) split_inline_parent: Option<dom::NodeId>,
    /// Formatting style for anonymous line boxes, without assigning them a DOM identity.
    pub(crate) line_style_parent: Option<dom::NodeId>,
    /// Atomic inline preceding a positioned box deferred until after the line.
    pub(crate) static_after_inline: Option<dom::NodeId>,
    /// Fieldsets establish an independent formatting context for their contents.
    pub(crate) is_fieldset: bool,
    /// A missing table parent is synthesized before inline/block grouping.
    pub(crate) anonymous_table: bool,
    /// Block layout found no in-flow content separating the vertical margins.
    pub(crate) children_collapse_through: bool,
    /// Whether a margin can escape through trailing empty boxes.
    pub(crate) collapse_trailing_margin: bool,
    /// Percentage block margins were resolved before adjoining edges folded.
    pub(crate) block_margins_resolved: bool,
    /// Keep the negative part separate until preceding sibling margins join.
    pub(crate) collapsed_top_negative: f32,
    /// Parent and child bottom margins awaiting the used height constraints.
    pub(crate) pending_bottom_collapse: Option<(f32, f32)>,
    /// Widest option label plus the dropdown indicator, in CSS pixels.
    pub(crate) select_width: Option<f32>,
    /// Preferred character count and whether the input reserves search decoration space.
    pub(crate) input_size: Option<(u16, bool)>,
    /// Textarea columns and rows. Only the control itself has these, never its value or caret.
    pub(crate) textarea_grid: Option<(u16, u16)>,
    /// The CSSOM *used* values of the inset properties `[top, right, bottom, left]` (px), filled in
    /// for positioned boxes (relative / absolute / fixed / sticky) once their containing block is
    /// known. `getComputedStyle(el).top` etc. return these when the element has a box. `None` for
    /// non-positioned / box-less elements (where the computed value is reported instead). Each side
    /// is the offset from the containing block edge to the box's margin-box edge — including the
    /// static-position fallback when both opposite insets are `auto`.
    pub used_insets: Option<[f32; 4]>,
    /// Used (resolved) margins `[top, right, bottom, left]` in px once `auto` is resolved, so
    /// `getComputedStyle` can report the used value of a `margin: auto` block. `None` until laid out.
    pub used_margins: Option<[f32; 4]>,
    /// Width in CSS pixels for an explicit ch length.
    pub measured_ch_width: Option<f32>,
    pub(crate) ch_advance: Option<f32>,
    pub measured_ch_height: Option<f32>,
    /// The selected face's measured limit overrides the cascade's half-em estimate.
    pub(crate) measured_ch_max_width: Option<f32>,
    /// Resolved grid line positions for grid containers, used by abspos grid children.
    pub grid_geometry: Option<GridGeometry>,
    /// Resolved tracks and gutter of the parent area spanned by a column subgrid.
    pub(crate) subgrid_rows: Option<Box<SubgridAxis>>,
    pub(crate) subgrid_columns: Option<Box<SubgridAxis>>,
    /// Keep generated boxes out of DOM geometry while retaining their computed style.
    pub(crate) generated_pseudo: Option<GeneratedPseudo>,
}

pub(crate) type GeneratedPseudo = BoxOrigin;

/// Distinguish generated boxes from their originating element in paint caches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BoxOrigin {
    Element(dom::NodeId),
    Before(dom::NodeId),
    After(dom::NodeId),
    Marker(dom::NodeId),
    ScrollButton(dom::NodeId, usize),
    ScrollMarkerGroup(dom::NodeId),
    ScrollMarker(dom::NodeId, bool),
    ColumnMarker(dom::NodeId, usize, bool),
    BeforeImage(dom::NodeId, usize),
    AfterImage(dom::NodeId, usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlyphRotation {
    None,
    Clockwise,
    HalfTurn,
    Counterclockwise,
}

impl LayoutBox {
    /// Clip descendants against the specified visual box. The second result is
    /// the inset from the border edge, used to adjust each corner radius.
    pub fn overflow_clip_geometry(&self) -> (Rect, Edges) {
        let d = &self.dimensions;
        let Some(margin) = self
            .style
            .extras
            .as_deref()
            .and_then(|e| e.overflow_clip_margin)
        else {
            return (d.padding_box(), d.border);
        };
        let (base, offset) = match margin {
            OverflowClipMargin::Content(px) => (d.content, px),
            OverflowClipMargin::Padding(px) => (d.padding_box(), px),
            OverflowClipMargin::Border(px) => (d.border_box(), px),
        };
        let clip = Rect {
            x: base.x - offset,
            y: base.y - offset,
            width: (base.width + 2. * offset).max(0.),
            height: (base.height + 2. * offset).max(0.),
        };
        let border = d.border_box();
        let inset = Edges {
            left: clip.x - border.x,
            top: clip.y - border.y,
            right: border.x + border.width - clip.x - clip.width,
            bottom: border.y + border.height - clip.y - clip.height,
        };
        (clip, inset)
    }

    /// Text inside a pointer-transparent span can still hit the enclosing
    /// inline. Split block margins are handled separately by HitRegions.
    pub fn pointer_node(&self) -> Option<dom::NodeId> {
        if self.style.accepts_pointer_events() {
            match self.generated_pseudo {
                Some(
                    BoxOrigin::ScrollButton(id, _)
                    | BoxOrigin::ColumnMarker(id, ..)
                    | BoxOrigin::ScrollMarker(id, _)
                    | BoxOrigin::ScrollMarkerGroup(id),
                ) => Some(id),
                _ => self.node,
            }
        } else if matches!(self.content, BoxContent::Text(_)) {
            self.split_inline_parent
        } else {
            None
        }
    }

    pub fn origin(&self) -> Option<BoxOrigin> {
        self.generated_pseudo
            .or_else(|| self.node.map(BoxOrigin::Element))
    }

    /// Resolve CSS clip against the positioned box's border edges.
    pub fn clip_rect(&self) -> Option<Rect> {
        let [top, right, bottom, left] = self.style.extras.as_ref()?.clip_rect?;
        let b = self.dimensions.border_box();
        let x = left.unwrap_or(0.);
        let y = top.unwrap_or(0.);
        Some(Rect {
            x: b.x + x,
            y: b.y + y,
            width: (right.unwrap_or(b.width) - x).max(0.),
            height: (bottom.unwrap_or(b.height) - y).max(0.),
        })
    }

    pub(crate) fn max_width(&self, cs: &style::ComputedStyle) -> Option<style::SizeConstraint> {
        self.measured_ch_max_width
            .map(style::SizeConstraint::Px)
            .or(cs.max_width)
    }

    pub fn new(content: BoxContent, style: PaintStyle, node: Option<dom::NodeId>) -> Self {
        LayoutBox {
            dimensions: Dimensions::default(),
            content,
            node,
            style,
            children: Vec::new(),
            may_overflow_vertically: false,
            viewport_reversed_x: false,
            glyph_rotation: GlyphRotation::None,
            stacked_item: false,
            empty_anchor: false,
            first_line_color: None,
            first_line_font: None,
            first_line_background: None,
            trailing_space: false,
            ends_with_break: false,
            last_line_end: None,
            clamp_lines: 0,
            column_geometry: None,
            was_clamped: false,
            middle_baseline: None,
            inline_font_box: None,
            sticky_travel: 0.,
            split_inline_parent: None,
            line_style_parent: None,
            static_after_inline: None,
            is_fieldset: false,
            anonymous_table: false,
            children_collapse_through: false,
            block_margins_resolved: false,
            collapsed_top_negative: 0.,
            collapse_trailing_margin: false,
            pending_bottom_collapse: None,
            select_width: None,
            input_size: None,
            textarea_grid: None,
            used_insets: None,
            used_margins: None,
            measured_ch_width: None,
            ch_advance: None,
            measured_ch_height: None,
            measured_ch_max_width: None,
            grid_geometry: None,
            subgrid_rows: None,
            subgrid_columns: None,
            generated_pseudo: None,
        }
    }
}

/// Horizontal advance and ink rectangle relative to the left alphabetic origin.
/// The ink rectangle uses layout coordinates (positive y down).
#[derive(Default)]
pub struct TextMetrics {
    pub width: f32,
    pub ink: Option<Rect>,
    pub ascent: f32,
    pub descent: f32,
}

/// How the layout engine measures text. Implemented by the engine over its font so layout
/// stays decoupled from font rasterization.
pub trait TextMeasurer {
    /// Does this face supply a vertical substitution for a normally rotated glyph?
    fn has_vertical_form(&self, _ch: char, _weight: f32, _family: Option<&str>) -> bool {
        false
    }

    /// Detailed metrics, when glyph outlines are available to the measurer.
    fn text_metrics(
        &self,
        _text: &str,
        _px: f32,
        _weight: f32,
        _family: Option<&str>,
    ) -> Option<TextMetrics> {
        None
    }

    /// Advance width (px) of `text` rendered at `px` size and CSS weight. `family` is the
    /// computed `font-family` list (e.g. `"Ahem"`, `"Arial, sans-serif"`); the measurer selects the
    /// first matching loaded face, falling back to the system font when `None` / unmatched.
    fn text_width(&self, text: &str, px: f32, weight: f32, family: Option<&str>) -> f32;
    /// The same advance with pair kerning disabled. Measurers without
    /// pair adjustment already have the correct width.
    fn unkerned_width(&self, text: &str, px: f32, weight: f32, family: Option<&str>) -> f32 {
        self.text_width(text, px, weight, family)
    }
    /// Distance from baseline to the top of x, or CSS's half-em fallback.
    fn x_height(&self, px: f32, _weight: f32, _family: Option<&str>) -> f32 {
        px * 0.5
    }
    /// Ascent and descent of the faces used in a normal-height text run.
    /// An empty run measures only the primary font (the line's strut).
    fn normal_font_extents(
        &self,
        _text: &str,
        _px: f32,
        _weight: f32,
        _family: &str,
    ) -> Option<(f32, f32)> {
        None
    }
    /// Descent below the alphabetic baseline for line-height: normal.
    fn normal_descent(&self, px: f32, _family: Option<&str>) -> f32 {
        px * 0.2
    }
    /// Alphabetic baseline including the leading of an explicit line height.
    fn line_baseline(&self, px: f32, _family: Option<&str>, height: Option<f32>) -> f32 {
        px * 0.8 + (height.unwrap_or(px) - px) * 0.5
    }
    /// Pixel-aligned ascent and descent, independent of CSS leading.
    fn font_extents(&self, _px: f32, _family: Option<&str>) -> Option<(f32, f32)> {
        None
    }
    fn font_box_height(&self, px: f32, family: Option<&str>) -> Option<f32> {
        self.font_extents(px, family).map(|(a, d)| a + d)
    }
    /// The line height (px) for text rendered at `px` size in `family` (see [`Self::text_width`]).
    fn line_height(&self, px: f32, family: Option<&str>) -> f32;
}

/// One inherited slice in the parent grid's track order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SubgridAxis {
    /// During intrinsic sizing only the track count and line names are known.
    pub measuring: bool,
    /// Parent first ascent and last descent for each shared row.
    pub baselines: Vec<[f32; 2]>,
    pub sizes: Vec<f32>,
    pub gap: f32,
    pub names: Vec<Vec<String>>,
    pub reversed: bool,
}
