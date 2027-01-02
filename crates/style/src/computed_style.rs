use crate::*;

impl Default for ComputedStyle {
    fn default() -> Self {
        ComputedStyle {
            extra_properties: Default::default(),
            position_tries: None,
            anchored_fallback: None,
            // Initial text color: black on a light canvas, or a light grey when the root opted into
            // a dark `color-scheme` (resolved before the cascade — see `root_used_scheme_dark`). The
            // root inherits this, so every box gets themed default text unless author CSS overrides.
            direction: Direction::Ltr,
            writing_mode: WritingMode::HorizontalTb,
            text_orientation: TextOrientation::Mixed,
            text_combine_upright: TextCombineUpright::None,
            color: ua_default_text_color(),
            background_color: None,
            background_alpha: 255,
            bg_is_currentcolor: false,
            visited_link: false,
            forced_color_adjust_off: false,
            font_variant_emoji_emoji: false,
            accent_color: None,
            pre_forced: None,
            extra_colors: None,
            svg_fill_current: false,
            svg_stroke_current: false,
            color_explicit: false,
            color_alpha: 255,
            color_is_system: false,
            bg_is_system: false,
            border_is_system: false,
            font_size: 16.0,
            font_size_medium: true,
            font_size_keyword: false,
            font_family: None,
            font_weight: 400.,
            italic: false,
            text_align: TextAlign::Start,
            display_none: false,
            display_block: false,
            static_position_block: false,
            display: Display::Inline,
            display_detail: None,
            box_parent_display: Display::Inline,
            box_parent_writing_mode: WritingMode::HorizontalTb,
            box_sizing: BoxSizing::ContentBox,
            clip_rect: None,
            position: Position::Static,
            float: Float::None,
            clear: Clear::None,
            top: None,
            right: None,
            bottom: None,
            left: None,
            top_spec: InsetValue::Auto,
            right_spec: InsetValue::Auto,
            bottom_spec: InsetValue::Auto,
            left_spec: InsetValue::Auto,
            z_index: None,
            width: None,
            width_pct: None,
            width_pct_offset: 0.,
            width_math: None,
            width_ch: None,
            height_ch: None,
            min_height_ch: None,
            max_height_ch: None,
            max_width_ch: None,
            margin_ch: [0.; 4],
            padding_ch: [0.; 4],
            border_ch: [0.; 4],
            margin_pct: [None; 4],
            margin_math: None,
            aspect_ratio_set: false,
            aspect_ratio: None,
            aspect_ratio_auto: false,
            height_pct: None,
            height_pct_offset: 0.,
            height: None,
            width_authored: false,
            width_min_content: false,
            width_fit_content: false,
            width_max_content: false,
            height_max_content: false,
            height_authored: false,
            contain_intrinsic_width: None,
            contain_intrinsic_height: None,
            contain_width: false,
            query_size: (None, None),
            query_containers: None,
            contain_height: false,
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
            margin: Edges::default(),
            quirky_margin_top: false,
            quirky_margin_bottom: false,
            margin_auto: [false; 4],
            padding: Edges::default(),
            padding_pct: Edges::default(),
            border: Edges::default(),
            specified_border_widths: Edges::all(3.),
            border_styles: [BorderStyle::None; 4],
            border_current: 15,
            border_colors: None,
            border_color: (0, 0, 0), // initial border-color is currentColor (black)
            scrollbar_dimensions: [None; 2],
            overflow_scrollport: false,
            border_collapse: BorderCollapse::Separate,
            border_spacing: 0.0,
            border_spacing_y: None,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::NoWrap,
            justify_content: JustifyContent::FlexStart,
            justify_content_css: "normal".to_string(),
            align_items: AlignItems::Stretch,
            align_items_css: "normal".to_string(),
            justify_items: "normal".to_string(),
            align_content: None,
            align_content_css: "normal".to_string(),
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: None,
            flex_basis_pct: None,
            flex_basis_css: "auto".to_string(),
            align_self: AlignSelf::Auto,
            align_self_css: "auto".to_string(),
            justify_self: "auto".to_string(),
            order: 0,
            row_gap_normal: true,
            column_gap_normal: true,
            row_gap: 0.0,
            column_gap: 0.0,
            gap_fractions: [None; 2],
            column_width: None,
            column_count: None,
            break_before_column: false,
            break_after_column: false,
            column_span_all: false,
            caption_side_bottom: false,
            grid_lanes: false,
            fit_tolerance: Some(InsetValue::Auto),
            grid_patterns: Default::default(),
            grid_template_columns: Vec::new(),
            grid_template_rows: Vec::new(),
            grid_auto_columns: Vec::new(),
            grid_auto_rows: Vec::new(),
            grid_areas: None,
            grid_column: None,
            grid_row: None,
            line_height: None,
            line_height_ratio: None,
            line_height_ch: None,
            line_clamp: None,
            text_transform: TextTransform::None,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            text_indent: InsetValue::Length(0.),
            white_space: WhiteSpace::Normal,
            word_break: WordBreak::Normal,
            visibility: Visibility::Visible,
            list_style_type: ListStyleType::Disc,
            underline: false,
            propagated_underline: None,
            underline_style: Default::default(),
            line_through: false,
            overline: false,
            vertical_align: VerticalAlign::Baseline,
            opacity: 1.0,
            border_radius: 0.0,
            border_radius_pct: None,
            corner_radii: None,
            background_gradient: None,
            background_image_url: None,
            background_size: BgSize::Auto,
            background_repeat: BgRepeat::Repeat,
            background_position: (BgLen::Pct(0.0), BgLen::Pct(0.0)),
            box_shadows: Vec::new(),
            outline: None,
            outline_width: 3.,
            outline_color: None,
            outline_style: "none",
            outline_offset: 0.,
            text_shadows: None,
            transform: None,
            transform_percent: [0.; 4],
            translate: None,
            transform_origin: TransformOrigin::default(),
            mask_image: None,
            mask_gradient: None,
            content: None,
            generated_images: Box::default(),
            placeholder_color: None,
            first_line_height: None,
            first_line_font: None,
            first_line_color: None,
            first_line_background: None,
            first_line_align: VerticalAlign::Baseline,
            first_letter: None,
            modal_backdrop: None,
            fullscreen: false,
            absolute_backdrop: false,
            before: None,
            scroll_buttons: None,
            marker_group: None,
            scroll_marker: None,
            current_marker: None,
            column_snap_align: None,
            column_markers: None,
            after: None,
            color_scheme: ColorScheme::Normal,
            custom_props: empty_vars(),
        }
    }
}

