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
    pub sizes: Vec<f32>,
    pub subgrid: bool,
    pub implicit_before: usize,
    pub repetitions: usize,
}

/// Resolved grid line geometry for a laid-out grid container, in physical coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct GridGeometry {
    /// Children at the first and last packing edges, for baseline export.
    pub lane_edges: [Box<[usize]>; 2],
    /// Vertical first and last baselines measured from the content left.
    pub vertical_baselines: [Option<f32>; 2],
    /// Child indices in grid order for fallback baseline synthesis.
    pub baseline_items: [Option<usize>; 2],
    pub tracks: [Vec<f32>; 2],
    pub subgrid: [bool; 2],
    pub implicit_before: [usize; 2],
    pub explicit_tracks: [usize; 2],
    pub container: Option<dom::NodeId>,
    pub repetitions: [usize; 2],
    pub writing_mode: style::WritingMode,
    pub column_lines: Vec<f32>,
    pub row_lines: Vec<f32>,
    pub direction: style::Direction,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ImageFit {
    Cover,
    Contain,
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
    pub italic: bool,
    pub background_color: Option<(u8, u8, u8)>,
    /// Background alpha is independent of the opacity of the whole element.
    pub background_alpha: u8,
    /// Table rows are flattened during layout. Paint their color behind each cell.
    pub row_background: Option<style::Rgba>,
    pub border_color: (u8, u8, u8),
    pub border_colors: Option<[style::Rgba; 4]>,
    /// `border-collapse` (inherited from the table). On a collapsed table the painter draws cell
    /// borders as single shared 1px lines (top+left of each cell, plus the table's right/bottom
    /// rim) instead of per-box 4-edge fills, so adjacent cells don't double up. Read by the painter.
    pub border_collapse: style::BorderCollapse,
    /// True for a `display: table-cell` box. Lets the painter apply the collapsed-borders single-line
    /// rule to cells (top+left lines only) while the table box keeps its full outer border frame.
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
    pub is_svg: bool,
    /// An SVG with an intrinsic ratio but neither intrinsic dimension.
    pub svg_ratio_only: bool,
    /// A sampled vector image whose raster proportions have no CSS meaning.
    pub svg_no_ratio: bool,
    /// Ratio for sizing an image with one percentage dimension and one auto dimension.
    pub auto_image_ratio: Option<f32>,
    /// Draw an underline under text runs (`text-decoration: underline`).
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
    pub text_ellipsis: bool,
    /// Extra px advance added per character (`letter-spacing`). Painter uses it to space glyphs.
    pub letter_spacing: f32,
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

/// Gradient / box-shadow / transform paint data, kept behind an `Option<Box<…>>` on [`PaintStyle`]
/// so unstyled boxes (the overwhelming majority) carry only a null pointer and never allocate.
#[derive(Debug, Clone, PartialEq)]
pub struct PaintExtras {
    /// Horizontal scroll range and current offset, in layout pixels.
    pub horizontal_scroll: Option<(f32, f32)>,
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
            is_svg: false,
            svg_ratio_only: false,
            svg_no_ratio: false,
            auto_image_ratio: None,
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
            text_ellipsis: false,
            letter_spacing: 0.0,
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
    Checkbox { checked: bool },
    /// `<input type=radio>`: a small circle; `checked` → a filled inner dot.
    Radio { checked: bool },
    /// `<input type=range>`: a horizontal track with a thumb at `fraction` (0..=1) along it.
    Range { fraction: f32 },
    /// `<input type=color>`: a swatch filled with `rgb`, thin border.
    Color { rgb: (u8, u8, u8) },
    /// `<progress>`: a track with a fill = `fraction` (0..=1); `None` = indeterminate (full fill).
    Progress { fraction: Option<f32> },
    /// `<meter>`: a track with a greenish fill = `fraction` (0..=1).
    Meter { fraction: f32 },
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
    /// Preserve flex/grid item stack levels when moved to an ancestor paint context.
    pub(crate) stacked_item: bool,
    pub(crate) empty_anchor: bool,
    /// A collapsed separator after an atomic inline, consumed only if another item follows on the line.
    pub(crate) trailing_space: bool,
    /// End of the final horizontal line, relative to the content box.
    /// Positioned siblings need the line origin before vertical alignment.
    pub(crate) last_line_end: Option<(f32, f32)>,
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
    /// Fieldsets establish an independent formatting context for their contents.
    pub(crate) is_fieldset: bool,
    /// Block layout found no in-flow content separating the vertical margins.
    pub(crate) children_collapse_through: bool,
    /// Whether a margin can escape through trailing empty boxes.
    pub(crate) collapse_trailing_margin: bool,
    /// Parent and child bottom margins awaiting the used min-height check.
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

#[derive(Clone, Copy, Debug)]
pub(crate) enum GeneratedPseudo {
    Before(dom::NodeId),
    After(dom::NodeId),
}

/// Distinguish generated boxes from their originating element in paint caches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BoxOrigin {
    Element(dom::NodeId),
    Before(dom::NodeId),
    After(dom::NodeId),
}

impl LayoutBox {
    /// Text inside a pointer-transparent span can still hit the enclosing
    /// inline. Split block margins are handled separately by HitRegions.
    pub fn pointer_node(&self) -> Option<dom::NodeId> {
        if self.style.accepts_pointer_events() {
            self.node
        } else if matches!(self.content, BoxContent::Text(_)) {
            self.split_inline_parent
        } else {
            None
        }
    }

    pub fn origin(&self) -> Option<BoxOrigin> {
        match self.generated_pseudo {
            Some(GeneratedPseudo::Before(id)) => Some(BoxOrigin::Before(id)),
            Some(GeneratedPseudo::After(id)) => Some(BoxOrigin::After(id)),
            None => self.node.map(BoxOrigin::Element),
        }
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
            stacked_item: false,
            empty_anchor: false,
            trailing_space: false,
            last_line_end: None,
            middle_baseline: None,
            inline_font_box: None,
            sticky_travel: 0.,
            split_inline_parent: None,
            is_fieldset: false,
            children_collapse_through: false,
            collapse_trailing_margin: false,
            pending_bottom_collapse: None,
            select_width: None,
            input_size: None,
            textarea_grid: None,
            used_insets: None,
            used_margins: None,
            measured_ch_width: None,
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
    /// Distance from baseline to the top of x, or CSS's half-em fallback.
    fn x_height(&self, px: f32, _weight: f32, _family: Option<&str>) -> f32 {
        px * 0.5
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
    pub sizes: Vec<f32>,
    pub gap: f32,
    pub names: Vec<Vec<String>>,
    pub reversed: bool,
}