/// Format a number the way `getComputedStyle` does: an integer with no decimal point when whole
/// (`16` not `16.0`), otherwise the shortest decimal (`12.5`). Negative zero normalizes to `0`.
pub(crate) fn num(v: f32) -> String {
    let v = if v == 0.0 { 0.0 } else { v }; // normalize -0
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        // Trim trailing zeros from a fixed rendering.
        let mut s = format!("{v:.4}");
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
        s
    }
}

/// Format a length in CSS px (`<n>px`).
pub(crate) fn px(v: f32) -> String {
    format!("{}px", num(v))
}

fn size_value(length: Option<f32>, fraction: Option<f32>, offset: f32) -> String {
    if let Some(length) = length {
        px(length)
    } else if let Some(p) = fraction.filter(|_| offset == 0.) {
        format!("{}%", num(p * 100.))
    } else {
        "auto".into()
    }
}

fn serialize_translate([x, y, u, v]: [f32; 4]) -> String {
    let axis = |length: f32, fraction: f32| {
        if fraction == 0. {
            px(length)
        } else if length == 0. {
            format!("{}%", num(fraction * 100.))
        } else {
            format!(
                "calc({}% {} {})",
                num(fraction * 100.),
                if length < 0. { "-" } else { "+" },
                px(length.abs())
            )
        }
    };
    if y == 0. && v == 0. {
        axis(x, u)
    } else {
        format!("{} {}", axis(x, u), axis(y, v))
    }
}

fn margin_value(length: f32, percent: Option<f32>) -> String {
    percent.map_or_else(|| px(length), |p| format!("{}%", num(p)))
}

/// Format a CSS-px length the same way the CSSOM resolved-value serializer does (`<n>px`, trimming
/// trailing zeros). Public so consumers (e.g. the JS `getComputedStyle` layer feeding engine-pushed
/// used values) serialize insets/margins identically to the in-crate paths.
pub fn serialize_px(v: f32) -> String {
    px(v)
}

/// Format an opaque color as `rgb(r, g, b)`.
pub(crate) fn rgb_str((r, g, b): (u8, u8, u8)) -> String {
    format!("rgb({r}, {g}, {b})")
}

/// The CSSOM serialization of an 8-bit alpha: the shortest 1–3 place decimal that round-trips to the
/// same byte (e.g. 77 → "0.3"). 255 is full opacity (caller uses `rgb()` then).
pub(crate) fn alpha_str(a: u8) -> String {
    for places in 1..=3u32 {
        let scale = 10f32.powi(places as i32);
        let d = (a as f32 / 255.0 * scale).round() / scale;
        if (d * 255.0).round() as u8 == a {
            // Display uses the shortest decimal and leaves no trailing point for zero.
            return d.to_string();
        }
    }
    format!("{}", a as f32 / 255.0)
}

/// Format a color with alpha: `rgb(r, g, b)` when opaque, else `rgba(r, g, b, a)`.
pub(crate) fn rgba_str((r, g, b): (u8, u8, u8), a: u8) -> String {
    if a == 255 {
        rgb_str((r, g, b))
    } else {
        format!("rgba({r}, {g}, {b}, {})", alpha_str(a))
    }
}

impl ComputedStyle {
    /// Resolve a live presentation attribute in this element's cascaded variable environment.
    pub fn resolve_presentation_value(&self, name: &str, value: &str) -> String {
        variables::resolve_declaration_value(name, value, &self.custom_props)
    }

    /// Resolve the specified width before box-sizing adjustments, using the
    /// containing block as the basis for percentages and mixed lengths.
    pub fn resolve_width(&self, basis: f32) -> Option<f32> {
        if let Some(expr) = &self.width_math {
            return crate::math::Metrics::current(self.font_size)
                .length(expr, Some(basis))
                .map(|v| v.max(0.));
        }
        self.width.or_else(|| {
            self.width_pct
                .map(|p| (basis * p + self.width_pct_offset).max(0.))
        })
    }

    /// Binary fallback for renderers without a variable font.
    pub fn is_bold(&self) -> bool {
        self.font_weight >= 600.
    }

    /// Upright vertical text has a strong left-to-right used direction.
    /// Keep the computed direction for inheritance and CSSOM serialization.
    pub fn used_direction(&self) -> Direction {
        if self.text_orientation == TextOrientation::Upright
            && matches!(
                self.writing_mode,
                WritingMode::VerticalLr | WritingMode::VerticalRl
            )
        {
            Direction::Ltr
        } else {
            self.direction
        }
    }

    /// Physical edge indices (top, right, bottom, left) in logical order.
    pub(crate) fn logical_pair(&self, inline: bool) -> &'static [usize; 2] {
        let (block_start, inline_start) = self.writing_mode.start_edges(self.direction);
        match if inline { inline_start } else { block_start } {
            EdgeSide::Top => &[0, 2],
            EdgeSide::Right => &[1, 3],
            EdgeSide::Bottom => &[2, 0],
            EdgeSide::Left => &[3, 1],
            EdgeSide::All => unreachable!("a logical axis has one start edge"),
        }
    }

    /// Return the *computed* value of CSS property `name` (kebab-case) as the string
    /// [`getComputedStyle`](https://developer.mozilla.org/en-US/docs/Web/API/Window/getComputedStyle)
    /// would return for it, for every field this `ComputedStyle` tracks. Properties this struct does
    /// not model return `""` (empty) — which correctly reports "we don't support/track that" to the
    /// feature-detection that drives most callers (e.g. browserscore.dev reads
    /// `getComputedStyle(probe).someProp` and checks whether it's empty).
    ///
    /// Both common longhands and the few cheaply-assembled shorthands (`margin`, `padding`,
    /// `border-width`, `inset`, `gap`) are mapped.
    /// Map a CSS *logical* longhand (`block-size`, `margin-inline-start`, …) to the physical property
    /// it resolves to for this element's writing mode + direction. Returns `None` for non-logical
    /// names. Logical *shorthands* (`margin-block`, `padding-inline`, …) are intentionally not mapped.
    pub(crate) fn physical_for_logical(&self, name: &str) -> Option<String> {
        let (block_start, inline_start) = self.writing_mode.start_edges(self.direction);
        let opp = |e: EdgeSide| match e {
            EdgeSide::Top => EdgeSide::Bottom,
            EdgeSide::Bottom => EdgeSide::Top,
            EdgeSide::Left => EdgeSide::Right,
            EdgeSide::Right => EdgeSide::Left,
            EdgeSide::All => EdgeSide::All,
        };
        let side = |e: EdgeSide| match e {
            EdgeSide::Top => "top",
            EdgeSide::Right => "right",
            EdgeSide::Bottom => "bottom",
            EdgeSide::Left => "left",
            EdgeSide::All => "top",
        };
        let (bs, be, is, ie) = (
            block_start,
            opp(block_start),
            inline_start,
            opp(inline_start),
        );
        // The inline axis is horizontal in horizontal-tb, vertical otherwise.
        let inline_horiz = matches!(self.writing_mode, WritingMode::HorizontalTb);
        let size = |inline: bool| -> &'static str {
            if inline == inline_horiz {
                "width"
            } else {
                "height"
            }
        };
        Some(match name {
            "inline-size" => size(true).to_string(),
            "block-size" => size(false).to_string(),
            "min-inline-size" => format!("min-{}", size(true)),
            "min-block-size" => format!("min-{}", size(false)),
            "max-inline-size" => format!("max-{}", size(true)),
            "max-block-size" => format!("max-{}", size(false)),
            "margin-block-start" => format!("margin-{}", side(bs)),
            "margin-block-end" => format!("margin-{}", side(be)),
            "margin-inline-start" => format!("margin-{}", side(is)),
            "margin-inline-end" => format!("margin-{}", side(ie)),
            "scroll-padding-block-start" => format!("scroll-padding-{}", side(bs)),
            "scroll-margin-block-start" => format!("scroll-margin-{}", side(bs)),
            "scroll-padding-block-end" => format!("scroll-padding-{}", side(be)),
            "scroll-margin-block-end" => format!("scroll-margin-{}", side(be)),
            "scroll-padding-inline-start" => format!("scroll-padding-{}", side(is)),
            "scroll-margin-inline-start" => format!("scroll-margin-{}", side(is)),
            "scroll-padding-inline-end" => format!("scroll-padding-{}", side(ie)),
            "scroll-margin-inline-end" => format!("scroll-margin-{}", side(ie)),
            "padding-block-start" => format!("padding-{}", side(bs)),
            "padding-block-end" => format!("padding-{}", side(be)),
            "padding-inline-start" => format!("padding-{}", side(is)),
            "padding-inline-end" => format!("padding-{}", side(ie)),
            "inset-block-start" => side(bs).to_string(),
            "inset-block-end" => side(be).to_string(),
            "inset-inline-start" => side(is).to_string(),
            "inset-inline-end" => side(ie).to_string(),
            "border-block-start" => format!("border-{}", side(bs)),
            "border-block-end" => format!("border-{}", side(be)),
            "border-inline-start" => format!("border-{}", side(is)),
            "border-inline-end" => format!("border-{}", side(ie)),
            "border-block-start-width" => format!("border-{}-width", side(bs)),
            "border-block-end-width" => format!("border-{}-width", side(be)),
            "border-inline-start-width" => format!("border-{}-width", side(is)),
            "border-inline-end-width" => format!("border-{}-width", side(ie)),
            "border-block-start-style" => format!("border-{}-style", side(bs)),
            "border-block-end-style" => format!("border-{}-style", side(be)),
            "border-inline-start-style" => format!("border-{}-style", side(is)),
            "border-inline-end-style" => format!("border-{}-style", side(ie)),
            "border-block-start-color" => format!("border-{}-color", side(bs)),
            "border-block-end-color" => format!("border-{}-color", side(be)),
            "border-inline-start-color" => format!("border-{}-color", side(is)),
            "border-inline-end-color" => format!("border-{}-color", side(ie)),
            _ => return None,
        })
    }

    /// Like [`get_property`](Self::get_property) but reports the *computed* value — for the color
    /// properties the forced-colors override replaced, the author value captured in `pre_forced`.
    /// `computedStyleMap` uses this (forced colors are a used-value, not computed-value, transform).
    pub fn get_property_computed(&self, name: &str) -> String {
        if let Some((color, bg, border)) = self.pre_forced {
            match name.trim().to_ascii_lowercase().as_str() {
                "color" | "caret-color" | "outline-color" => return rgb_str(color),
                "background-color" => {
                    return bg.map_or_else(|| "rgba(0, 0, 0, 0)".to_string(), rgb_str)
                }
                "border-top-color"
                | "border-right-color"
                | "border-bottom-color"
                | "border-left-color"
                | "border-color"
                | "border-block-start-color"
                | "border-block-end-color"
                | "border-inline-start-color"
                | "border-inline-end-color" => return rgb_str(border),
                _ => {}
            }
        }
        self.get_property(name)
    }

    pub fn object_position(&self) -> Option<(BgLen, BgLen)> {
        parse_position(
            self.extra_properties.get("object-position")?,
            self.font_size,
        )
    }

    pub fn get_property(&self, name: &str) -> String {
        // Custom properties are case-sensitive and read straight from the resolved environment.
        let trimmed = name.trim();
        if trimmed.starts_with("--") {
            return self.custom_props.get(trimmed).cloned().unwrap_or_default();
        }
        // Normalize: lowercase + trim (callers pass kebab-case, but be defensive).
        let name = trimmed.to_ascii_lowercase();
        let axis = crate::overflow::physical_axis(&name, self.writing_mode);
        if matches!(axis, "overflow" | "overflow-x" | "overflow-y") {
            let x = self
                .extra_properties
                .get("overflow-x")
                .map_or("visible", String::as_str);
            let y = self
                .extra_properties
                .get("overflow-y")
                .map_or("visible", String::as_str);
            let resolve = |value, other| match (value, other) {
                // Only visible is promoted. A single-axis scroller keeps
                // the clipped axis non-scrollable (CSS Overflow 3 §3.1).
                ("visible", "hidden" | "scroll" | "auto") => "auto",
                _ => value,
            };
            let (x, y) = (resolve(x, y), resolve(y, x));
            return match axis {
                "overflow-x" => x.to_string(),
                "overflow-y" => y.to_string(),
                _ if x == y => x.to_string(),
                _ => format!("{x} {y}"),
            };
        }
        if name == "text-wrap" {
            let mode = self
                .extra_properties
                .get("text-wrap-mode")
                .map_or("wrap", String::as_str);
            return match self
                .extra_properties
                .get("text-wrap-style")
                .map(String::as_str)
            {
                None | Some("auto") => mode.into(),
                Some(keyword) if mode == "wrap" => keyword.into(),
                Some(keyword) => format!("{mode} {keyword}"),
            };
        }
        if name == "white-space" && !self.extra_properties.contains_key("white-space") {
            let collapse = self
                .extra_properties
                .get("white-space-collapse")
                .map_or("collapse", String::as_str);
            let wrap = self
                .extra_properties
                .get("text-wrap-mode")
                .map_or("wrap", String::as_str);
            return match (collapse, wrap) {
                ("collapse", "wrap") => "normal".to_string(),
                ("collapse", "nowrap") => "nowrap".to_string(),
                ("preserve", "nowrap") => "pre".to_string(),
                ("preserve", "wrap") => "pre-wrap".to_string(),
                ("preserve-breaks", "wrap") => "pre-line".to_string(),
                ("break-spaces", "wrap") => "break-spaces".to_string(),
                _ => format!("{collapse} {wrap}"),
            };
        }
        if name == "contain-intrinsic-size" && !self.extra_properties.contains_key(&name) {
            let width = self.get_property("contain-intrinsic-width");
            let height = self.get_property("contain-intrinsic-height");
            return if width == height {
                width
            } else {
                format!("{width} {height}")
            };
        }
        if let Some(value) = self.extra_properties.get(&name) {
            return value.clone();
        }
        if matches!(name.as_str(), "line-clamp" | "-webkit-line-clamp") {
            let values = crate::line_clamp::LONGHANDS
                .iter()
                .map(|key| self.get_property(key))
                .collect::<Vec<_>>();
            return crate::line_clamp::serialize(
                &name,
                &values.iter().map(String::as_str).collect::<Vec<_>>(),
            );
        }
        let extra_initial = match name.as_str() {
            "max-lines" => Some("auto"),
            "block-ellipsis" => Some("no-ellipsis"),
            "continue" => Some("normal"),
            "cursor" => Some("auto"),
            "math-depth" => Some("0"),
            "math-style" => Some("normal"),
            "hanging-punctuation"
            | "hyphens"
            | "text-fit"
            | "text-group-align"
            | "filter"
            | "backdrop-filter"
            | "word-space-transform" => Some("none"),
            "hyphenate-character"
            | "hyphenate-limit-chars"
            | "line-break"
            | "text-align-last"
            | "text-justify"
            | "text-wrap-style" => Some("auto"),
            "text-autospace" => Some("normal"),
            "overflow-wrap" | "word-break" | "word-wrap" | "text-spacing" | "text-spacing-trim" => {
                Some("normal")
            }
            "white-space-collapse" => Some("collapse"),
            "tab-size" => Some("8"),
            "text-align-all" => Some("start"),
            "shape-outside" | "clip-path" | "scroll-snap-type" | "perspective" => Some("none"),
            "mask-size" => Some("auto"),
            "background-clip" => Some("border-box"),
            "transform-origin" => Some("50% 50%"),
            "transition-duration" => Some("0s"),
            "transition-behavior" => Some("normal"),
            "outline-offset"
            | "shape-margin"
            | "border-top-left-radius"
            | "border-top-right-radius"
            | "border-bottom-left-radius"
            | "border-bottom-right-radius" => Some("0px"),
            "object-fit" => Some("fill"),
            "object-position" => Some("50% 50%"),
            name if crate::overflow::initial(name).is_some() => crate::overflow::initial(name),
            "text-indent" | "word-spacing" => Some("0px"),
            "text-wrap" | "text-wrap-mode" => Some("wrap"),
            "contain-intrinsic-width"
            | "contain-intrinsic-height"
            | "contain-intrinsic-inline-size"
            | "contain-intrinsic-block-size"
            | "contain-intrinsic-size" => Some("none"),
            "isolation" | "will-change" => Some("auto"),
            "backface-visibility" => Some("visible"),
            "mix-blend-mode" => Some("normal"),
            "contain" => Some("none"),
            "content-visibility" => Some("visible"),
            "pointer-events" => Some("auto"),
            _ => None,
        };
        if let Some(value) = extra_initial {
            return value.to_string();
        }
        // Color-valued properties we only store opaquely (fill, stroke, …): serialize from the map.
        if let Some(extra) = &self.extra_colors {
            if let Some(&c) = extra.get(&name) {
                return rgba_str((c.r, c.g, c.b), c.a);
            }
        }
        // Logical longhands resolve to a physical property for this element's writing mode.
        if let Some(phys) = self.physical_for_logical(&name) {
            return self.get_property(&phys);
        }
        match name.as_str() {
            // --- display / box model mode ---
            "display" if self.display != Display::None && self.display_detail.is_some() => {
                self.display_detail.unwrap_or_default().into()
            }
            "display" => match self.display {
                Display::None => "none",
                Display::Contents => "contents",
                Display::Block => "block",
                Display::Inline => "inline",
                Display::InlineBlock => "inline-block",
                Display::Flex => "flex",
                Display::InlineFlex => "inline-flex",
                Display::Grid if self.grid_lanes => "grid-lanes",
                Display::Grid => "grid",
                Display::InlineGrid if self.grid_lanes => "inline-grid-lanes",
                Display::InlineGrid => "inline-grid",
                Display::Table => "table",
                Display::TableRow => "table-row",
                Display::TableCell => "table-cell",
                Display::TableRowGroup => "table-row-group",
                Display::TableHeaderGroup => "table-header-group",
                Display::TableFooterGroup => "table-footer-group",
                Display::TableCaption => "table-caption",
                Display::TableColumn => "table-column",
                Display::TableColumnGroup => "table-column-group",
            }
            .to_string(),
            "position-area" | "position-try-fallbacks" | "anchor-name" => "none".into(),
            "position-anchor" => "auto".into(),
            "clear" => match self.clear {
                Clear::None => "none",
                Clear::Left => "left",
                Clear::Right => "right",
                Clear::Both => "both",
            }
            .to_string(),
            "float" => match self.float {
                Float::None => "none",
                Float::Left => "left",
                Float::Right => "right",
            }
            .to_string(),
            "position" => match self.position {
                Position::Static => "static",
                Position::Relative => "relative",
                Position::Absolute => "absolute",
                Position::Fixed => "fixed",
                Position::Sticky => "sticky",
            }
            .to_string(),
            // Author `auto` is overridden by the UA rule while the element is outside the top layer.
            "overlay" => "none".to_string(),
            // `content` is meaningful for pseudo-elements; `None` (no generated content) serializes
            // as the initial `normal`, otherwise as a quoted string.
            "content" => match &self.content {
                Some(s) => serialize_css_string(s),
                None => "normal".to_string(),
            },

            // --- color / paint ---
            "color" => rgba_str(self.color, self.color_alpha),
            "background-color" => match self.background_color {
                Some(c) => rgba_str(c, self.background_alpha),
                None => "rgba(0, 0, 0, 0)".to_string(), // CSS transparent
            },
            "background-image" => match &self.background_image_url {
                Some(u) => format!("url(\"{u}\")"),
                // No gradient serializer yet — keep the prior empty string for gradients so this
                // doesn't regress gradient reads; report the initial `none` only when truly unset.
                None if self.background_gradient.is_some() => String::new(),
                None => "none".to_string(),
            },
            "border-top-color" | "border-right-color" | "border-bottom-color"
            | "border-left-color"
            // Logical border colors resolve (in the default horizontal-tb / ltr writing mode) to the
            // same physical border color.
            | "border-block-start-color" | "border-block-end-color"
            | "border-inline-start-color" | "border-inline-end-color" => {
                let side = match name.as_str() {
                    "border-right-color" | "border-inline-end-color" => 1,
                    "border-bottom-color" | "border-block-end-color" => 2,
                    "border-left-color" | "border-inline-start-color" => 3,
                    _ => 0,
                };
                if let Some(colors) = self.border_colors {
                    let c = colors[side];
                    rgba_str((c.r,c.g,c.b),c.a)
                } else {rgb_str(self.border_color)}
            },
            "caret-color" => rgb_str(self.color),
            "outline-width" => px(self.outline.map_or(0., |(width, _)| width)),
            "outline-style" => self.outline_style.to_owned(),
            "outline-color" => self.outline_color.map_or_else(|| rgb_str(self.color), |c| rgba_str((c.r, c.g, c.b), c.a)),
            "color-scheme" => match self.color_scheme {
                ColorScheme::Normal => "normal",
                ColorScheme::Light => "light",
                ColorScheme::Dark => "dark",
                ColorScheme::LightDark => "light dark",
            }
            .to_string(),
            // Forced colors forces these to their UA-controlled value at computed time. We don't
            // otherwise model them, so report them only while forced colors is active.
            // Forced colors computes accent-color to `auto` unless this element opted out
            // (forced-color-adjust:none) or the author used a system color.
            "accent-color" => match self.accent_color {
                _ if crate::forced_colors_active()
                    && !self.forced_color_adjust_off
                    && !matches!(self.accent_color, Some((_, true))) =>
                {
                    "auto".to_string()
                }
                Some((c, _)) => rgb_str(c),
                None => "auto".to_string(),
            },
            "scrollbar-width" => self.extra_properties.get("scrollbar-width").cloned().unwrap_or_else(|| "auto".into()),
            "scrollbar-color" if crate::forced_colors_active() => "auto".to_string(),
            "font-variant-emoji" if crate::forced_colors_active() => {
                if self.font_variant_emoji_emoji { "emoji" } else { "text" }.to_string()
            }
            "column-width" => self.column_width.map_or_else(|| "auto".into(), |w| format!("{w}px")),
            "column-count" => self.column_count.map_or_else(|| "auto".into(), |n| n.to_string()),
            "translate" => self.translate.map_or_else(|| "none".into(), serialize_translate),
            "transform" => self.transform.map_or_else(String::new, |m| format!("matrix({})", m.map(num).join(", "))),
            "opacity" => num(self.opacity),
            "background-size" => crate::effects::size(&self.background_size),
            "background-position" => crate::effects::position(self.background_position),
            "border-radius" => match self.corner_radii {
                Some([a, b, c, d]) if b != d => format!("{} {} {} {}", px(a), px(b), px(c), px(d)),
                Some([a, b, c, _]) if a != c => format!("{} {} {}", px(a), px(b), px(c)),
                Some([a, b, ..]) => format!("{} {}", px(a), px(b)),
                None => self.border_radius_pct
                    .map(|p| format!("{}%", num(p * 100.0)))
                    .unwrap_or_else(|| px(self.border_radius)),
            },

            // --- typography ---
            "font-family" => self.font_family.clone().unwrap_or_default(),
            "font-size" => px(self.font_size),
            "font-variant-caps" | "font-stretch" => "normal".into(),
            "font-weight" => self.font_weight.to_string(),
            "font-style" => if self.italic { "italic" } else { "normal" }.to_string(),
            "unicode-bidi" => "normal".to_string(),
            "direction" => match self.direction {
                Direction::Ltr => "ltr".to_string(),
                Direction::Rtl => "rtl".to_string(),
            },
            "text-orientation" | "-webkit-text-orientation" => match self.text_orientation {
                TextOrientation::Mixed => "mixed",
                TextOrientation::Upright => "upright",
                TextOrientation::Sideways => "sideways",
            }.to_string(),
            "text-combine-upright" => match self.text_combine_upright {
                TextCombineUpright::None => "none".to_string(),
                TextCombineUpright::All => "all".to_string(),
                TextCombineUpright::Digits(n) => format!("digits {n}"),
            },
            "writing-mode" => match self.writing_mode {
                WritingMode::HorizontalTb => "horizontal-tb".to_string(),
                WritingMode::VerticalRl => "vertical-rl".to_string(),
                WritingMode::VerticalLr => "vertical-lr".to_string(),
                WritingMode::SidewaysRl => "sideways-rl".to_string(),
                WritingMode::SidewaysLr => "sideways-lr".to_string(),
            },
            "text-align" => match self.text_align {
                TextAlign::Start => "start",
                TextAlign::End => "end",
                TextAlign::Left => "left",
                TextAlign::Center => "center",
                TextAlign::LegacyRight => "-webkit-right",
                TextAlign::LegacyCenter => "-webkit-center",
                TextAlign::Right => "right",
            }
            .to_string(),
            "text-transform" => match self.text_transform {
                TextTransform::None => "none",
                TextTransform::Uppercase => "uppercase",
                TextTransform::Lowercase => "lowercase",
                TextTransform::Capitalize => "capitalize",
                TextTransform::MathAuto => "math-auto",
            }
            .to_string(),
            "font-kerning" => self.extra_properties.get("font-kerning").cloned().unwrap_or_else(|| "auto".into()),
            "letter-spacing" => {
                if self.letter_spacing == 0.0 {
                    "normal".to_string()
                } else {
                    px(self.letter_spacing)
                }
            }
            "line-height" => match self.line_height {
                Some(v) => px(v),
                None => "normal".to_string(),
            },
            "white-space" => match self.white_space {
                WhiteSpace::Normal => "normal",
                WhiteSpace::Nowrap => "nowrap",
                WhiteSpace::Pre => "pre",
                WhiteSpace::PreWrap => "pre-wrap",
                WhiteSpace::BreakSpaces => "break-spaces",
                WhiteSpace::PreLine => "pre-line",
            }
            .to_string(),
            "word-break" => match self.word_break {
                WordBreak::Normal => "normal",
                WordBreak::BreakAll => "break-all",
                WordBreak::KeepAll => "keep-all",
            }
            .to_string(),
            "clip" => self.clip_rect.as_deref().map_or_else(|| "auto".to_string(), |edges| {
                let parts = edges.map(|edge| edge.map_or_else(|| "auto".to_string(), px));
                format!("rect({})", parts.join(", "))
            }),
            "visibility" => match self.visibility {
                Visibility::Visible => "visible",
                Visibility::Hidden => "hidden",
                Visibility::Collapse => "collapse",
            }
            .to_string(),
            "quotes" => "auto".into(),
            "list-style-image" => "none".into(),
            "list-style-position" => "outside".into(),
            "list-style-type" => match self.list_style_type {
                ListStyleType::DisclosureOpen => "disclosure-open",
                ListStyleType::DisclosureClosed => "disclosure-closed",
                ListStyleType::Disc => "disc",
                ListStyleType::Circle => "circle",
                ListStyleType::Square => "square",
                ListStyleType::Decimal => "decimal",
                ListStyleType::None => "none",
            }
            .to_string(),
            "text-decoration-skip-ink" => "auto".into(),
            "text-decoration-thickness" => self.underline_style.thickness.map(px).unwrap_or_else(||"auto".into()),
            "text-underline-offset" => self.underline_style.offset.map(px).unwrap_or_else(||"auto".into()),
            "text-decoration-line" | "text-decoration" => {
                let mut parts = Vec::new();
                if self.underline {
                    parts.push("underline");
                }
                if self.overline {
                    parts.push("overline");
                }
                if self.line_through {
                    parts.push("line-through");
                }
                if parts.is_empty() {
                    "none".to_string()
                } else {
                    parts.join(" ")
                }
            }
            "vertical-align" => match self.vertical_align {
                VerticalAlign::Baseline => "baseline",
                VerticalAlign::Raise(v) => return px(v),
                VerticalAlign::Percent(v) => return format!("{}%", num(v)),
                VerticalAlign::Sub => "sub",
                VerticalAlign::Super => "super",
                VerticalAlign::TextTop => "text-top",
                VerticalAlign::TextBottom => "text-bottom",
                VerticalAlign::Top => "top",
                VerticalAlign::Middle => "middle",
                VerticalAlign::Bottom => "bottom",
            }
            .to_string(),

            // --- sizing ---
            "box-sizing" => if self.box_sizing == BoxSizing::BorderBox { "border-box".into() } else { "content-box".into() },
            "width" if self.width_fit_content => "fit-content".into(),
            "width" => size_value(self.width, self.width_pct, self.width_pct_offset),
            "height" => size_value(self.height, self.height_pct, self.height_pct_offset),
            "min-width" => self.extra_properties.get("min-width").cloned().or_else(|| self.min_width.map(size_constraint_str)).unwrap_or_else(|| "auto".to_string()),
            "min-height" => self.min_height.map(size_constraint_str).unwrap_or_else(|| "auto".to_string()),
            "max-width" => self.max_width_ch
                .and_then(|n| shapes::font_unit(self, "ch").map(|advance| px(n * advance)))
                .or_else(|| self.max_width.map(size_constraint_str))
                .unwrap_or_else(|| "none".to_string()),
            "max-height" => self.max_height.map(size_constraint_str).unwrap_or_else(|| "none".to_string()),

            // --- insets (position offsets) ---
            "top" => self.top.map(px).unwrap_or_else(|| "auto".to_string()),
            "right" => self.right.map(px).unwrap_or_else(|| "auto".to_string()),
            "bottom" => self.bottom.map(px).unwrap_or_else(|| "auto".to_string()),
            "left" => self.left.map(px).unwrap_or_else(|| "auto".to_string()),
            "inset" => format!(
                "{} {} {} {}",
                self.top.map(px).unwrap_or_else(|| "auto".to_string()),
                self.right.map(px).unwrap_or_else(|| "auto".to_string()),
                self.bottom.map(px).unwrap_or_else(|| "auto".to_string()),
                self.left.map(px).unwrap_or_else(|| "auto".to_string()),
            ),
            "image-resolution" => "1dppx".into(),
            "transition-delay" => "0s".into(),
            "scale" | "rotate" => "none".into(),
            "z-index" => self.z_index.map(|z| z.to_string()).unwrap_or_else(|| "auto".to_string()),

            // --- margin ---
            "margin-top" => margin_value(self.margin.top, self.margin_pct[0]),
            "margin-right" => margin_value(self.margin.right, self.margin_pct[1]),
            "margin-bottom" => margin_value(self.margin.bottom, self.margin_pct[2]),
            "margin-left" => margin_value(self.margin.left, self.margin_pct[3]),
            "margin" => edges_str(self.margin),

            // --- padding ---
            "padding-top" => px(self.padding.top),
            "padding-right" => px(self.padding.right),
            "padding-bottom" => px(self.padding.bottom),
            "padding-left" => px(self.padding.left),
            name if name.starts_with("scroll-padding") || name.starts_with("scroll-margin") => self.scroll_padding(name),
            "padding" => edges_str(self.padding),

            // --- border widths ---
            "outline-offset" => px(self.outline_offset),
            "border-top-width" => px(self.border.top),
            "border-right-width" => px(self.border.right),
            "border-bottom-width" => px(self.border.bottom),
            "border-left-width" => px(self.border.left),
            "border-width" => edges_str(self.border),
            "border-style" => sides_str(self.border_sides("-style")),
            "border-color" => sides_str(self.border_sides("-color")),
            "border-top-style" => self.border_styles[0].keyword().to_owned(),
            "border-right-style" => self.border_styles[1].keyword().to_owned(),
            "border-bottom-style" => self.border_styles[2].keyword().to_owned(),
            "border-left-style" => self.border_styles[3].keyword().to_owned(),
            // --- table ---
            "table-layout" => "auto".into(),
            "empty-cells" => "show".into(),
            "border-collapse" => match self.border_collapse {
                BorderCollapse::Separate => "separate",
                BorderCollapse::Collapse => "collapse",
            }
            .to_string(),
            "border-spacing" => match self.border_spacing_y {
                Some(y) if y != self.border_spacing => format!("{} {}",px(self.border_spacing),px(y)),
                _ => px(self.border_spacing),
            },

            // --- flex container ---
            "flex-direction" => match self.flex_direction {
                FlexDirection::Row => "row",
                FlexDirection::RowReverse => "row-reverse",
                FlexDirection::Column => "column",
                FlexDirection::ColumnReverse => "column-reverse",
            }
            .to_string(),
            "flex-wrap" => match self.flex_wrap {
                FlexWrap::NoWrap => "nowrap",
                FlexWrap::Wrap => "wrap",
                FlexWrap::WrapReverse => "wrap-reverse",
            }
            .to_string(),
            "flex-flow" => format!(
                "{} {}",
                self.get_property("flex-direction"),
                self.get_property("flex-wrap")
            ),
            "place-content" if self.align_content_css==self.justify_content_css=>self.align_content_css.clone(),
            "place-content"=>format!("{} {}",self.align_content_css,self.justify_content_css),
            "justify-content" => self.justify_content_css.clone(),
            "align-items" => self.align_items_css.clone(),
            "justify-items" => self.justify_items.clone(),
            "align-content" => self.align_content_css.clone(),

            // --- flex item ---
            "flex-grow" => num(self.flex_grow),
            "flex-shrink" => num(self.flex_shrink),
            "flex-basis" => self.flex_basis_css.clone(),
            "flex" => format!(
                "{} {} {}",
                num(self.flex_grow),
                num(self.flex_shrink),
                self.flex_basis_css
            ),
            "align-self" => self.align_self_css.clone(),
            "justify-self" => self.justify_self.clone(),
            "order" => self.order.to_string(),

            // --- gaps ---
            "grid-gap" => self.get_property("gap"),
            "grid-row-gap" => self.get_property("row-gap"),
            "grid-column-gap" => self.get_property("column-gap"),
            "row-gap" if self.row_gap_normal => "normal".into(),
            "column-gap" if self.column_gap_normal => "normal".into(),
            "row-gap" | "column-gap" => {
                let column = name == "column-gap";
                let length=if column {self.column_gap} else {self.row_gap};
                match self.gap_fractions[usize::from(column)] {
                    Some(p) if p!=0. && length!=0. => InsetValue::Calc{pct:p*100.,px:length}.serialize_specified(),
                    Some(p) if p != 0. => size_constraint_str(SizeConstraint::Pct(p)),
                    _ => px(if column { self.column_gap } else { self.row_gap }),
                }
            }
            "gap" => {
                let row = self.get_property("row-gap");
                let column = self.get_property("column-gap");
                if row == column { row } else { format!("{row} {column}") }
            }
            // --- grid ---
            "grid-lanes-direction" | "grid-lanes-pack" => "normal".into(),
            "fit-tolerance" => match &self.fit_tolerance {
                None => "infinite".into(),
                Some(InsetValue::Auto) => "normal".into(),
                Some(value) => value.serialize_specified(),
            },
            "grid-lanes" => {
                let values = crate::LANE_KEYS.map(|key|self.get_property(key));
                crate::serialize_lanes(&values.each_ref().map(String::as_str))
            }
            "grid" | "grid-template" => {
                let count = if name == "grid" {6} else {3};
                let values=crate::GRID_KEYS[..count].iter().map(|k|self.get_property(k)).collect::<Vec<_>>();
                crate::serialize_grid(&values.iter().map(String::as_str).collect::<Vec<_>>())
            }
            "break-inside" => "auto".into(),
            "grid-auto-flow" => "row".into(),
            "grid-area" | "grid-row" | "grid-column" => crate::grid_lines::shorthand(self,&name),
            "grid-row-start" | "grid-row-end" | "grid-column-start" | "grid-column-end" => "auto".into(),
            "grid-auto-rows" | "grid-auto-columns" => "auto".into(),
            "grid-template-areas" => "none".into(),
            "grid-template-columns" => tracks_str(&self.grid_template_columns),
            "grid-template-rows" => tracks_str(&self.grid_template_rows),

            // --- border / font shorthands (resolved value; not enumerated by property_names) ---
            // Each per-side `border-*` shorthand resolves to `<width> <style> <color>`.
            "border-top" | "border-right" | "border-bottom" | "border-left" => {
                ["width", "style", "color"].map(|part| self.get_property(&format!("{name}-{part}"))).join(" ")
            }
            // `border` sets every side alike, so differing sides have no serialization
            // (CSSOM § 6.7.2, "serialize a CSS value").
            "border" => {
                let [top, others @ ..] = self.border_sides("");
                if others.iter().all(|side| *side == top) { top } else { String::new() }
            }
            "box-shadow" => {
                if self.box_shadows.is_empty() {
                    "none".to_string()
                } else {
                    self.box_shadows
                        .iter()
                        .map(|s| {
                            // Computed form: `<color> <dx> <dy> <blur> [<spread>] [inset]`. The color
                            // is serialized first (matches resolved-value serialization).
                            let color = if s.color.a == 255 {
                                format!("rgb({}, {}, {})", s.color.r, s.color.g, s.color.b)
                            } else {
                                format!(
                                    "rgba({}, {}, {}, {})",
                                    s.color.r,
                                    s.color.g,
                                    s.color.b,
                                    num(s.color.a as f32 / 255.0)
                                )
                            };
                            let mut out = format!("{} {} {} {}", color, px(s.dx), px(s.dy), px(s.blur));
                            if s.spread != 0.0 {
                                out.push_str(&format!(" {}", px(s.spread)));
                            }
                            if s.inset {
                                out.push_str(" inset");
                            }
                            out
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            }
            "font" => FontShorthand {
                style: self.get_property("font-style"),
                caps: self.get_property("font-variant-caps"),
                weight: if self.font_weight == 400. { "normal".into() } else { self.get_property("font-weight") },
                stretch: self.get_property("font-stretch"),
                size: px(self.font_size),
                line_height: self.get_property("line-height"),
                family: self.font_family.clone().unwrap_or_else(|| "sans-serif".into()),
            }.serialize(),

            // Anything else this struct does not model: report empty so feature detection sees
            // "unsupported/untracked" (which is the correct, honest answer for those callers).
            _ => String::new(),
        }
    }

    /// The computed values of `border-<side><suffix>` in top, right, bottom, left order.
    fn border_sides(&self, suffix: &str) -> [String; 4] {
        ["top", "right", "bottom", "left"]
            .map(|side| self.get_property(&format!("border-{side}{suffix}")))
    }

    /// The CSSOM ["resolved value"](https://drafts.csswg.org/cssom/#resolved-value) of an inset
    /// longhand (`side` ∈ {top,right,bottom,left}), per the *property-like* `top`/`right`/`bottom`/
    /// `left` special-case.
    ///
    /// - `box_less` (display:none / no rendered box) or `position: static` → the **computed** value:
    ///   lengths absolutized to px, percentages preserved, `auto` preserved.
    /// - `position: sticky` → like static but percentages resolve against the containing block
    ///   (`basis`); `auto` is preserved.
    /// - `position: relative` → a used px length: a set side resolves against `basis`; an `auto`
    ///   side mirrors the negated opposite (or `0` when both are `auto`).
    /// - `position: absolute`/`fixed` → the used px value. Set sides and the over-constrained
    ///   "auto vs set" pairing (`basis − opposite`) are resolved here; the all-`auto` static-position
    ///   case needs layout we don't have synchronously, so it falls back to `0` (documented gap).
    ///
    /// `basis` is the containing-block extent on this side's axis (height for top/bottom, width for
    /// left/right); pass `f32::NAN` when unknown (box-less / static, where it's unused).
    pub fn resolved_inset(&self, side: EdgeSide, box_less: bool, basis: f32) -> String {
        let (spec, opposite) = match side {
            EdgeSide::Top => (self.top_spec, self.bottom_spec),
            EdgeSide::Bottom => (self.bottom_spec, self.top_spec),
            EdgeSide::Left => (self.left_spec, self.right_spec),
            EdgeSide::Right => (self.right_spec, self.left_spec),
            EdgeSide::All => return String::new(),
        };

        // No box, or insets that don't apply (static): the computed (specified) value.
        if box_less || self.position == Position::Static {
            return spec.serialize_specified();
        }

        match self.position {
            // Sticky preserves `auto`; otherwise resolve (percentages against the cb).
            Position::Sticky => match spec {
                InsetValue::Auto => "auto".to_string(),
                _ => px(spec.resolve_px(basis).unwrap_or(0.0)),
            },
            // Relative: opposite-pair auto rules, everything used-px.
            Position::Relative => {
                let used = match spec {
                    InsetValue::Auto => match opposite.resolve_px(basis) {
                        Some(o) => -o, // start auto, end set → mirror the negated opposite
                        None => 0.0,   // both auto → 0
                    },
                    _ => spec.resolve_px(basis).unwrap_or(0.0),
                };
                px(used)
            }
            // Absolute / fixed: resolve what we can without layout.
            Position::Absolute | Position::Fixed => {
                let used = match spec {
                    InsetValue::Auto => match opposite.resolve_px(basis) {
                        // Over-constrained "auto vs set": stretch to fill (basis − opposite).
                        Some(o) => basis - o,
                        // Both auto → static position; needs layout we lack. Approximate as 0.
                        None => 0.0,
                    },
                    _ => spec.resolve_px(basis).unwrap_or(0.0),
                };
                px(used)
            }
            Position::Static => unreachable!(),
        }
    }

    /// The CSS property names this `ComputedStyle` can return a (non-empty) value for, in a stable
    /// order. Backs `getComputedStyle(el).length`/`item(i)`/index access/iteration. Shorthands are
    /// included (browsers enumerate them too).
    pub fn property_names(&self) -> Vec<&'static str> {
        const NAMES: &[&str] = &[
            "display",
            "position",
            "anchor-name",
            "position-anchor",
            "position-area",
            "position-try-fallbacks",
            "overlay",
            "contain-intrinsic-size",
            "contain-intrinsic-width",
            "contain-intrinsic-height",
            "contain-intrinsic-inline-size",
            "contain-intrinsic-block-size",
            "color",
            "cursor",
            "background-color",
            "border-color",
            "border-top-color",
            "border-right-color",
            "border-bottom-color",
            "border-left-color",
            "table-layout",
            "empty-cells",
            "border-collapse",
            "border-spacing",
            "opacity",
            "border-radius",
            "font-size",
            "font-weight",
            "font-style",
            "text-align",
            "text-transform",
            "font-kerning",
            "letter-spacing",
            "word-spacing",
            "text-indent",
            "shape-outside",
            "shape-margin",
            "outline-offset",
            "background-size",
            "background-position",
            "background-clip",
            "transform-origin",
            "perspective",
            "mask-size",
            "clip-path",
            "transition-duration",
            "transition-behavior",
            "scroll-snap-type",
            "scroll-axis-lock",
            "scroll-marker-group",
            "scroll-target-group",
            "scrollbar-gutter",
            "overflow-clip-margin",
            "block-ellipsis",
            "continue",
            "max-lines",
            "border-top-left-radius",
            "border-top-right-radius",
            "border-bottom-left-radius",
            "border-bottom-right-radius",
            "object-fit",
            "object-position",
            "text-overflow",
            "tab-size",
            "hyphens",
            "hyphenate-character",
            "hyphenate-limit-chars",
            "line-break",
            "overflow-x",
            "overflow-y",
            "overflow-wrap",
            "word-wrap",
            "word-break",
            "hanging-punctuation",
            "text-align-all",
            "text-align-last",
            "text-autospace",
            "text-fit",
            "text-group-align",
            "text-justify",
            "text-spacing",
            "text-spacing-trim",
            "text-wrap",
            "text-wrap-mode",
            "text-wrap-style",
            "white-space-collapse",
            "word-space-transform",
            "line-height",
            "white-space",
            "list-style-type",
            "text-decoration",
            "text-underline-offset",
            "text-decoration-thickness",
            "text-decoration-line",
            "vertical-align",
            "width",
            "height",
            "min-width",
            "min-height",
            "max-width",
            "max-height",
            "top",
            "right",
            "bottom",
            "left",
            "inset",
            "z-index",
            "margin",
            "margin-top",
            "margin-right",
            "margin-bottom",
            "margin-left",
            "padding",
            "padding-top",
            "padding-right",
            "padding-bottom",
            "padding-left",
            "border-width",
            "border-top-width",
            "border-right-width",
            "border-bottom-width",
            "border-left-width",
            "flex-direction",
            "flex-wrap",
            "justify-content",
            "align-items",
            "justify-items",
            "align-content",
            "flex-grow",
            "flex-shrink",
            "flex-basis",
            "align-self",
            "justify-self",
            "order",
            "row-gap",
            "column-gap",
            "gap",
            "grid-template-columns",
            "grid-template-rows",
            // `direction` and `unicode-bidi` are the two properties NOT reset by the `all` shorthand;
            // getComputedStyle enumerates them (with their inherited/initial keyword) so author code
            // iterating computed longhands sees them. Their values come from `get_property` below.
            "direction",
            "unicode-bidi",
            // Logical longhands are enumerated in computed style (logical shorthands are not).
            "inline-size",
            "block-size",
            "min-inline-size",
            "min-block-size",
            "max-inline-size",
            "max-block-size",
            "margin-block-start",
            "margin-block-end",
            "margin-inline-start",
            "margin-inline-end",
            "scroll-padding-top",
            "scroll-padding-right",
            "scroll-padding-bottom",
            "scroll-padding-left",
            "scroll-padding-block-start",
            "scroll-padding-block-end",
            "scroll-padding-inline-start",
            "scroll-padding-inline-end",
            "padding-block-start",
            "padding-block-end",
            "padding-inline-start",
            "padding-inline-end",
            "inset-block-start",
            "inset-block-end",
            "inset-inline-start",
            "inset-inline-end",
            "border-block-start-width",
            "border-block-end-width",
            "border-inline-start-width",
            "border-inline-end-width",
            "border-block-start-style",
            "border-block-end-style",
            "border-inline-start-style",
            "border-inline-end-style",
            "border-block-start-color",
            "border-block-end-color",
            "border-inline-start-color",
            "border-inline-end-color",
        ];
        // Every name here maps to a tracked field, so all are non-empty.
        NAMES.to_vec()
    }
}
