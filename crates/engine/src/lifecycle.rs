use crate::*;

// A memory cache hit can arrive in a single callback. Bound speculative
// parsing and layout to the same prefix used for a streamed response.
const PREVIEW_PREFIX_BYTES: usize = 32 * 1024;
const HEAD_RETRY_BYTES: usize = 2 * PREVIEW_PREFIX_BYTES;
const FULL_PREVIEW_BYTES: usize = 512 * 1024;

type ComputedCascade = (HashMap<dom::NodeId, style::ComputedStyle>, bool);
type PrefixStyles = (NavigationCss, Vec<css::Stylesheet>);

enum PrefixCss {
    Cached,
    Fetch,
}

struct PendingCss {
    doc: dom::Document,
    worker: std::thread::JoinHandle<PrefixStyles>,
}

// The session can measure text with the published web fonts on a script
// geometry read. Only eager child contexts need geometry before intersection.
fn needs_eager_frame_geometry(doc: &dom::Document) -> bool {
    (0..doc.len()).any(|i| {
        let dom::NodeData::Element(el) = &doc.get(dom::NodeId(i)).data else {
            return false;
        };
        el.tag == "frame"
            || (el.tag == "iframe"
                && !el
                    .attrs
                    .get("loading")
                    .is_some_and(|v| v.eq_ignore_ascii_case("lazy")))
    })
}

fn preview_document(bytes: &[u8], mime: &str) -> Option<dom::Document> {
    let prefix = &bytes[..bytes.len().min(PREVIEW_PREFIX_BYTES)];
    // Only extend a head-only prefix. Once a body is available the CSS
    // worker and the painter must keep using the same bytes, even at EOF.
    parse_preview(prefix, mime).or_else(|| {
        if bytes.len() < HEAD_RETRY_BYTES {
            return None;
        }
        parse_preview(&bytes[..HEAD_RETRY_BYTES], mime)
    })
}

fn parse_preview(prefix: &[u8], mime: &str) -> Option<dom::Document> {
    let doc = html::parse_bytes(prefix, mime);
    // A large head may span multiple chunks. Leave the previous page's
    // parsed styles intact until there is a body to paint.
    if !(0..doc.len()).any(|i| {
        let node = doc.get(dom::NodeId(i));
        !node.children.is_empty()
            && matches!(&node.data, dom::NodeData::Element(el) if el.tag == "body")
    }) {
        return None;
    }
    Some(doc)
}

// Fetch only sheets discovered in the same bounded, stable prefix used for
// painting. Never join the worker inside a response callback until it finishes:
// a single-threaded server may need to finish sending HTML before serving CSS.
fn start_prefix_css(bytes: &[u8], url: &str, mime: &str) -> Option<PendingCss> {
    let doc = preview_document(bytes, mime)?;
    let base = base_url(&doc, url);
    let mut css = NavigationCss::default();
    let sources = css.document_sources(&doc, &base, false);
    if sources.is_empty() {
        return None;
    }
    let observer = net::NetworkObserver::current();
    let worker = std::thread::Builder::new()
        .spawn(move || {
            let _guard = observer.enter();
            let (sheets, _) = css.collect(sources, &base);
            (css, sheets)
        })
        .ok()?;
    Some(PendingCss { doc, worker })
}

type PendingFace<'a> = (String, (u16, u16), &'a css::FontFaceRule);

// Only the first source can be requested before earlier candidates are
// decoded. Decode independent responses on the existing download threads.
fn fetch_independent_fonts(
    batch: &[PendingFace],
    doc_base: &str,
    cache: &font::WebFontCache,
) -> HashMap<String, Option<font::PreparedFont>> {
    if batch.len() < 2 {
        return HashMap::new();
    }
    std::thread::scope(|scope| {
        let mut jobs = HashMap::new();
        for (_, _, ff) in batch {
            let Some(src) = ff.src.first() else { continue };
            if src
                .get(..5)
                .is_some_and(|s| s.eq_ignore_ascii_case("data:"))
            {
                continue;
            }
            let Some(url) = resolve_url(ff.base_url.as_deref().unwrap_or(doc_base), src) else {
                continue;
            };
            if cache.failed_urls.contains(&url)
                || !(url.starts_with("https://") || url.starts_with("http://"))
            {
                continue;
            }
            jobs.entry(url).or_insert_with_key(|url| {
                let observer = net::NetworkObserver::current();
                let url = url.clone();
                scope.spawn(move || {
                    let _guard = observer.enter();
                    net::fetch_page_resource(&url)
                        .ok()
                        .map(|resp| cache.prepare(resp.body))
                })
            });
        }
        jobs.into_iter()
            .map(|(url, job)| (url, job.join().unwrap()))
            .collect::<HashMap<_, _>>()
    })
}

// A font-face declaration alone does not request a font. Recheck after
// scripts run. Keep unknown selectors and canvas font selection eager.
fn unused_web_font(styles: &[css::Stylesheet], doc: &dom::Document, family: &str) -> bool {
    // Descriptors have decoded family names, but the declaration text
    // still contains CSS escapes. Check both before skipping a download.
    let mentions = |value: &str| {
        value.to_ascii_lowercase().contains(family)
            || (value.contains('\\')
                && css::decode_family_string(&value.chars().collect::<Vec<_>>())
                    .is_none_or(|name| name.to_ascii_lowercase().contains(family)))
    };
    // A library can advertise optional faces through custom properties
    // without ever consuming them. Keep indirect and escaped uses eager.
    let referenced = |property: &str| {
        let uses = |value: &str| value.contains(property) || value.contains('\\');
        styles
            .iter()
            .flat_map(|sheet| sheet.rules.iter())
            .any(|rule| {
                rule.declarations.iter().any(|(name, value)| {
                    (matches!(name.as_str(), "font" | "font-family") || name.starts_with("--"))
                        && uses(value)
                })
            })
            || (0..doc.len()).any(|i| {
                let dom::NodeData::Element(el) = &doc.get(dom::NodeId(i)).data else {
                    return false;
                };
                ["style", "font-family"]
                    .iter()
                    .any(|attr| el.attrs.get(*attr).is_some_and(|v| uses(v)))
            })
    };
    let mut classes = Vec::new();
    for rule in styles.iter().flat_map(|sheet| sheet.rules.iter()) {
        if !rule.declarations.iter().any(|(name, value)| {
            if !matches!(name.as_str(), "font" | "font-family") && !name.starts_with("--") {
                return false;
            }
            mentions(value) && (!name.starts_with("--") || referenced(name))
        }) {
            continue;
        }
        for selector in &rule.selectors {
            let Some(rest) = selector.strip_prefix('.') else {
                return false;
            };
            let class = rest.split_once(':').map_or(rest, |(name, _)| name);
            if class.is_empty()
                || !class
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                return false;
            }
            classes.push(class);
        }
    }
    !(0..doc.len()).any(|i| {
        let dom::NodeData::Element(el) = &doc.get(dom::NodeId(i)).data else {
            return false;
        };
        // Script can create the first matching element and measure it in
        // the same task. The initial DOM alone cannot prove that a class
        // selector referencing this face will stay unused.
        el.tag == "canvas"
            || (el.tag == "script" && !classes.is_empty())
            || el
                .classes()
                .any(|name| classes.iter().any(|class| class.eq_ignore_ascii_case(name)))
            || ["style", "face", "font-family"]
                .iter()
                .any(|attr| el.attrs.get(*attr).is_some_and(|v| mentions(v)))
    })
}

#[test]
fn escaped_font_references_match_decoded_face_names() {
    let doc = html::parse("<p>Text");
    for rule in [
        r"body{font-family:Demo Sans\ 3, sans-serif}",
        r"p{font:12px Demo Sans\20 3}",
        r":root{--face:Demo Sans\ 3}",
    ] {
        let sheets = [css::parse(rule)];
        assert!(!unused_web_font(&sheets, &doc, "demo sans 3"));
        assert!(unused_web_font(&sheets, &doc, "other face"));
    }
    let inline = html::parse(r#"<p style="font-family:Demo Sans\ 3">Text"#);
    assert!(!unused_web_font(&[], &inline, "demo sans 3"));
}

#[test]
fn optional_font_properties_need_a_reference() {
    let sheet = ":root{--icons:Icons} .icon{font-family:Icons}";
    let doc = html::parse("<p>Text");
    assert!(unused_web_font(&[css::parse(sheet)], &doc, "icons"));
    for markup in [
        "<i class=icon>",
        "<p style='font-family:var(--icons)'>",
        "<canvas>",
    ] {
        assert!(!unused_web_font(
            &[css::parse(sheet)],
            &html::parse(markup),
            "icons"
        ));
    }
    for use_site in [
        "p{font:12px var(--icons)}",
        ":root{--alt:var(--icons)}p{font-family:var(--alt)}",
        "p{font-family:var(--missing,var(--icons))}",
        r"p{font-family:var(--ic\6f ns)}",
    ] {
        assert!(!unused_web_font(
            &[css::parse(sheet), css::parse(use_site)],
            &doc,
            "icons"
        ));
    }
}

#[test]
fn font_declarations_need_a_consumer() {
    let sheets = [css::parse("@font-face{font-family:Demo;src:url(demo.ttf)}")];
    assert!(unused_web_font(&sheets, &html::parse("<p>Text"), "demo"));
    assert!(unused_web_font(
        &sheets,
        &html::parse("<script src=app.js></script>"),
        "demo"
    ));
    for markup in [
        "<font face=Demo>",
        "<svg><text font-family='Demo'>x</text></svg>",
        "<canvas>",
        "<p style='font:12px Demo'>",
    ] {
        assert!(!unused_web_font(&sheets, &html::parse(markup), "demo"));
    }
}

#[test]
fn class_font_checks_pseudo_elements_and_inline_overrides() {
    let sheets = [css::parse(
        ".icon{font:14px Icons}.alert:before{font-family:Icons}",
    )];
    assert!(unused_web_font(&sheets, &html::parse("<p>text"), "icons"));
    for markup in [
        "<i class=icon>",
        "<p class='other alert'>",
        "<script type=module src=items.js></script>",
        "<p style='font-family:Icons'>",
    ] {
        assert!(!unused_web_font(&sheets, &html::parse(markup), "icons"));
    }
    assert!(!unused_web_font(
        &[css::parse("body{font-family:Icons}")],
        &html::parse("<p>"),
        "icons"
    ));
}

/// CSS Overflow §3.3 propagates body overflow to the viewport only when
/// both axes on the HTML root are visible. A viewport clip acts as hidden.
fn viewport_scroll_hidden(
    axis: &str,
    doc: &dom::Document,
    styles: &HashMap<dom::NodeId, style::ComputedStyle>,
) -> bool {
    let child = |id, tag: &str| {
        doc.get(id).children.iter().copied().find(|&node| {
            matches!(&doc.get(node).data, dom::NodeData::Element(el) if el.tag.eq_ignore_ascii_case(tag))
        })
    };
    let Some(html) = child(doc.root(), "html") else {
        return false;
    };
    let Some(root) = styles.get(&html) else {
        return false;
    };
    let source = if root.get_property("overflow") == "visible" {
        child(html, "body")
            .and_then(|id| styles.get(&id))
            .filter(|s| s.display != style::Display::None)
            .unwrap_or(root)
    } else {
        root
    };
    matches!(source.get_property(axis).as_str(), "hidden" | "clip")
}

/// Overlay thumbs share one visibility animation without reserving layout space.
#[derive(Default)]
pub(crate) struct OverlayScrollbars {
    pub(crate) last_activity: Option<Instant>,
    offset: (f32, f32),
    axes: (bool, bool),
}

impl OverlayScrollbars {
    const HOLD: f32 = 0.6;
    const FADE: f32 = 0.2;

    pub(crate) fn needs_paint(&self) -> bool {
        self.last_activity
            .is_some_and(|time| time.elapsed().as_secs_f32() >= Self::HOLD)
    }

    fn opacity(&mut self, offset: (f32, f32), axes: (bool, bool)) -> f32 {
        if offset != self.offset || axes != self.axes {
            self.offset = offset;
            self.axes = axes;
            self.last_activity = (axes.0 || axes.1).then(Instant::now);
        }
        let Some(start) = self.last_activity else {
            return 0.;
        };
        let opacity =
            (1. - (start.elapsed().as_secs_f32() - Self::HOLD) / Self::FADE).clamp(0., 1.);
        if opacity == 0. {
            self.last_activity = None;
        }
        opacity
    }
}

impl LayoutCache {
    pub(crate) fn clamp_scroll_x(&self, x: f32) -> f32 {
        let range = (self.content_w - self.dw as f32).max(0.);
        if self.root.viewport_reversed_x {
            x.clamp(-range, 0.)
        } else {
            x.clamp(0., range)
        }
    }
    pub(crate) fn clamp_scroll_y(&self, y: f32) -> f32 {
        y.min((self.content_h - self.dh as f32).max(0.))
    }
}

impl Engine {
    /// Whether the document has reachable text, replaced content or a control.
    /// Used by headless navigation to distinguish empty app shells from content.
    pub fn has_layout_content(&self) -> bool {
        fn contains_content(b: &layout::LayoutBox) -> bool {
            use layout::BoxContent;
            if b.style.opacity <= 0. {
                return false;
            }
            let r = b.dimensions.content;
            // Skip links are often parked above or left of the scroll origin
            // until focused. Content below the fold still counts, and children
            // can escape their parent's bounds or restore visibility.
            let reachable = b.style.visible
                && r.width > 0.
                && r.height > 0.
                && r.x + r.width > 0.
                && r.y + r.height > 0.;
            if reachable {
                match &b.content {
                    BoxContent::Text(text) if !text.trim().is_empty() => return true,
                    BoxContent::Image(_) | BoxContent::Widget(_) => return true,
                    _ => {}
                }
            }
            b.children.iter().any(contains_content)
        }
        self.layout_cache
            .as_ref()
            .is_some_and(|cache| contains_content(&cache.root))
    }

    /// Prepare one single-use, blank script environment while the tab is idle.
    pub fn prepare_navigation(&self) {
        self.js_context.prepare_navigation();
    }

    /// For hosts with a regular tick loop, return from navigation after the
    /// lifecycle checkpoint and leave queued work for subsequent ticks.
    pub fn defer_startup_tasks(&self) {
        self.js_context.defer_startup_tasks();
    }

    pub fn interrupt_handle(&self) -> InterruptHandle {
        InterruptHandle(self.js_context.clone())
    }
    pub fn new() -> Self {
        Self::with_font(SystemFont::load())
    }

    /// Opt into device-backed page rasterization. Other hosts retain software
    /// rendering and never initialize a graphics adapter.
    #[cfg(feature = "gpu-paint")]
    pub fn set_gpu_paint(&mut self, enabled: bool) {
        self.gpu_paint = enabled;
    }

    /// Construct a tab with an already parsed host font, skipping system discovery.
    pub fn with_default_font(font: SystemFont) -> Self {
        let engine = Self::with_font(Some(font));
        {
            let _host = engine.js_context.enter();
            engine.font.as_ref().unwrap().install_js_font();
            engine.sync_page_measurer();
        }
        engine
    }

    pub(crate) fn with_font(font: Option<SystemFont>) -> Self {
        let js_context = js::HostContext::default();
        {
            let _host = js_context.enter();
            js::set_device_metrics(800, 600, 1.0);
        }
        Engine {
            js_context,
            vp_w: 800,
            vp_h: 600,
            scale: 1.0,
            state: LoadState::Empty,
            font,
            font_faces: HashMap::new(),
            animations: Default::default(),
            web_font_cache: Default::default(),
            raster_cache: Default::default(),
            script_fonts: Default::default(),
            active_fonts: None,
            scroll_x: 0.,
            scrollbars: OverlayScrollbars::default(),
            scroll_y: 0.0,
            fragment_anchor: None,
            is_dark: false,
            reduced_motion: false,
            contrast: style::ContrastPreference::NoPreference,
            forced_colors: false,
            last_navigation_was_download: false,
            layout_cache: None,
            skipped_content: HashMap::new(),
            element_scroll_offsets: HashMap::new(),
            framebuffer: None,
            session: None,
            retiring: None,
            focused_node: None,
            focus_value: None,
            hovered_node: None,
            pointer_position: None,
            pointer_scroll: (0., 0.),
            prev_intersecting: HashMap::new(),
            prev_size: HashMap::new(),
            frame_cb: None,
            selection: None,
            inspect_node: None,
            canvas_bitmaps: HashMap::new(),
            svg_bitmaps: HashMap::new(),
            mask_sources: HashMap::new(),
            mask_bitmaps: HashMap::new(),
            favicon: None,
            verified_ipfs: false,
            bg_sources: HashMap::new(),
            fixed_bg_scroll: None,
            transparent_canvas: false,
            gpu_paint: false,
            bg_bitmaps: HashMap::new(),
            canvas_bg: None,
            navigation_css: None,
            videos: media::Videos::default(),
            video_waker: None,
            background_media: false,
            open_audio: None,
            picture_in_picture_enabled: false,
            frame_renderers: HashMap::new(),
            frame_snapshots: None,
            frame_canvas_lists: None,
            frame_scroll_offsets: None,
        }
    }

    /// Ensure layout has a default face, preserving the system font when available.
    /// Returns false if neither system discovery nor the supplied font succeeded.
    pub fn ensure_default_font(&mut self, fallback: &[u8]) -> bool {
        self.font.is_some() || self.set_font_data(fallback.to_vec())
    }

    /// Set the default page font from host-supplied TrueType/OpenType or WOFF2 bytes.
    /// Desktop shells can bundle a font instead of relying on OS-specific discovery paths.
    /// Invalid data leaves the current font and rendered frame unchanged.
    pub fn set_font_data(&mut self, bytes: Vec<u8>) -> bool {
        let _host = self.js_context.enter();
        let Some(font) = SystemFont::from_bytes(bytes) else {
            return false;
        };
        font.install_js_font();
        self.font = Some(font);
        self.sync_page_measurer();
        self.frame_renderers.clear();
        self.videos = media::Videos::default();
        self.layout_cache = None;
        self.framebuffer = None;
        // Canvas/SVG text and geometry may have used the old default face. Rebuild on render.
        self.canvas_bitmaps.clear();
        self.svg_bitmaps.clear();
        true
    }

    /// Install (or clear, with `None`) the progressive-load frame callback. When set, `load_url`
    /// invokes `cb(ctx, frame_view)` synchronously on the load thread each time it paints a partial
    /// or final frame as HTML streams in. The `FrameView` pixels are valid only for the duration of
    /// the call (the engine reuses its buffer) — the callback must copy synchronously.
    pub fn set_frame_callback(&mut self, cb: Option<(FrameCallback, *mut std::ffi::c_void)>) {
        self.frame_cb = cb;
    }

    /// Scroll the page by `dy` device pixels (positive = down). The upper bound is clamped
    /// against the document height on the next `render`.
    pub fn scroll_by(&mut self, dy: f32) {
        if !self
            .layout_cache
            .as_ref()
            .is_some_and(|c| c.viewport_scroll_hidden)
        {
            self.fragment_anchor = None;
            self.scroll_y = (self.scroll_y + dy).max(0.0);
        }
    }

    /// Move the window in screen CSS pixels without resizing its viewport.
    pub fn set_window_position(&self, x: i32, y: i32) {
        let _host = self.js_context.enter();
        js::set_window_position(x, y);
    }

    pub fn set_viewport(&mut self, w: u32, h: u32, scale: f32) {
        let _host = self.js_context.enter();
        let (w, h) = (w.max(1), h.max(1));
        let scale = if scale > 0.0 { scale } else { 1.0 };
        let unchanged = (self.vp_w, self.vp_h, self.scale) == (w, h, scale);
        self.vp_w = w;
        self.vp_h = h;
        self.scale = scale;
        // Seed this engine's host context even before its first document is loaded.
        js::set_device_metrics(self.vp_w, self.vp_h, self.scale);
        if unchanged {
            return;
        }
        // Equal device dimensions can still hide a different CSS viewport or DPR.
        self.layout_cache = None;
        if self.session.is_none() {
            return;
        }
        // Re-lay out at the new size and push the geometry BEFORE dispatching `resize`. A resize
        // handler exists to measure, and `clientWidth`/`getBoundingClientRect` read the pushed rect
        // table rather than the globals set above — so dispatching first lets handlers observe the
        // pre-resize layout and cache the wrong values. Dropping the cache forces the pass, since
        // `ensure_layout` short-circuits on an unchanged device size.
        let dw = ((self.vp_w as f32) * self.scale).round().max(1.0) as u32;
        let dh = ((self.vp_h as f32) * self.scale).round().max(1.0) as u32;
        if self.ensure_layout(dw, dh, 0.0) {
            self.push_layout_rects();
        }
        // A context that already exists was seeded at load and would otherwise keep the size it
        // loaded at forever, so push the new metrics into it and fire `resize`. Mirrors
        // `set_color_scheme`: adopt whatever the handlers mutated so the next render sees it.
        if let Some(session) = &self.session {
            let (mut snapshot, console) =
                session.notify_viewport_changed(self.vp_w, self.vp_h, self.scale);
            snapshot.prune_invalid();
            if let LoadState::Loaded {
                doc, console: c, ..
            } = &mut self.state
            {
                *doc = Some(snapshot);
                c.extend(console);
            }
            // Handlers commonly restyle or rebuild a component on resize, so re-cascade on the
            // next render rather than painting the layout computed before they ran.
            self.layout_cache = None;
        }
    }

    /// Set the effective OS appearance (Dark/Light). Pushed by the host on launch and on every
    /// Light/Dark toggle. Surfaces the flag to:
    ///   - page JS: `matchMedia('(prefers-color-scheme: dark)').matches` and a `change` event on
    ///     existing `MediaQueryList`s, and
    ///   - the CSS cascade: `@media (prefers-color-scheme: dark|light)` rules,
    /// then invalidates the layout cache so the next `render` re-cascades with the new appearance.
    pub fn set_color_scheme(&mut self, is_dark: bool) {
        let _host = self.js_context.enter();
        if self.is_dark == is_dark {
            return; // no change → don't churn the layout cache / re-dispatch
        }
        self.is_dark = is_dark;
        // Browser-owned JS settings and this thread's cascade settings.
        js::set_color_scheme_dark(is_dark);
        style::set_color_scheme_dark(is_dark);
        // Re-cascade on the next render so @media (prefers-color-scheme) rules re-apply.
        self.layout_cache = None;
        self.invalidate_frame_layouts();
        // Fire `change` on live MediaQueryLists in the page, adopting any DOM mutations the
        // handlers make so they're reflected on the next render.
        if let Some(session) = &self.session {
            let (mut snapshot, console) = session.notify_color_scheme_changed();
            snapshot.prune_invalid();
            if let LoadState::Loaded {
                doc, console: c, ..
            } = &mut self.state
            {
                *doc = Some(snapshot);
                c.extend(console);
            }
        }
    }

    /// Updates `@media (prefers-reduced-motion)`, `@media (prefers-contrast)`, and
    /// `@media (forced-colors)` for both the CSS cascade and JS `matchMedia`.
    pub fn set_media_preferences(
        &mut self,
        reduced_motion: bool,
        contrast: style::ContrastPreference,
        forced_colors: bool,
    ) {
        let _host = self.js_context.enter();
        if self.reduced_motion == reduced_motion
            && self.contrast == contrast
            && self.forced_colors == forced_colors
        {
            return;
        }
        self.reduced_motion = reduced_motion;
        self.contrast = contrast;
        self.forced_colors = forced_colors;
        js::set_prefers_reduced_motion(reduced_motion);
        js::set_prefers_contrast(contrast);
        js::set_forced_colors(forced_colors);
        style::set_prefers_reduced_motion(reduced_motion);
        style::set_prefers_contrast(contrast);
        style::set_forced_colors(forced_colors);
        self.layout_cache = None;
        self.invalidate_frame_layouts();
        if let Some(session) = &self.session {
            let (mut snapshot, console) = session.notify_color_scheme_changed();
            snapshot.prune_invalid();
            if let LoadState::Loaded {
                doc, console: c, ..
            } = &mut self.state
            {
                *doc = Some(snapshot);
                c.extend(console);
            }
        }
    }

    /// Fetch `url` (streaming) and remember the outcome, painting INCREMENTALLY as the HTML body
    /// arrives so the page appears before the full download finishes. Returns 0 on success, -1 on
    /// network error.
    ///
    /// Single-threaded by design: all streaming, partial parsing/rendering, and frame callbacks run
    /// on the caller's thread inside this call. The caller owns the engine for the whole load and
    /// does not tick/render concurrently.
    ///
    /// Streaming structure:
    /// 1. Reset per-navigation state (scroll/caches/focus/hover/observers/network log).
    /// 2. Feed each network chunk into a [`html::StreamParser`]; throttled to at most every
    ///    [`PARTIAL_PAINT_INTERVAL`], take a partial DOM snapshot, install it as a PARTIAL loaded
    ///    state with INLINE-ONLY styles (no blocking network), paint, and emit a frame.
    /// 3. After the body finishes, run the EXACT same finalize as the non-streaming path
    ///    (`finish` → base_url → `start_session` (Lumen) → full `collect_stylesheets` (external CSS) →
    ///    `collect_images` → `prune_invalid` → `deliver_observations`), so the FINAL state and frame
    ///    are byte-for-byte what the engine produced before — streaming only ADDS earlier frames.
    /// The URL currently committed in this engine — the *resolved* final URL after fixup, HSTS
    /// upgrade, redirects, and any http fallback — or `None` if nothing has loaded. Shells read this
    /// after a load so the address bar shows the real address (e.g. the http page a defaulted-https
    /// navigation fell back to, or the https page an HSTS pin forced).
    pub fn current_url(&self) -> Option<&str> {
        match &self.state {
            LoadState::Loaded { url, .. } | LoadState::Failed { url, .. } => Some(url.as_str()),
            LoadState::Empty => None,
        }
    }

    /// True only for a document committed by the CID-verifying transport.
    pub fn verified_ipfs(&self) -> bool {
        self.verified_ipfs
    }

    /// The current page's decoded favicon as straight-alpha RGBA8 `(pixels, width, height)`, or
    /// `None` if the page has no (loadable) icon. The shell renders it in the tab + address bar.
    pub fn favicon(&self) -> Option<(&[u8], u32, u32)> {
        self.favicon
            .as_ref()
            .map(|f| (f.rgba.as_slice(), f.width, f.height))
    }

    /// Request the committed document's icon without blocking page input.
    pub fn request_favicon(&self) -> Option<std::sync::mpsc::Receiver<std::sync::Arc<Favicon>>> {
        let LoadState::Loaded {
            url,
            doc: Some(doc),
            ..
        } = &self.state
        else {
            return None;
        };
        let icon = resolve_favicon_url(doc, &base_url(doc, url), url)?;
        Some(favicon::request(url, icon, self.font.clone()))
    }

    pub fn load_url(&mut self, url: &str) -> i32 {
        self.load_url_until(url, None)
    }

    /// Limit the top-level network request to the caller's remaining navigation budget.
    pub fn load_url_until(&mut self, url: &str, deadline: Option<Instant>) -> i32 {
        self.load_url_inner(url, true, None, deadline, None)
    }
    pub fn load_form_until(
        &mut self,
        url: &str,
        deadline: Option<Instant>,
        body: Option<&str>,
    ) -> i32 {
        self.load_url_inner(url, true, None, deadline, body)
    }

    /// Offer an early paint while scripts and other resources are pending.
    /// Shells can call `request_favicon` separately after the page commits.
    pub fn load_page(&mut self, url: &str, preview: impl FnMut(Framebuffer)) -> i32 {
        self.load_page_with_body(url, None, preview)
    }
    /// Returns `true` if the most recent navigation handed off its response to the active
    /// `net::DownloadHandler` instead of replacing the current document.
    pub fn last_navigation_was_download(&self) -> bool {
        self.last_navigation_was_download
    }

    pub fn load_page_with_body(
        &mut self,
        url: &str,
        body: Option<&str>,
        mut preview: impl FnMut(Framebuffer),
    ) -> i32 {
        // When a download handler is active, preserve the current document and session until the
        // response commits body chunks so attachment downloads leave the active page intact.
        if net::has_download_handler() {
            self.prepare_navigation();
            return self.load_url_inner(url, false, Some(&mut preview), None, body);
        }
        // Wait for author code and child realms to stop, but allow one old
        // heap to be released in parallel. Join it by the next load or close.
        self.retiring = self.session.take().map(js::Session::retire);
        self.prepare_navigation();
        // A large tree can take longer to destroy than the next page takes
        // to paint. Release it alongside navigation, retaining the stylesheet
        // data for reuse. Join before returning so retired trees cannot pile up.
        let large = self.layout_cache.as_ref().is_some_and(|cache| {
            cache.styles.len() * std::mem::size_of::<style::ComputedStyle>() >= 16 * 1024 * 1024
        });
        if large {
            let layout = self.layout_cache.take();
            let previous = match &mut self.state {
                LoadState::Loaded { doc, .. } => doc.take(),
                _ => None,
            };
            return std::thread::scope(|scope| {
                let _ = std::thread::Builder::new()
                    .name("layout-cleanup".into())
                    .spawn_scoped(scope, move || drop((layout, previous)));
                self.load_url_inner(url, false, Some(&mut preview), None, body)
            });
        }
        self.load_url_inner(url, false, Some(&mut preview), None, body)
    }

    fn take_navigation_css(&mut self) -> NavigationCss {
        if let (Some(mut old), LoadState::Loaded { styles, .. }) =
            (self.navigation_css.take(), &mut self.state)
        {
            old.recycle(styles);
            return old.for_navigation();
        }
        NavigationCss::default()
    }

    fn paint_html_prefix(
        &mut self,
        bytes: &[u8],
        url: &str,
        mime: &str,
        mode: PrefixCss,
        paint: &mut dyn FnMut(Framebuffer),
    ) -> Option<PrefixStyles> {
        let doc = preview_document(bytes, mime)?;
        let base = base_url(&doc, url);
        let mut next = self.take_navigation_css();
        let (css, styles) = match mode {
            PrefixCss::Cached => next.preview(&doc, &base)?,
            PrefixCss::Fetch => {
                let sources = next.document_sources(&doc, &base, false);
                let (styles, _) = next.collect(sources, &base);
                (next, styles)
            }
        };
        self.paint_styled_prefix(doc, url, (css, styles), paint)
    }

    fn paint_styled_prefix(
        &mut self,
        doc: dom::Document,
        url: &str,
        (css, styles): PrefixStyles,
        paint: &mut dyn FnMut(Framebuffer),
    ) -> Option<PrefixStyles> {
        self.state = LoadState::Loaded {
            url: url.to_owned(),
            doc: Some(doc),
            styles,
            console: Vec::new(),
            images: HashMap::new(),
            image_sources: None,
        };
        if !self.paint_text_preview(paint) {
            return None;
        }
        let LoadState::Loaded { styles, .. } = &mut self.state else {
            return None;
        };
        Some((css, std::mem::take(styles)))
    }

    fn paint_text_preview(&mut self, paint: &mut dyn FnMut(Framebuffer)) -> bool {
        self.layout_cache = None;
        self.bg_bitmaps.clear();
        self.canvas_bg = None;
        let dw = (self.vp_w as f32 * self.scale).round().max(1.) as u32;
        let dh = (self.vp_h as f32 * self.scale).round().max(1.) as u32;
        self.ensure_layout(dw, dh, 0.);
        self.paint_prepared_preview(paint)
    }

    fn paint_prepared_preview(&mut self, paint: &mut dyn FnMut(Framebuffer)) -> bool {
        if !self.has_layout_content() {
            return false;
        }
        // Skip mask and SVG resource loading for this text-only frame.
        self.mask_bitmaps.clear();
        if let Some(cache) = self.layout_cache.as_mut() {
            cache.bitmaps_ready = true;
        }
        paint(self.render_owned());
        true
    }

    pub(crate) fn scroll_to_initial_fragment(&mut self) {
        let LoadState::Loaded {
            url,
            doc: Some(doc),
            ..
        } = &self.state
        else {
            return;
        };
        let Some((_, fragment)) = url.split_once('#').filter(|(_, f)| !f.is_empty()) else {
            return;
        };
        let target = doc.find_fragment(fragment).or_else(|| {
            if !fragment.contains('%') {
                return None;
            }
            doc.find_fragment(&String::from_utf8_lossy(&percent_decode(fragment)))
        });
        if let Some(id) = target {
            self.align_fragment(id);
        }
    }

    fn align_fragment(&mut self, id: dom::NodeId) {
        let LoadState::Loaded { doc: Some(doc), .. } = &self.state else {
            return;
        };
        if let Some(cache) = self.layout_cache.as_mut() {
            let rects = cache
                .observer_rects
                .get_or_insert_with(|| layout::node_rects(&cache.root, doc, &cache.styles));
            if let Some(rect) = rects.get(&id.0).copied() {
                let padding = doc
                    .get(doc.root())
                    .children
                    .iter()
                    .find_map(|node| cache.styles.get(node))
                    .and_then(|s| {
                        let value = s.extra_properties.get("scroll-padding-top")?;
                        style::math::Metrics::current(s.font_size)
                            .length(value, Some(self.vp_h as f32))
                    })
                    .unwrap_or(0.);
                let margin = cache
                    .styles
                    .get(&id)
                    .map_or(0., style::ComputedStyle::scroll_margin_top);
                self.scroll_y =
                    cache.clamp_scroll_y((rect.y - (padding + margin) * self.scale).max(0.));
                if doc.fragment_target() == Some(id) {
                    self.fragment_anchor = Some((id, self.scroll_y));
                }
            }
        }
    }

    fn reset_for_navigation(&mut self) {
        self.font_faces.clear();
        self.animations = Default::default();
        self.web_font_cache.begin_navigation();
        self.script_fonts = Default::default();
        self.active_fonts = None;
        // Forced layout needs the same system fallback chain even before any web fonts load.
        self.sync_page_measurer();
        js::set_manual_scroll_restoration(false);
        self.scroll_x = 0.;
        self.scrollbars = OverlayScrollbars::default();
        self.fragment_anchor = None;
        self.skipped_content.clear();
        self.scroll_y = 0.0; // new navigation starts at the top
        self.element_scroll_offsets.clear();
        self.layout_cache = None; // invalidate cached layout for the previous page
        self.focused_node = None; // a new page has no focused field
        self.focus_value = None;
        self.hovered_node = None; // and nothing is hovered
        self.pointer_position = None;
        self.prev_intersecting.clear(); // observer change-tracking is per-page
        self.prev_size.clear();
        self.frame_renderers.clear();
        self.videos = media::Videos::default();
        self.frame_snapshots = None;
        self.frame_canvas_lists = None;
        self.frame_scroll_offsets = None;
        self.retiring = self.session.take().map(js::Session::retire);
        self.selection = None; // a new page starts with nothing selected
        js::set_active_selection(None); // and no programmatic (::selection) selection
        self.js_context.set_pointer_focus(false);
        js::set_interaction_state(None, None);
        js::take_pending_scroll();
        js::take_pending_navigation();
        js::set_cross_origin_isolated(false);
        js::set_response_body_size(0);
        js::clear_active_highlights(); // and no CSS Custom Highlight registrations
        self.inspect_node = None; // and nothing highlighted in the Elements inspector
        self.verified_ipfs = false;
        self.favicon = None; // and no site icon until this page's loads
        net::clear_network_log(); // devtools Network tab tracks this navigation's requests
    }

    fn load_url_inner(
        &mut self,
        url: &str,
        fetch_icon: bool,
        mut preview: Option<&mut dyn FnMut(Framebuffer)>,
        deadline: Option<Instant>,
        body: Option<&str>,
    ) -> i32 {
        let _host = self.js_context.enter();
        self.last_navigation_was_download = false;

        // URL fixup (shared with every other shell via `net::fixup_url`): a schemeless address-bar
        // entry becomes `https://…`; authority-less schemes (`about:blank`, `data:…`) pass through.
        let fixup = match net::navigation_target(url) {
            Ok(fixup) => fixup,
            Err(error) => {
                self.reset_for_navigation();
                return self.navigation_failed(url.to_owned(), error);
            }
        };
        let streaming = self.frame_cb.is_some();

        // Keep one byte buffer for partial frames, content sniffing and final decoding.
        // A schemeless address we defaulted to https that can't *connect* falls back to http once
        // (some sites are http-only), unless HSTS pins the host to https. A real HTTP error status
        // is NOT a fallback trigger. Each attempt streams into a fresh parser.
        let mut target = fixup.url;
        // Record the exact extent of a successful, untruncated HTML preview.
        // Later chunks must still be parsed, even if they contain only a script.
        let mut preview_bytes = None;
        let mut prefix_styles = None;
        let mut pending_css: Option<PendingCss> = None;
        let navigation_start = Instant::now();
        let mut reset_done = false;
        let (parser, result) = loop {
            let mut parser = html::StreamParser::new();
            let mut last_paint: Option<Instant> = None;
            let result = net::navigate_with_body(&target, deadline, body, &mut |chunk, hint| {
                if !reset_done {
                    self.reset_for_navigation();
                    reset_done = true;
                }
                // Try an early screen of text, then retry at bounded prefix boundaries. The full
                // parse will check the base URL and stylesheet list again.
                let before = parser.bytes().len();
                parser.feed(chunk);
                if preview.is_some()
                    && prefix_styles.is_none()
                    && pending_css.is_none()
                    && [12 * 1024, PREVIEW_PREFIX_BYTES, HEAD_RETRY_BYTES]
                        .into_iter()
                        .any(|limit| before < limit && parser.bytes().len() >= limit)
                {
                    if let (Some(paint), Some((url, mime))) = (preview.as_deref_mut(), hint) {
                        if mime
                            .split(';')
                            .next()
                            .is_some_and(|m| m.trim().eq_ignore_ascii_case("text/html"))
                        {
                            prefix_styles = self.paint_html_prefix(
                                parser.bytes(),
                                url,
                                mime,
                                PrefixCss::Cached,
                                paint,
                            );
                            if prefix_styles.is_some()
                                && !streaming
                                && parser.bytes().len() <= PREVIEW_PREFIX_BYTES
                            {
                                preview_bytes = Some(parser.bytes().len());
                            }
                        }
                    }
                }
                // Once the bounded prefix is complete its stylesheet list
                // is stable. The full-document clone budget is unrelated.
                if prefix_styles.is_none() && parser.bytes().len() >= PREVIEW_PREFIX_BYTES {
                    if let (Some(paint), Some((url, mime))) = (preview.as_deref_mut(), hint) {
                        if pending_css.is_none()
                            && (before < PREVIEW_PREFIX_BYTES
                                || (before < HEAD_RETRY_BYTES
                                    && parser.bytes().len() >= HEAD_RETRY_BYTES))
                            && (url.starts_with("https://") || url.starts_with("http://"))
                            && mime
                                .split(';')
                                .next()
                                .is_some_and(|m| m.trim().eq_ignore_ascii_case("text/html"))
                        {
                            pending_css = start_prefix_css(parser.bytes(), url, mime);
                        }
                        if let Some(job) = pending_css.take_if(|job| job.worker.is_finished()) {
                            if let Ok(styles) = job.worker.join() {
                                prefix_styles =
                                    self.paint_styled_prefix(job.doc, url, styles, paint);
                            }
                        }
                    }
                }
                // Partial frames are pure cost when nobody is listening — only paint when a frame
                // callback is installed.
                if !streaming {
                    return;
                }
                let now = Instant::now();
                let due = match last_paint {
                    Some(t) => now.duration_since(t) >= PARTIAL_PAINT_INTERVAL,
                    None => true, // always emit the first partial frame
                };
                if !due {
                    return;
                }
                last_paint = Some(now);
                // Partial frame: inline-only styles, no images/console, scripts have NOT run yet.
                let snapshot = parser.snapshot();
                self.install_partial(snapshot, &target);
                self.emit_partial_frame();
            });
            if let Err(e) = &result {
                if fixup.https_defaulted
                    && target.starts_with("https://")
                    && e.is_connection_error()
                    && !net::hsts_pinned_url(&target)
                {
                    target = format!("http://{}", &target["https://".len()..]);
                    continue;
                }
            }
            break (parser, result);
        };

        if let Err(ref e) = result {
            if e.category == net::DOWNLOAD_HANDOFF_CATEGORY {
                self.last_navigation_was_download = true;
                return 0;
            }
        }
        if !reset_done {
            self.reset_for_navigation();
        }
        // Small documents can reach EOF before a prefix paint. Give
        // them the same source-validated stylesheet reuse as a preview.
        let next_css = self.take_navigation_css();
        match result {
            Ok(meta) => {
                // Cross-origin isolation (COOP+COEP on this navigation) drives self.crossOriginIsolated
                // in the page's JS (and any worker it spawns). Set before the session/scripts start.
                js::set_cross_origin_isolated(meta.cross_origin_isolated);
                // Response body byte length → Navigation Timing's encodedBodySize / transferSize.
                let body_size = parser.bytes().len();
                js::set_response_body_size(body_size);
                // HTML when the server says so, OR when the type is unknown/generic and the body
                // sniffs as HTML (mirrors the old `content_type.contains("html")` gate, extended
                // with a structural sniff for type-less responses).
                let ct = meta.content_type.to_ascii_lowercase();
                // An XML document family (image/svg+xml, application/xhtml+xml, application/xml,
                // text/xml): parse it with the XML parser and treat it as a scriptable document
                // (real browsers render a top-level SVG/XHTML document, not as a raw image/text).
                let is_xml = ct.contains("xml")
                    || ((ct.is_empty() || ct == "application/octet-stream")
                        && url_has_xml_extension(&meta.final_url));
                // Navigating directly to an image: wrap it in a tiny generated document so it renders
                // as a picture (like real browsers) instead of showing raw bytes. SVG is XML, not this.
                let is_image = !is_xml
                    && (ct.starts_with("image/")
                        || (!ct.contains("html") && url_has_image_extension(&meta.final_url)));
                // An explicit text/plain response takes priority over filename guesses.
                let plain = ct
                    .split(';')
                    .next()
                    .is_some_and(|t| t.trim() == "text/plain");
                // Large documents need the prefix fallback to avoid a second
                // full layout. Smaller documents can start parser-discovered
                // downloads before joining the in-flight stylesheet worker.
                if body_size > FULL_PREVIEW_BYTES
                    && prefix_styles.is_none()
                    && ct
                        .split(';')
                        .next()
                        .is_some_and(|m| m.trim() == "text/html")
                    && (meta.final_url.starts_with("https://")
                        || meta.final_url.starts_with("http://"))
                {
                    if let Some(paint) = preview.as_deref_mut() {
                        prefix_styles = match pending_css.take() {
                            Some(job) => job.worker.join().ok().and_then(|styles| {
                                self.paint_styled_prefix(job.doc, &meta.final_url, styles, paint)
                            }),
                            None => self.paint_html_prefix(
                                parser.bytes(),
                                &meta.final_url,
                                &ct,
                                PrefixCss::Fetch,
                                paint,
                            ),
                        };
                    }
                }
                let mut final_doc = if plain {
                    plain_text_document(parser.bytes())
                } else if is_image {
                    html::parse(&image_viewer_html(&meta.final_url))
                } else if is_xml {
                    html::parse_xml_bytes(parser.bytes(), &ct)
                } else {
                    match &self.state {
                        LoadState::Loaded {
                            doc: Some(doc),
                            url,
                            ..
                        } if preview_bytes == Some(body_size) && url == &meta.final_url => {
                            doc.clone()
                        }
                        _ => parser.finish_with_content_type(&ct),
                    }
                };
                final_doc.content_language = meta
                    .headers
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case("content-language"))
                    .map(|(_, value)| value.trim())
                    .filter(|value| !value.is_empty() && !value.contains(','))
                    .map(Into::into);
                final_doc.referrer_policy = meta
                    .headers
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case("referrer-policy"))
                    .map(|(_, value)| value.as_str().into());
                let looks_html = is_image
                    || ct.contains("html")
                    || (ct.is_empty() || ct == "application/octet-stream")
                        && document_looks_like_html(&final_doc);
                // Documents that get a JS session + script execution: HTML and XML alike.
                let scriptable = looks_html || is_xml || plain;

                // Build the FINAL state exactly as the non-streaming path did.
                let base = if scriptable {
                    base_url(&final_doc, &meta.final_url)
                } else {
                    meta.final_url.clone()
                };

                // Large heads can push the entire body past the streaming prefix.
                // In that case paint the shared DOM snapshot used for script geometry
                // even for large documents, without parsing a longer prefix.
                let mut preview = preview.filter(|_| {
                    looks_html
                        && !is_image
                        && !is_xml
                        && (body_size <= FULL_PREVIEW_BYTES || prefix_styles.is_none())
                        && (meta.final_url.starts_with("https://")
                            || meta.final_url.starts_with("http://"))
                });
                let previewed = preview.is_some();
                let mut console: Vec<String> = Vec::new();
                // Resolve the favicon URL from the parsed document (pre-script `<link rel=icon>` /
                // origin fallback) before `final_doc` is moved into the JS session; it's fetched +
                // decoded below once the page has settled.
                let favicon_url = if fetch_icon && looks_html {
                    resolve_favicon_url(&final_doc, &base, &meta.final_url)
                } else {
                    None
                };
                let painted_prefix = prefix_styles.is_some();
                let (mut navigation_css, mut early_styles) =
                    prefix_styles.unwrap_or((next_css, Vec::new()));
                let mut images = HashMap::new();
                let mut sources = ImageSources::for_document(&meta.final_url);
                let mut prefetched = HashMap::new();
                let doc = if scriptable {
                    // Start parser-discovered images before stylesheet loading and initial
                    // layout. Only the layout thread selects responsive candidates.
                    let mut image_log = Vec::new();
                    // A synchronous navigation dispatches load inside start_session.
                    // Seed parser image metrics before that session starts. Reuse
                    // the decoded images when reconciling script changes below.
                    let mut seed_images = PageImages::new();
                    if !previewed && !painted_prefix {
                        let batch = prepare_images(
                            &final_doc,
                            &base,
                            &mut image_log,
                            &mut sources,
                            &mut seed_images,
                        );
                        load_images_cached(
                            batch,
                            &base,
                            &mut image_log,
                            &mut seed_images,
                            Some(&self.raster_cache),
                        );
                    }

                    let (session, mut snapshot, sess_console) = std::thread::scope(|scope| {
                        let mut image_job = None;
                        let mut backgrounds = Vec::new();
                        let mut lone_request = None;
                        let mut css_done = None;
                        if previewed || painted_prefix {
                            let mut batch = prepare_images(
                                &final_doc,
                                &base,
                                &mut image_log,
                                &mut sources,
                                &mut images,
                            );
                            if sources.sprites.discover(&final_doc, &base, &meta.final_url) {
                                let observer = net::NetworkObserver::current();
                                let sprites = &mut sources.sprites;
                                scope.spawn(move || {
                                    let _guard = observer.enter();
                                    sprites.load_pending();
                                });
                            }
                            if !batch.is_empty() {
                                lone_request = batch.lone_request();
                                if !painted_prefix && batch.can_follow_stylesheet(&final_doc, &base)
                                {
                                    let (tx, rx) = std::sync::mpsc::channel();
                                    css_done = Some(tx);
                                    batch.after_css = Some((rx, navigation_start.elapsed()));
                                }
                                let observer = net::NetworkObserver::current();
                                let (base, log, bitmaps) = (&base, &mut image_log, &mut images);
                                let raster_cache = self.raster_cache.clone();
                                image_job = Some(scope.spawn(move || {
                                    let _guard = observer.enter();
                                    load_images_cached(
                                        batch,
                                        base,
                                        log,
                                        bitmaps,
                                        Some(&raster_cache),
                                    );
                                }));
                            }
                        }
                        // Pre-layout the parsed document (inline-CSS only, no network) so the JS session
                        // can seed `layout_rects` BEFORE its scripts run. Synchronous layout-dependent
                        // reads during load (getBoundingClientRect / elementFromPoint / caret*FromPoint)
                        // then see real geometry instead of 0/null. Best-effort: external CSS/images
                        // aren't loaded yet, and the engine re-lays-out + re-pushes authoritatively after.
                        // Load @font-face web fonts before scripts so the seed layout measures text in
                        // the right font (the inline cascade below names the family; the face is loaded
                        // here from the page's stylesheets, including external ones like WPT's ahem.css).
                        let static_page = previewed && !(0..final_doc.len()).any(|i| {
                            matches!(&final_doc.get(dom::NodeId(i)).data,
                                dom::NodeData::Element(el) if matches!(el.tag.as_str(), "script" | "iframe" | "frame" | "object" | "embed")
                                    || el.attrs.keys().any(|name| name.starts_with("on")))
                        });
                        let pending_scripts = if (previewed || painted_prefix) && !static_page {
                            start_script_downloads(scope, &final_doc, &base)
                        } else {
                            None
                        };
                        let initial_rects = if previewed {
                            // Paint the same bounded document the worker used, even
                            // when EOF arrived first. Full layout can follow first paint.
                            let painted_prefix = if let (Some(job), Some(paint)) =
                                (pending_css.take(), preview.as_deref_mut())
                            {
                                if let Some(styles) = job.worker.join().ok().and_then(|styles| {
                                    self.paint_styled_prefix(
                                        job.doc,
                                        &meta.final_url,
                                        styles,
                                        paint,
                                    )
                                }) {
                                    (navigation_css, early_styles) = styles;
                                    true
                                } else {
                                    false
                                }
                            } else {
                                painted_prefix
                            };
                            // Validate the prefix sources against the final base and all
                            // links, including those beyond the preview boundary.
                            let sheets_changed = navigation_css.refresh(
                                &final_doc,
                                &base,
                                &mut early_styles,
                                &mut console,
                            );
                            if let Some(tx) = css_done {
                                let _ = tx.send(());
                            }
                            let defer_geometry = painted_prefix
                                && !static_page
                                && !needs_eager_frame_geometry(&final_doc);
                            // Validate before replacing the prefix document. Keep a
                            // matching cascade for the post-script check, but never
                            // pass prefix geometry to a different document.
                            if sheets_changed
                                || !painted_prefix
                                || !self.preview_matches(&final_doc)
                            {
                                self.layout_cache = None;
                            }
                            // A cold stylesheet miss prevented the streaming frame.
                            // Show styled text with fallback faces while web fonts load,
                            // then measure with the actual faces before starting scripts.
                            let fallback = !painted_prefix
                                && early_styles.iter().any(|sheet| {
                                    sheet.font_face_rules.iter().any(|face| {
                                        face.src.iter().any(|src| !src.starts_with("data:"))
                                    })
                                });
                            self.state = LoadState::Loaded {
                                url: meta.final_url.clone(),
                                doc: Some(final_doc.clone()),
                                styles: std::mem::take(&mut early_styles),
                                console: Vec::new(),
                                images: HashMap::new(),
                                image_sources: None,
                            };
                            let painted_fallback = fallback
                                && preview
                                    .as_deref_mut()
                                    .is_some_and(|paint| self.paint_text_preview(paint));
                            // The full fallback layout has already selected these CSS
                            // images. Fetch them while font faces load, after first paint.
                            if painted_fallback {
                                backgrounds =
                                    self.start_preview_backgrounds(scope, &meta.final_url);
                            }
                            let LoadState::Loaded { styles, .. } = &mut self.state else {
                                unreachable!()
                            };
                            let sheets = std::mem::take(styles);
                            self.load_web_fonts(&sheets, &base, &final_doc);
                            let LoadState::Loaded { styles, .. } = &mut self.state else {
                                unreachable!()
                            };
                            *styles = sheets;
                            if defer_geometry {
                                // The prefix is already on screen. Avoid a second paint
                                // and a full layout that author scripts may invalidate.
                                preview = None;
                                let mut seed = js::LayoutSnapshot::default();
                                navigation_css.seed_links(&mut seed, styles);
                                Some(seed)
                            } else if static_page && (painted_prefix || painted_fallback) {
                                // With a frame already visible and no author code to
                                // read geometry, the final layout can seed the live JS
                                // session. Only a full fallback tree can supply early
                                // backgrounds, since a prefix may omit later rules.
                                None
                            } else {
                                let prefix_cascade = if painted_prefix {
                                    self.preview_cascade(&final_doc)
                                } else {
                                    None
                                };
                                self.layout_cache = None;
                                let dw = ((self.vp_w as f32) * self.scale).round().max(1.) as u32;
                                let dh = ((self.vp_h as f32) * self.scale).round().max(1.) as u32;
                                self.layout_pass(dw, dh, 0., prefix_cascade);
                                // The early frame has no background images yet. Never reuse
                                // per-node bitmaps from the previous document.
                                self.bg_bitmaps.clear();
                                self.canvas_bg = None;
                                if !painted_prefix && !fallback {
                                    if let Some(paint) = preview.as_deref_mut() {
                                        if self.paint_prepared_preview(paint) {
                                            preview = None;
                                        }
                                    }
                                }
                                let mut snapshot = self.layout_snapshot();
                                if let (Some(layout), LoadState::Loaded { styles, .. }) =
                                    (&mut snapshot, &self.state)
                                {
                                    navigation_css.seed_links(layout, styles);
                                }
                                snapshot
                            }
                        } else if painted_prefix {
                            // Large documents already have a styled frame. Keep the
                            // complete sheets for final layout, and let a synchronous
                            // geometry read trigger layout in the script session.
                            navigation_css.refresh(
                                &final_doc,
                                &base,
                                &mut early_styles,
                                &mut console,
                            );
                            self.load_web_fonts(&early_styles, &base, &final_doc);
                            let mut seed = if needs_eager_frame_geometry(&final_doc) {
                                compute_initial_rects(
                                    &final_doc,
                                    &early_styles,
                                    &HashMap::new(),
                                    self.font.as_ref(),
                                    &self.font_faces,
                                    self.vp_w,
                                    self.vp_h,
                                    self.scale,
                                    self.is_dark,
                                )
                                .unwrap_or_default()
                            } else {
                                js::LayoutSnapshot::default()
                            };
                            navigation_css.seed_links(&mut seed, &early_styles);
                            Some(seed)
                        } else {
                            navigation_css.recycle(&mut early_styles);
                            self.load_web_fonts_early(&final_doc, &base, &mut navigation_css);
                            let inline_styles = collect_inline_stylesheets(&final_doc, &base);
                            compute_initial_rects(
                                &final_doc,
                                &inline_styles,
                                &seed_images,
                                self.font.as_ref(),
                                &self.font_faces,
                                self.vp_w,
                                self.vp_h,
                                self.scale,
                                self.is_dark,
                            )
                        };
                        // The styled preview already knows which backgrounds are in
                        // the box tree. On static pages overlap one batch with the
                        // remaining parser images, after delivering the first frame.
                        // Scripts may remove or replace these URLs before first layout.
                        if static_page
                            && backgrounds.is_empty()
                            && image_job.as_ref().is_some_and(|job| !job.is_finished())
                        {
                            backgrounds = self.start_preview_backgrounds(scope, &meta.final_url);
                        }
                        // Start a persistent JS runtime: runs classic scripts + ES modules and stays
                        // alive so event handlers/timers keep working. Returns the initial snapshot.
                        final_doc.picture_in_picture_enabled = self.picture_in_picture_enabled
                            && !meta.headers.iter().any(|(name, value)| {
                                name == "permissions-policy"
                                    && value.split(',').any(|directive| {
                                        directive.split_once('=').is_some_and(|(key, list)| {
                                            key.trim() == "picture-in-picture"
                                                && !matches!(list.trim(), "*" | "(self)")
                                        })
                                    })
                            });
                        let result = start_session(
                            final_doc,
                            &meta.final_url,
                            &base,
                            initial_rects,
                            preview.as_deref_mut().map(|paint| {
                                || {
                                    // This layout is about to be displayed. Start its CSS
                                    // backgrounds alongside masks and script execution.
                                    if backgrounds.is_empty() && self.layout_cache.is_some() {
                                        backgrounds =
                                            self.start_preview_backgrounds(scope, &meta.final_url);
                                    }
                                    paint(self.render_owned());
                                }
                            }),
                            pending_scripts,
                        );
                        if !static_page && image_job.is_some_and(|job| !job.is_finished()) {
                            if let Some(url) = lone_request {
                                prefetched = ImageBatch::fetch_additions(&result.1, &base, &url);
                            }
                        }
                        for (url, job) in backgrounds {
                            if let Ok(Some(download)) = job.join() {
                                if let Some(image) = download.finish(self.font.as_ref()) {
                                    self.bg_sources.insert(url, image);
                                }
                            }
                        }
                        result
                    });
                    images.extend(seed_images);
                    console.extend(image_log);
                    console.extend(sess_console);
                    // Page JS can leave stale node ids; drop any out of the arena.
                    snapshot.prune_invalid();
                    self.session = session;
                    Some(snapshot)
                } else {
                    None
                };

                // Collect stylesheets AFTER scripts run (runtime-injected CSS is included), and
                // images after that (script-inserted/mutated `src` are seen). Reuse CSS fetched for font discovery.
                let mut styles = Vec::new();
                let mut preview_cascade = None;
                if let Some(d) = &doc {
                    if previewed {
                        if let LoadState::Loaded { styles: early, .. } = &mut self.state {
                            styles = std::mem::take(early);
                        }
                        if !navigation_css.refresh(d, &base, &mut styles, &mut console) {
                            preview_cascade = self.preview_cascade(d);
                        }
                    } else if painted_prefix {
                        styles = early_styles;
                        navigation_css.refresh(d, &base, &mut styles, &mut console);
                    } else {
                        let sources = navigation_css.layout_sources(d, &base);
                        let (sheets, messages) = navigation_css.collect(sources, &base);
                        styles = sheets;
                        console.extend(messages);
                    }
                }
                self.navigation_css = Some(navigation_css);
                // Reconcile removals, changed candidates and script-created images
                // without fetching unchanged sources a second time.
                if let Some(d) = &doc {
                    let mut batch =
                        prepare_images(d, &base, &mut console, &mut sources, &mut images);
                    batch.prefetched = prefetched;
                    // A script-only shell had no useful pre-script frame. Give
                    // the new content a chance to paint while its images load.
                    let paint = preview.filter(|_| {
                        !painted_prefix && !self.has_layout_content() && batch.has_network_request()
                    });
                    if let Some(paint) = paint {
                        let cache = self.raster_cache.clone();
                        let observer = net::NetworkObserver::current();
                        std::thread::scope(|scope| {
                            let (done, wait) = std::sync::mpsc::channel();
                            let (images, console, base) = (&mut images, &mut console, &base);
                            scope.spawn(move || {
                                let _guard = observer.enter();
                                load_images_cached(batch, base, console, images, Some(&cache));
                                let _ = done.send(());
                            });
                            // Avoid a second layout for immediately available images.
                            if wait
                                .recv_timeout(std::time::Duration::from_millis(8))
                                .is_err()
                            {
                                self.state = LoadState::Loaded {
                                    url: meta.final_url.clone(),
                                    doc: Some(d.clone()),
                                    styles: std::mem::take(&mut styles),
                                    console: Vec::new(),
                                    images: HashMap::new(),
                                    image_sources: None,
                                };
                                self.paint_text_preview(paint);
                                if let LoadState::Loaded { styles: sheets, .. } = &mut self.state {
                                    styles = std::mem::take(sheets);
                                }
                            }
                        });
                    } else {
                        load_images_cached(
                            batch,
                            &base,
                            &mut console,
                            &mut images,
                            Some(&self.raster_cache),
                        );
                    }
                    sources.sprites.refresh(d, &base, &meta.final_url);
                }

                // Pick up any @font-face declared in runtime-injected stylesheets (most are already
                // loaded by `load_web_fonts_early` before scripts; this catches script-added ones).
                if let Some(d) = &doc {
                    self.load_web_fonts(&styles, &base, d);
                }
                // Fetch + decode the site favicon (best-effort; the page is already painted via the
                // streaming/final frame, so this only gates the shell's icon update).
                self.favicon = favicon_url.and_then(|u| {
                    favicon::request(&meta.final_url, u, self.font.clone())
                        .recv()
                        .ok()
                });
                self.verified_ipfs = meta.verified_ipfs;
                self.state = LoadState::Loaded {
                    url: meta.final_url,
                    doc,
                    styles,
                    console,
                    images,
                    image_sources: Some(Box::new(sources)),
                };
                self.layout_cache = None; // partial frames left a stale (inline-only) cache
                                          // Build the initial layout and push the rects to the JS Session so the first
                                          // getBoundingClientRect/offsetWidth/scrollHeight reads after load see real geometry.
                {
                    let dw = ((self.vp_w as f32) * self.scale).round().max(1.0) as u32;
                    let dh = ((self.vp_h as f32) * self.scale).round().max(1.0) as u32;
                    let changed = self.layout_pass(dw, dh, 0., preview_cascade);
                    // Give initial CSS backgrounds access to pooled connections
                    // before starting the lower-priority lazy image queue.
                    self.update_bg_image_bitmaps();
                    let resized = self.layout_nearby_images(dw, dh, 0., changed);
                    if resized {
                        self.update_bg_image_bitmaps();
                    }
                    if changed || resized {
                        self.push_layout_rects();
                    }
                }
                self.scroll_to_initial_fragment();
                // The sheet is now applied and handlers can measure the updated layout.
                self.deliver_stylesheet_events();
                // Fire the initial IntersectionObserver/ResizeObserver observations.
                self.deliver_observations();
                if looks_html {
                    if let LoadState::Loaded {
                        doc: Some(doc),
                        url,
                        ..
                    } = &self.state
                    {
                        if let Some(target) = immediate_refresh(doc, &base, url) {
                            js::queue_document_refresh(target);
                        }
                    }
                }
                // Paint the FINAL frame and emit it (identical to the non-streaming render).
                if self.frame_cb.is_some() {
                    self.emit_final_frame();
                }
                0
            }
            Err(e) => self.navigation_failed(target, e),
        }
    }

    fn navigation_failed(&mut self, url: String, error: net::RequestFailure) -> i32 {
        self.state = LoadState::Failed {
            url,
            error,
            retry: false,
            focused: false,
        };
        self.layout_cache = None;
        if self.frame_cb.is_some() {
            self.emit_final_frame();
        }
        -1
    }

    /// Install `doc` as a PARTIAL loaded state for progressive rendering: inline `<style>`-only
    /// stylesheets (NO `<link>`/`@import` network fetches), empty images, empty console. Scripts
    /// have not run. Invalidates the layout cache so the next paint re-cascades against this DOM.
    pub(crate) fn install_partial(&mut self, doc: dom::Document, url: &str) {
        let base = base_url(&doc, url);
        let styles = collect_inline_stylesheets(&doc, &base);
        self.load_web_fonts(&styles, &base, &doc);
        self.state = LoadState::Loaded {
            url: url.to_string(),
            doc: Some(doc),
            styles,
            console: Vec::new(),
            images: HashMap::new(),
            image_sources: None,
        };
        self.layout_cache = None;
    }

    /// Load `@font-face` web fonts BEFORE the page's scripts run, so the script-visible seed layout
    /// (and `getBoundingClientRect`/`offsetWidth` reads in `document.fonts.ready.then(...)`) reflect
    /// web-font metrics. Gated: only fetches external CSS when the page actually has external
    /// stylesheets or an inline `@font-face`, so font-free inline-only pages pay nothing.
    pub(crate) fn load_web_fonts_early(
        &mut self,
        doc: &dom::Document,
        base: &str,
        navigation_css: &mut NavigationCss,
    ) {
        let sources = navigation_css.document_sources(doc, base, false);
        let has_external = sources
            .iter()
            .any(|s| matches!(s, StyleSource::External(_, _, _)));
        let inline_font_face = sources
            .iter()
            .any(|s| matches!(s, StyleSource::Inline(t, _,_) if t.contains("@font-face")));
        if !has_external && !inline_font_face {
            return;
        }
        let (styles, _console) = navigation_css.collect(sources, base);
        self.load_web_fonts(&styles, base, doc);
    }

    /// Fetch and register every `@font-face` declared in `styles`, so text whose `font-family` names
    /// a declared face is measured/painted with that font. Relative `src` URLs resolve against the
    /// stylesheet's own base (else `doc_base`). Already-loaded subsets and unfetchable or undecodable
    /// sources are skipped. Best-effort: any failure just
    /// leaves the system font in use for that family. Called BEFORE the page's scripts run so the
    /// first (script-visible) layout already reflects web-font metrics.
    pub(crate) fn load_web_fonts(
        &mut self,
        styles: &[css::Stylesheet],
        doc_base: &str,
        doc: &dom::Document,
    ) {
        if Self::load_font_faces(
            &mut self.font_faces,
            &mut self.web_font_cache,
            styles,
            doc_base,
            doc,
        ) {
            self.sync_page_measurer();
        }
    }

    fn load_font_faces(
        font_faces: &mut HashMap<String, SystemFont>,
        web_font_cache: &mut font::WebFontCache,
        styles: &[css::Stylesheet],
        doc_base: &str,
        doc: &dom::Document,
    ) -> bool {
        let mut changed = false;
        // Avoid fetching every script subset on pages that use only one alphabet.
        let codepoints = std::cell::OnceCell::new();
        let document_chars = || {
            let mut chars = std::collections::BTreeSet::new();
            for i in 0..doc.len() {
                let node = doc.get(dom::NodeId(i));
                if let dom::NodeData::Text(text) = &node.data {
                    if node.parent.is_some_and(|p|matches!(&doc.get(p).data,dom::NodeData::Element(e) if matches!(e.tag.as_str(),"script"|"style"))){continue;}
                    chars.extend(text.chars().map(u32::from));
                }
            }
            chars
        };
        let mut rules: Vec<_> = styles.iter().flat_map(|s| &s.font_face_rules).collect();
        // The current text API requests upright faces. Try those before
        // slanted fallbacks, irrespective of stylesheet declaration order.
        rules.sort_by_key(|rule| rule.slanted);
        let mut unused = HashMap::new();
        let mut pending = rules
            .into_iter()
            .filter_map(|ff| {
                let weight = ff.weight.unwrap_or((400, 400));
                let key = ff.family.to_ascii_lowercase();
                if !ff.unicode_ranges.is_empty()
                    && !ff.unicode_ranges.iter().any(|&(a, b)| {
                        codepoints
                            .get_or_init(document_chars)
                            .range(a..=b)
                            .next()
                            .is_some()
                    })
                {
                    return None;
                }
                if *unused
                    .entry(key.clone())
                    .or_insert_with(|| unused_web_font(styles, doc, &key))
                {
                    return None;
                }
                Some((key, weight, ff))
            })
            .peekable();

        // Overlap independent requests, bounding both threads and outstanding
        // bodies. Preserve declaration order and never speculate past a source
        // that might satisfy the same face.
        while pending.peek().is_some() {
            let mut batch: Vec<PendingFace> = Vec::new();
            // Multiple weights can point to one variable font. Bound the
            // number of distinct downloads, not the number of declarations.
            let mut sources = std::collections::HashSet::new();
            let mut faces = std::collections::HashSet::new();
            while sources.len() < 6 {
                let Some((key, weight, ff)) = pending.peek() else {
                    break;
                };
                if !faces.insert((key.clone(), *weight, &ff.unicode_ranges)) {
                    break;
                }
                if font_faces
                    .get(key)
                    .and_then(|f| f.variant(*weight))
                    .is_some_and(|f| f.has_subset(&ff.unicode_ranges))
                {
                    pending.next();
                    continue;
                }
                sources.insert((ff.base_url.as_deref().unwrap_or(doc_base), ff.src.first()));
                batch.push(pending.next().unwrap());
            }
            let mut bodies = fetch_independent_fonts(&batch, doc_base, web_font_cache);
            let mut decoded = HashMap::new();
            for (key, weight, ff) in batch {
                let sheet_base = ff.base_url.as_deref().unwrap_or(doc_base);
                for src in &ff.src {
                    let face = if src
                        .get(..5)
                        .is_some_and(|s| s.eq_ignore_ascii_case("data:"))
                    {
                        data_payload(src).and_then(|(_, bytes)| web_font_cache.decode(bytes))
                    } else {
                        let Some(url) = resolve_url(sheet_base, src) else {
                            continue;
                        };
                        if web_font_cache.failed_urls.contains(&url) {
                            continue;
                        }
                        // Cache the unqualified face only. Each declaration
                        // still supplies its own weight and Unicode ranges.
                        decoded
                            .entry(url)
                            .or_insert_with_key(|url| {
                                let body = bodies.remove(url).unwrap_or_else(|| {
                                    net::fetch_page_resource(url)
                                        .ok()
                                        .map(|resp| web_font_cache.prepare(resp.body))
                                });
                                if body.is_none()
                                    && (url.starts_with("https://") || url.starts_with("http://"))
                                {
                                    web_font_cache.failed_urls.insert(url.clone());
                                }
                                body.and_then(|prepared| web_font_cache.commit(prepared))
                            })
                            .clone()
                    };
                    let Some(face) = face else {
                        continue;
                    };
                    changed = true;
                    let face = face
                        .with_ranges(ff.unicode_ranges.clone())
                        .with_weight(weight);
                    if let Some(family) = font_faces.get_mut(&key) {
                        family.insert_variant(face);
                    } else {
                        font_faces.insert(key.clone(), face);
                    }
                    break;
                }
            }
        }
        changed
    }

    fn sync_page_measurer(&self) {
        if let Some(font) = &self.font {
            self.script_fonts
                .install(&self.js_context, font, &self.font_faces);
        }
    }

    /// Paint the current state into `self.framebuffer` and hand a borrowed [`FrameView`] to the
    /// installed frame callback. The borrow choreography: `render(&mut self)` finishes (releasing the
    /// `&mut self` borrow) and stores the framebuffer on `self`; we then read the (now immutable)
    /// buffer fields and the `Copy` callback tuple out of `self` and invoke it — so `self` is never
    /// borrowed mutably while we read its framebuffer for the callback.
    pub(crate) fn emit_partial_frame(&mut self) {
        self.render();
        self.dispatch_frame();
    }

    /// Like [`emit_partial_frame`] but named for the terminal paint; identical mechanics.
    pub(crate) fn emit_final_frame(&mut self) {
        self.render();
        self.dispatch_frame();
    }

    /// Read the last-painted framebuffer and forward it to the frame callback (if any). Pulled out
    /// so the `&mut self` render borrow is fully released before we read the buffer for the callback.
    pub(crate) fn dispatch_frame(&mut self) {
        let Some((cb, ctx)) = self.frame_cb else {
            return;
        };
        let view = match self.framebuffer.as_ref() {
            Some(fb) => FrameView {
                pixels: fb.pixels.as_ptr(),
                width: fb.width,
                height: fb.height,
                stride: fb.stride,
            },
            None => FrameView {
                pixels: std::ptr::null(),
                width: 0,
                height: 0,
                stride: 0,
            },
        };
        cb(ctx, view);
    }

    /// Drain one batch after layout. Links inserted by handlers wait until the next tick.
    pub(crate) fn deliver_stylesheet_events(&mut self) -> bool {
        let (Some(css), Some(session)) = (&mut self.navigation_css, &self.session) else {
            return false;
        };
        let events = css.take_events();
        if events.is_empty() {
            return false;
        }
        let (mut snapshot, lines) = session.stylesheet_events(&events);
        snapshot.prune_invalid();
        self.adopt_frame_snapshot(snapshot, lines)
    }

    pub(crate) fn poll_lazy_images(&mut self) -> bool {
        let LoadState::Loaded {
            image_sources: Some(sources),
            images,
            console,
            ..
        } = &mut self.state
        else {
            return false;
        };
        let changed = sources.poll_lazy(console, images);
        if let Some(cache) = self.layout_cache.as_mut().filter(|_| changed) {
            cache.images_changed = true;
        }
        changed
    }

    /// Recompute the cascade + layout for the current viewport into `layout_cache`, unless a
    /// cached tree for this exact device size is already present. This is the expensive part of
    /// rendering; keeping it out of the scroll path makes scrolling cheap (paint-only).
    /// Ensure `layout_cache` reflects the device viewport `(dw, dh)`. Returns `true` if the layout
    /// was (re)built this call (so callers can push the fresh rects to the JS Session without
    /// shipping 21k rects on every idle tick — see [`push_layout_rects`]); `false` when the cached
    /// layout was reused unchanged.
    pub(crate) fn ensure_layout(&mut self, dw: u32, dh: u32, header_h: f32) -> bool {
        let _style_prefs = StylePreferenceGuard::enter(self);
        let changed = self.layout_pass(dw, dh, header_h, None);
        let changed = self.layout_nearby_images(dw, dh, header_h, changed) || changed;
        self.update_auto_visibility(dw, dh, header_h) || changed
    }

    // Return true only if an immediately available image required another layout.
    fn layout_nearby_images(&mut self, dw: u32, dh: u32, header_h: f32, changed: bool) -> bool {
        if let (
            Some(cache),
            LoadState::Loaded {
                image_sources: Some(sources),
                doc: Some(doc),
                url,
                console,
                images,
                ..
            },
        ) = (&self.layout_cache, &mut self.state)
        {
            if sources.admit_nearby(
                &cache.root,
                cache.clamp_scroll_x(self.scroll_x),
                cache.clamp_scroll_y(self.scroll_y),
                changed,
            ) {
                let deferred = sources.start_nearby(doc, &base_url(doc, url), console, images);
                if deferred {
                    return false;
                }
                // No script or viewport change intervenes between the two passes.
                // New intrinsic sizes require layout but leave the cascade intact.
                if self.animations.is_empty() {
                    let cache = self.layout_cache.take().unwrap();
                    return self.rebuild_boxes(
                        dw,
                        dh,
                        header_h,
                        Some((cache.styles, cache.root_scheme_dark)),
                    );
                }
                self.layout_cache = None;
                return self.layout_pass(dw, dh, header_h, None);
            }
        }
        false
    }

    // Navigation keeps the viewport and theme fixed. Reuse only computed
    // properties, never geometry: fonts and decoded images may now be ready.
    fn preview_matches(&self, next: &dom::Document) -> bool {
        let LoadState::Loaded { doc: Some(old), .. } = &self.state else {
            return false;
        };
        self.animations.is_empty()
            && self.js_context.focus_id().is_none()
            && self.focused_node.is_none()
            && self.hovered_node.is_none()
            && next.connected_changes(old, 0).is_some()
    }

    fn preview_cascade(&mut self, next: &dom::Document) -> Option<ComputedCascade> {
        if !self.preview_matches(next) {
            return None;
        }
        let cache = self.layout_cache.take()?;
        Some((cache.styles, cache.root_scheme_dark))
    }

    fn layout_pass(
        &mut self,
        dw: u32,
        dh: u32,
        header_h: f32,
        seed: Option<ComputedCascade>,
    ) -> bool {
        // Layout can also run before paint, e.g. for a screenshot after
        // a DOM mutation. Resolve font-relative units against this page.
        let _host = self.js_context.enter();
        // Feed the real logical viewport + scale to the cascade so @media (width/height/resolution),
        // @container, and vw/vh units evaluate against the true window — and, since this runs on
        // every viewport change, they re-evaluate on resize.
        style::set_viewport_metrics(self.vp_w as f32, self.vp_h as f32, self.scale);
        // The OS appearance (for `@media (prefers-color-scheme)` and the `color-scheme` resolution)
        // is fed to the cascade via `cascade_with_root_scheme(.., self.is_dark)` below — set there
        // under the cascade lock so it's atomic with the cascade (no separate global write here,
        // which would race a concurrent cascade reading the flag).
        if let Some(faces) = self.script_fonts.take_changed() {
            self.active_fonts = Some(faces);
            self.layout_cache = None;
        }
        self.sync_script_focus();
        // Feed pointer/keyboard interaction state to the cascade so `:hover`/`:focus`/… match.
        style::set_interaction_modality(
            self.hovered_node.map(|n| n.0),
            self.focused_node.map(|n| n.0),
            self.js_context.pointer_focus(),
        );
        let mut previous = None;
        if !self.videos.resized() {
            if let Some(cache) = self
                .layout_cache
                .as_mut()
                .filter(|c| c.dw == dw && c.dh == dh)
            {
                if cache.images_changed {
                    // A completed download changes intrinsic dimensions, not
                    // selector matches. A concurrent DOM edit still needs the
                    // full pass, even when that edit alone was paint-only.
                    if cache.before_edits.is_none() && self.animations.is_empty() {
                        let cascade = (std::mem::take(&mut cache.styles), cache.root_scheme_dark);
                        return self.rebuild_boxes(dw, dh, header_h, Some(cascade));
                    }
                } else {
                    previous = cache.before_edits.take();
                    if previous.is_none() {
                        return false;
                    }
                }
            }
        }
        let mut patched = seed;
        let mut fonts_changed = false;
        // Both CSSOM edits and new image sources can arrive in a later DOM snapshot.
        if let LoadState::Loaded {
            doc: Some(doc),
            url,
            styles,
            console,
            images,
            image_sources: Some(sources),
        } = &mut self.state
        {
            let base = base_url(doc, url);
            if let Some(css) = &mut self.navigation_css {
                let sheets_changed = css.refresh(doc, &base, styles, console);
                if sheets_changed {
                    patched = None;
                    // Sheets inserted after load can introduce faces needed by
                    // this very layout, including generated icon content.
                    fonts_changed = Self::load_font_faces(
                        &mut self.font_faces,
                        &mut self.web_font_cache,
                        styles,
                        &base,
                        doc,
                    );
                } else if self.animations.is_empty() {
                    if let (Some(old), Some(cache)) = (previous, self.layout_cache.as_mut()) {
                        style::set_color_scheme_dark(self.is_dark);
                        style::set_prefers_reduced_motion(self.reduced_motion);
                        style::set_prefers_contrast(self.contrast);
                        style::set_forced_colors(self.forced_colors);
                        match style::restyle_edits(doc, &old, styles, &mut cache.styles) {
                            Some(false) => return false,
                            Some(true) => {
                                patched = Some((
                                    std::mem::take(&mut cache.styles),
                                    cache.root_scheme_dark,
                                ))
                            }
                            None => {}
                        }
                    }
                }
            }
            refresh_images(
                doc,
                &base,
                console,
                sources,
                images,
                Some(&self.raster_cache),
            );
            sources.sprites.refresh(doc, &base, url);
            self.videos
                .sync(doc, &base, self.open_audio.clone(), self.background_media);
        }
        if fonts_changed {
            self.sync_page_measurer();
            self.active_fonts = self.script_fonts.take_changed();
        }
        self.rebuild_boxes(dw, dh, header_h, patched)
    }

    pub(super) fn rebuild_boxes(
        &mut self,
        dw: u32,
        dh: u32,
        header_h: f32,
        patched: Option<ComputedCascade>,
    ) -> bool {
        // Compute into owned values first so the `&self.state` borrow ends before we assign.
        let computed = if let (
            Some(font),
            LoadState::Loaded {
                doc: Some(d),
                styles,
                console,
                url,
                images,
                ..
            },
        ) = (self.font.as_ref(), &self.state)
        {
            // The shell draws the console outside the page framebuffer.
            let _ = console;
            let page_max_y = dh as f32;
            // Lay out against the LOGICAL (CSS-px) viewport, not the device framebuffer: a real
            // browser lays out in CSS px and rasterizes at the backing scale. `dw`/`dh` are device
            // px (= logical × scale), so divide back out here. The resulting CSS-px box tree is
            // scaled to device px by `scale_layout_tree` below, which is the space the rest of the
            // engine (painter, hit-testing, `getBoundingClientRect` ÷ scale, scrollbar) works in.
            // This keeps the cascade's viewport metrics (media queries, `vw`/`vh`) — fed the logical
            // size at line ~315 — consistent with the layout viewport.
            let vw = (dw as f32 / self.scale).max(1.0);
            let vh = ((page_max_y - header_h) / self.scale).max(1.0);
            let page = self.js_context.page_measurer();
            let fallback = FontMeasurer {
                font,
                faces: self.active_fonts.as_ref().unwrap_or(&self.font_faces),
            };
            let measurer: &dyn layout::TextMeasurer = match page.as_deref() {
                Some(m) => m,
                None => &fallback,
            };
            let mut intrinsic_sizes: HashMap<dom::NodeId, (f32, f32)> = images
                .iter()
                .map(|(&id, img)| (id, (img.w as f32, img.h as f32)))
                .collect();
            // Keep a replaced box while the decoder prepares its first frame.
            // Reflow when intrinsic dimensions arrive, not on every picture.
            if self.background_media {
                for (&id, &playing) in d.media_playing.iter() {
                    if playing {
                        intrinsic_sizes.entry(id).or_insert((300., 150.));
                    }
                }
            }
            for (id, frame) in self.videos.frames() {
                intrinsic_sizes.insert(id, (frame.w as f32, frame.h as f32));
            }
            // <canvas> intrinsic size = its width/height attributes (default 300x150). Layout's
            // canvas branch reads attrs directly too, but seeding this keeps aspect-ratio scaling
            // (one CSS dimension set) consistent with how <img> is handled.
            collect_canvas_intrinsics(d, &mut intrinsic_sizes);
            style::set_prefers_reduced_motion(self.reduced_motion);
            style::set_prefers_contrast(self.contrast);
            style::set_forced_colors(self.forced_colors);
            let (mut computed, root_scheme_dark) =
                patched.unwrap_or_else(|| style::cascade_with_root_scheme(d, styles, self.is_dark));
            let vector_sizes = vector_image_sizes(images);
            style::resolve_size_queries(d, styles, &mut computed, |map| {
                let tree = layout::layout_document_with_images(
                    d,
                    map,
                    vw,
                    vh,
                    measurer,
                    layout::ImageMetrics {
                        sizes: &intrinsic_sizes,
                        generated: &HashMap::new(),
                        vector_sizes: &vector_sizes,
                    },
                    self.focused_node,
                );
                layout::query_sizes(&tree, map)
            });
            self.animations
                .sample(styles, &mut computed, Instant::now());
            style::apply_embedded_link_colors(d, styles, &mut computed);
            let generated_images = load_generated_images(
                d,
                &computed,
                url,
                Some(font),
                &self.raster_cache,
                &mut self.bg_sources,
            );
            let generated_sizes = generated_images
                .iter()
                .map(|(&origin, (_, img))| (origin, (img.w as f32, img.h as f32)))
                .collect();
            // The remembered size survives image, script and font reflows.
            // Only layout sees the placeholder. CSSOM still reports auto.
            let saved = visibility::apply_skipped(
                &mut computed,
                &mut self.skipped_content,
                d,
                self.focused_node,
            );
            let mut root = layout::layout_document_with_images(
                d,
                &computed,
                vw,
                vh,
                measurer,
                layout::ImageMetrics {
                    sizes: &intrinsic_sizes,
                    generated: &generated_sizes,
                    vector_sizes: &vector_sizes,
                },
                self.focused_node,
            );
            computed.extend(saved);
            let caret_offset = self
                .focused_node
                .filter(|id| id.0 < d.len() && is_editable_text_field(d, *id))
                .and_then(|id| {
                    let offset = self.session.as_ref()?.caret_offset(id)?;
                    layout::position_control_caret(&mut root, d, id, offset, measurer);
                    Some(offset)
                });
            // CSS px → device px: bake the backing scale into the box tree so every downstream
            // consumer keeps working in device px (the painter blits 1:1, hit-testing matches the
            // device-px cursor, `getBoundingClientRect` divides back to CSS px).
            scale_layout_tree(&mut root, self.scale);
            let content_h = layout::document_scroll_height(&root, &computed);
            let hidden = (
                viewport_scroll_hidden("overflow-x", d, &computed),
                viewport_scroll_hidden("overflow-y", d, &computed),
                d.get(d.root())
                    .children
                    .iter()
                    .find_map(|id| computed.get(id))
                    .is_some_and(|s| {
                        s.extra_properties
                            .get("scrollbar-width")
                            .is_some_and(|v| v == "none")
                    }),
            );
            Some((
                root,
                content_h,
                root_scheme_dark,
                computed,
                hidden,
                generated_images,
                caret_offset,
            ))
        } else {
            None
        };
        // A rebuilt tree starts in unscrolled coordinates, including when a
        // script or resize requests layout before the next paint. Never pair its
        // fresh rectangles with translations applied to the discarded tree.
        self.element_scroll_offsets.clear();
        self.layout_cache = computed.map(
            |(
                root,
                content_h,
                root_scheme_dark,
                styles,
                viewport_scroll_hidden,
                generated_images,
                caret_offset,
            )| LayoutCache {
                caret_offset,
                auto_boxes: visibility::collect(&root, &styles, self.scale),
                generated_images,
                before_edits: None,
                images_changed: false,
                bitmaps_ready: false,
                observer_rects: None,
                viewport_x_hidden: viewport_scroll_hidden.0,
                viewport_scroll_hidden: viewport_scroll_hidden.1,
                scrollbar_hidden: viewport_scroll_hidden.2,
                content_w: layout::document_scroll_width(&root, &styles),
                script_scroll_x: 0.,
                fixed_scroll_x: 0.,
                script_scroll_y: 0.,
                fixed_scroll_y: 0.,
                fixed_geometry: Default::default(),
                fixed_paths: layout::viewport_fixed_paths(&root, &styles),
                reads_backdrop: reads_backdrop(&root),
                sticky_paths: layout::viewport_sticky_paths(
                    &root,
                    &styles,
                    dh as f32 / self.scale,
                    self.scale,
                ),
                dw,
                dh,
                root,
                content_h,
                root_scheme_dark,
                styles,
            },
        );
        // A late script or font can change the target's document position.
        // Only realign if neither the viewport nor the target has changed.
        if let Some((id, y)) = self.fragment_anchor.take() {
            if self.scroll_y == y
                && matches!(&self.state, LoadState::Loaded { doc: Some(doc), .. } if doc.fragment_target() == Some(id))
            {
                self.align_fragment(id);
            }
        }
        true
    }

    /// Rebuild [`Self::canvas_bitmaps`] from the JS 2D-context display lists. Pulls every canvas's
    /// `{id,width,height,commands}` via the Session, parses the JSON, and rasterizes each command
    /// stream into an RGBA bitmap. Guarded: returns immediately if there's no script Session or the
    /// loaded DOM contains no `<canvas>` (the common case), so non-canvas pages pay nothing.
    pub(crate) fn update_canvas_bitmaps(&mut self) {
        // Guard: skip the JS round-trip unless the DOM actually has a <canvas>.
        let has_canvas = matches!(&self.state, LoadState::Loaded { doc: Some(d), .. }
            if (0..d.len()).any(|i| matches!(&d.get(dom::NodeId(i)).data,
                dom::NodeData::Element(e) if e.tag.eq_ignore_ascii_case("canvas"))));
        if !has_canvas {
            if !self.canvas_bitmaps.is_empty() {
                self.canvas_bitmaps.clear();
            }
            return;
        }
        let json = match &self.session {
            Some(session) => session.canvas_lists(),
            None => self
                .frame_canvas_lists
                .clone()
                .unwrap_or_else(|| "[]".into()),
        };
        let font = self.font.as_ref();
        // Source pixels for drawImage: decoded <img> bitmaps (by node id) plus PREVIOUS-frame canvas
        // bitmaps (canvas-draws-canvas uses last frame — a one-frame lag, acceptable).
        let empty_images: PageImages = HashMap::new();
        let images: &PageImages = match &self.state {
            LoadState::Loaded { images, .. } => images,
            _ => &empty_images,
        };
        let mut sources: HashMap<usize, (&[u8], u32, u32)> = HashMap::new();
        for (id, img) in images.iter() {
            sources.insert(id.0, (img.rgba.as_slice(), img.w, img.h));
        }
        for (id, img) in self.canvas_bitmaps.iter() {
            sources
                .entry(id.0)
                .or_insert((img.rgba.as_slice(), img.w, img.h));
        }
        let mut next: HashMap<dom::NodeId, DecodedImage> = HashMap::new();
        for cv in canvas::parse_canvas_lists(&json) {
            let bmp = canvas::rasterize_canvas(&cv, font, &sources);
            next.insert(dom::NodeId(cv.id), bmp);
        }
        // Synchronous getImageData can start with these pixels and replay
        // only commands recorded since the frame was submitted.
        let pixels: Vec<(usize, u32, u32, Vec<u8>)> = next
            .iter()
            .map(|(id, img)| (id.0, img.w, img.h, img.rgba.clone()))
            .collect();
        if let Some(session) = &self.session {
            session.set_canvas_pixels(pixels);
        }
        self.canvas_bitmaps = next;
    }

    /// Only replaced boxes consume SVG bitmaps. Nested shapes, definitions
    /// and hidden icons need no independent rasterization.
    pub(crate) fn update_svg_bitmaps(&mut self) {
        self.svg_bitmaps.clear();
        let (
            LoadState::Loaded {
                doc: Some(doc),
                image_sources,
                images,
                ..
            },
            Some(cache),
        ) = (&self.state, &self.layout_cache)
        else {
            return;
        };
        let mut rects = HashMap::new();
        collect_content_rects(&cache.root, &mut rects);
        let mut ids = svg::SvgIds::new(doc);
        ids.images = Some(images);
        if let Some(sources) = image_sources {
            ids.attach_sprites(&sources.sprites);
        }
        let mut budget = None;
        for (node, r) in rects {
            let id = dom::NodeId(node);
            // Match the image selected for painting. A scaled SVG from
            // the original src must never cover a CSS content replacement.
            if let Some(image) = cache
                .generated_images
                .get(&layout::BoxOrigin::Element(id))
                .map(|(_, image)| image)
                .or_else(|| images.get(&id))
            {
                let Some(bytes) = &image.svg_bytes else {
                    continue;
                };
                // Preserve the source aspect ratio for object-fit and leave the
                // intrinsic bitmap untouched for layout and naturalWidth.
                let factor = (r.width / image.w as f32)
                    .max(r.height / image.h as f32)
                    .min(resources::SVG_SAMPLE_EDGE as f32 / image.w.max(image.h) as f32);
                if r.width > 0. && r.height > 0. {
                    let w = (image.w as f32 * factor).round().max(1.) as u32;
                    let h = (image.h as f32 * factor).round().max(1.) as u32;
                    // Redraw smaller viewBox artwork at device size too. Keep
                    // the intrinsic sample if rounding would change its ratio
                    // and therefore the object-fit crop.
                    if (w, h) == (image.w, image.h) || (factor < 1. && w * image.h != h * image.w) {
                        continue;
                    }
                    let cost = (w * h * 4) as usize;
                    let remaining =
                        budget.get_or_insert_with(|| resources::remaining_image_bytes(images));
                    if cost > *remaining {
                        continue;
                    }
                    if let Some(bitmap) = resources::decode_svg_sized(bytes, w, h, None) {
                        *remaining -= cost;
                        self.svg_bitmaps.insert(id, bitmap);
                    }
                }
                continue;
            }
            let dom::NodeData::Element(el) = &doc.get(id).data else {
                continue;
            };
            if !el.tag.eq_ignore_ascii_case("svg") {
                continue;
            }
            let (w, h) = if r.width >= 1.0 && r.height >= 1.0 {
                (r.width, r.height)
            } else {
                let (iw, ih) = svg::intrinsic_size(el);
                (iw * self.scale, ih * self.scale)
            };
            // Clamp both axes by the same factor. Independent limits change
            // the viewport aspect ratio and expose empty bands around viewBox art.
            let scale = (4096.0 / w.max(h)).min(1.);
            let pixels = |axis: f32| (axis * scale).round().clamp(1., 4096.) as u32;
            let bmp = svg::rasterize_with_ids(
                &ids,
                id,
                svg::RasterRegion::full(pixels(w), pixels(h)),
                self.font.as_ref(),
                Some(&cache.styles),
                false,
            );
            self.svg_bitmaps.insert(id, bmp);
        }
    }

    /// Build a per-box `mask-image` coverage bitmap for every masked element (the icon technique:
    /// `background: currentColor; mask: url(icon.svg) ... / contain`). Walks the laid-out tree for
    /// boxes whose `extras.mask_image` is set, fetches/decodes each distinct mask source once
    /// (cached in `self.mask_sources` keyed by url), then rasterizes the source to the box's
    /// border-box device size honoring `contain`/`cover`/stretch. The result's ALPHA channel is the
    /// mask coverage the painter multiplies the background by. Guarded: mask-free pages clear the
    /// caches and pay nothing. Call AFTER `ensure_layout`.
    pub(crate) fn update_mask_bitmaps(&mut self) {
        // Gather (box origin, border-box device rect, MaskImage) for every masked box in the layout tree.
        let mut targets: Vec<(layout::BoxOrigin, layout::Rect, style::MaskImage)> = Vec::new();
        if let Some(cache) = &self.layout_cache {
            collect_mask_targets(&cache.root, &mut targets);
        }
        if targets.is_empty() {
            if !self.mask_bitmaps.is_empty() {
                self.mask_bitmaps.clear();
            }
            if !self.mask_sources.is_empty() {
                self.mask_sources.clear();
            }
            return;
        }

        // Mask `url(...)`s are resolved against their owning stylesheet's base during the cascade
        // (see `style::apply_declaration`), so `mask.url` is normally already absolute. The page
        // URL here is a FALLBACK for masks whose base was unknown (inline `style=""`, or a sheet
        // parsed without a base) — `load_mask_source` joins it, which leaves an absolute url intact.
        let base = match &self.state {
            LoadState::Loaded { url, .. } => url.clone(),
            _ => String::new(),
        };

        let mut live = std::collections::HashSet::new();
        let missing: Vec<_> = targets
            .iter()
            .map(|(_, _, m)| &m.url)
            .filter(|&url| live.insert(url) && !self.mask_sources.contains_key(url))
            .collect();
        load_mask_sources(&missing, &base, &mut self.mask_sources);
        self.mask_sources.retain(|k, _| live.contains(k));

        let font = self.font.as_ref();
        let mut next: HashMap<layout::BoxOrigin, DecodedImage> = HashMap::new();
        for (id, rect, mask) in targets {
            let src = match self.mask_sources.get(&mask.url) {
                Some(s) => s,
                None => continue, // fetch/decode failed
            };
            let w = rect.width.round().clamp(1.0, 4096.0) as u32;
            let h = rect.height.round().clamp(1.0, 4096.0) as u32;
            let cov = rasterize_mask_coverage(src, w, h, mask.size, font);
            next.insert(id, cov);
        }
        self.mask_bitmaps = next;
    }

    fn start_preview_backgrounds<'scope>(
        &self,
        scope: &'scope std::thread::Scope<'scope, '_>,
        base: &str,
    ) -> Vec<(
        String,
        std::thread::ScopedJoinHandle<'scope, Option<BackgroundDownload>>,
    )> {
        let Some(cache) = &self.layout_cache else {
            return Vec::new();
        };
        let mut targets = Vec::new();
        collect_bg_targets(&cache.root, &mut targets);
        let mut seen = std::collections::HashSet::new();
        targets
            .iter()
            .flat_map(|(_, _, layers)| layers)
            .map(|bg| &bg.url)
            .filter(|&url| {
                !url.trim().starts_with("data:")
                    && seen.insert(url)
                    && !self.bg_sources.contains_key(url)
            })
            .take(MAX_CONCURRENT_IMAGE_FETCHES)
            .filter_map(|url| {
                let abs = background_request_url(base, url.trim())?;
                let raster = self.raster_cache.clone();
                let observer = net::NetworkObserver::current();
                let job = scope.spawn(move || {
                    let _guard = observer.enter();
                    BackgroundDownload::fetch(&abs, &raster)
                });
                Some((url.clone(), job))
            })
            .collect()
    }

    /// Build a per-box `background-image` bitmap for every box with `extras.background_images`: fetch
    /// + decode each distinct source once (cached in `self.bg_sources` keyed by url), then compose it
    /// into the box's border-box device size honoring `background-size`/`-repeat`/`-position`. The
    /// painter blits the result (source-over) atop the box's background color. Background-free pages
    /// clear the caches and pay nothing. Call AFTER `ensure_layout`.
    pub(crate) fn update_bg_image_bitmaps(&mut self) {
        self.fixed_bg_scroll = None;
        let mut targets = Vec::new();
        if let Some(cache) = &self.layout_cache {
            collect_bg_targets(&cache.root, &mut targets);
        }
        let generated = self
            .layout_cache
            .as_ref()
            .map(|cache| &cache.generated_images);
        if targets.is_empty() && generated.is_none_or(HashMap::is_empty) {
            if !self.bg_bitmaps.is_empty() {
                self.bg_bitmaps.clear();
            }
            if !self.bg_sources.is_empty() {
                self.bg_sources.clear();
            }
            self.canvas_bg = None;
            return;
        }

        // url()s are resolved against their stylesheet base during the cascade, so they're normally
        // absolute; the page URL is a FALLBACK for inline styles / base-less sheets.
        let base = match &self.state {
            LoadState::Loaded { url, .. } => url.clone(),
            _ => String::new(),
        };
        let mut live = std::collections::HashSet::new();
        let missing: Vec<_> = targets
            .iter()
            .flat_map(|(_, _, layers)| layers)
            .map(|bg| &bg.url)
            .chain(
                generated
                    .into_iter()
                    .flat_map(|images| images.values().map(|(url, _)| url)),
            )
            .filter(|&url| live.insert(url) && !self.bg_sources.contains_key(url))
            .collect();
        load_bg_sources(
            &missing,
            &base,
            self.font.as_ref(),
            &mut self.bg_sources,
            &self.raster_cache,
        );
        self.bg_sources.retain(|k, _| live.contains(k));
        // CSS background propagation: the root (`<html>`) background image — or the `<body>`'s when
        // html has none — is painted on the canvas at the viewport size, not on its own box. (Without
        // this, a body image tiles to the body box's height, which varies with content.)
        self.canvas_bg = None;
        let prop = self.layout_cache.as_ref().and_then(|cache| {
            // Only the root or, for a transparent HTML root, its body
            // can propagate a background image to the canvas.
            let LoadState::Loaded { doc: Some(doc), .. } = &self.state else {
                return None;
            };
            let root_area = canvas_boxes(&cache.root, doc)
                .next()?
                .dimensions
                .padding_box();
            for node in canvas_boxes(&cache.root, doc) {
                if let Some(nid) = node.node {
                    if targets
                        .iter()
                        .any(|(n, _, _)| *n == layout::BoxOrigin::Element(nid))
                    {
                        return Some((nid, cache.content_h, root_area));
                    }
                    if node.style.background_color.is_some() && node.style.background_alpha != 0 {
                        break;
                    }
                }
            }
            None
        });
        if let Some((pid, content_h, area)) = prop {
            if let Some(pos) = targets
                .iter()
                .position(|(n, _, _)| *n == layout::BoxOrigin::Element(pid))
            {
                let (_, _, bg) = targets.remove(pos);
                let vw = (self.vp_w as f32 * self.scale).round().clamp(1.0, 8192.0) as u32;
                let vh = ((self.vp_h as f32 * self.scale).max(content_h))
                    .round()
                    .clamp(1.0, 8192.0) as u32;
                // Cache whole tiles on each repeating axis. A minimum strip size
                // keeps tiny tiles cheap to paint. Percentage positioning needs
                // the original extent, so leave that axis at its full size.
                let strip = |tile: u32, extent: u32, position: style::BgLen, repeat: bool| {
                    let independent = matches!(
                        position,
                        style::BgLen::Auto
                            | style::BgLen::Px(_)
                            | style::BgLen::Pct(0.)
                            | style::BgLen::Calc(0., _)
                    );
                    (repeat && independent && tile > 0 && tile <= extent)
                        .then(|| 128u32.div_ceil(tile) * tile)
                };
                let (x, y) = match bg.as_slice() {
                    [layer] if matches!(layer.size, style::BgSize::Auto) => self
                        .bg_sources
                        .get(&layer.url)
                        .map(|src| {
                            use style::BgRepeat::*;
                            (
                                strip(
                                    src.bitmap.w,
                                    vw,
                                    layer.position.0,
                                    matches!(layer.repeat, Repeat | RepeatX),
                                ),
                                strip(
                                    src.bitmap.h,
                                    vh,
                                    layer.position.1,
                                    matches!(layer.repeat, Repeat | RepeatY),
                                ),
                            )
                        })
                        .unwrap_or_default(),
                    _ => (None, None),
                };
                self.canvas_bg = compose_layers(
                    &self.bg_sources,
                    x.unwrap_or(vw),
                    y.unwrap_or(vh),
                    // Propagation extends the painting area to the canvas,
                    // but positioning still uses the root padding box.
                    |layer| {
                        if layer.fixed {
                            layout::Edges::default()
                        } else {
                            layout::Edges {
                                left: area.x,
                                top: area.y,
                                right: x.unwrap_or(vw) as f32 - area.x - area.width,
                                bottom: y.unwrap_or(vh) as f32 - area.y - area.height,
                            }
                        }
                    },
                    &bg,
                )
                .map(|bitmap| CanvasBackground {
                    node: pid,
                    bitmap,
                    repeat_x: x.is_some(),
                    repeat_y: y.is_some(),
                });
            }
        }

        let mut next = HashMap::new();
        for (id, dimensions, mut bg) in targets {
            let rect = dimensions.border_box();
            // A fixed layer uses the viewport as its positioning area but is
            // still clipped to its own box. Convert to local tile coordinates.
            for layer in bg.iter_mut().filter(|l| l.fixed) {
                let Some(src) = self.bg_sources.get(&layer.url) else {
                    continue;
                };
                self.fixed_bg_scroll = Some(self.scroll_y);
                let vw = (self.vp_w as f32 * self.scale).round() as u32;
                let vh = (self.vp_h as f32 * self.scale).round() as u32;
                let (tw, th) = bg_tile_size(src, vw, vh, layer.size.clone());
                use style::BgLen::Px;
                layer.size = style::BgSize::Exact(Px(tw), Px(th));
                layer.position = (
                    Px(bg_offset(layer.position.0, vw as f32, tw)
                        - rect.x
                        - dimensions.border.left),
                    Px(
                        bg_offset(layer.position.1, vh as f32, th) - rect.y - dimensions.border.top
                            + self.scroll_y,
                    ),
                );
            }
            let w = rect.width.round().clamp(1.0, 8192.0) as u32;
            let h = rect.height.round().clamp(1.0, 8192.0) as u32;
            // A layout change elsewhere need not resample an unchanged photograph.
            // Fixed positions have already been resolved relative to the viewport.
            let source = match bg.as_slice() {
                [layer] => self
                    .bg_sources
                    .get(&layer.url)
                    .filter(|src| !src.is_svg && src.bitmap.animation.is_none())
                    .map(|src| std::sync::Arc::downgrade(&src.bitmap)),
                _ => None,
            };
            let border = dimensions.border;
            if let Some(previous) = self.bg_bitmaps.remove(&id) {
                if previous.bitmap.w == w
                    && previous.bitmap.h == h
                    && previous.border == border
                    && previous.layers == bg
                    && previous
                        .source
                        .as_ref()
                        .zip(source.as_ref())
                        .is_some_and(|(old, new)| old.ptr_eq(new))
                {
                    next.insert(id, previous);
                    continue;
                }
            }
            if let Some(bitmap) = compose_layers(&self.bg_sources, w, h, |_| border, &bg) {
                next.insert(
                    id,
                    BoxBackground {
                        bitmap,
                        border,
                        layers: bg,
                        source,
                    },
                );
            }
        }
        self.bg_bitmaps = next;
    }

    /// Push the freshly-built layout to the JS Session so `getBoundingClientRect()` /
    /// `offsetWidth` / `scrollHeight` etc. return real values. Converts the engine's
    /// document-absolute, top-origin **device-px** border-box rects to **CSS px** (÷ scale) and
    /// fires them at the Session worker (fire-and-forget — no reply). Callers gate this on
    /// "layout was actually rebuilt this frame" to avoid shipping the whole rect table every tick.
    ///
    /// Rectangles use document coordinates in CSS pixels. The session subtracts
    /// both viewport offsets to obtain client coordinates.
    pub(crate) fn push_layout_rects(&mut self) {
        if self.session.is_some() {
            if let Some(snapshot) = self.layout_snapshot() {
                self.session.as_ref().unwrap().set_layout_rects(snapshot);
                self.publish_video_frames();
            }
        }
    }

    fn layout_snapshot(&mut self) -> Option<js::LayoutSnapshot> {
        let cache = self.layout_cache.as_mut()?;
        let inv = if self.scale > 0.0 {
            1.0 / self.scale
        } else {
            1.0
        };
        let geometry = match &self.state {
            LoadState::Loaded { doc: Some(doc), .. } => {
                layout::client_rects(&cache.root, doc, &cache.styles, inv)
            }
            _ => layout::ClientRects::default(),
        };
        let list: Vec<(usize, f32, f32, f32, f32)> = geometry
            .bounds
            .iter()
            .map(|(&id, r)| (id, r.x, r.y, r.width, r.height))
            .collect();
        // At unit scale the CSSOM already collected precisely the bounds
        // used by observers. Retain the map instead of walking the tree again.
        if inv == 1.0 {
            cache.observer_rects = Some(geometry.bounds);
        }
        // Decoded intrinsic size of each <img>, for img.naturalWidth/naturalHeight. The decoded
        // bitmap's w/h are stored in CSS px (the same values layout seeds into intrinsic_sizes).
        let naturals: Vec<(usize, f32, f32)> = match &self.state {
            LoadState::Loaded { images, .. } => images
                .iter()
                .map(|(id, img)| (id.0, img.w as f32, img.h as f32))
                .collect(),
            _ => Vec::new(),
        };
        // CSSOM used inset values per positioned box (device px -> CSS px), for getComputedStyle's
        // resolved value of top/right/bottom/left when the element has a box.
        let mut insets: HashMap<usize, [f32; 4]> = HashMap::new();
        collect_used_insets(&cache.root, &mut insets);
        let inset_list: Vec<(usize, f32, f32, f32, f32)> = insets
            .iter()
            .map(|(&id, v)| (id, v[0] * inv, v[1] * inv, v[2] * inv, v[3] * inv))
            .collect();
        // CSSOM used margin values (device px -> CSS px), for getComputedStyle's resolved margins.
        let mut margins: HashMap<usize, [f32; 4]> = HashMap::new();
        let mut grid_tracks = HashMap::new();
        let mut paddings = HashMap::new();
        collect_used_geometry(
            &cache.root,
            &mut margins,
            &mut grid_tracks,
            &mut paddings,
            inv,
        );
        let margin_list: Vec<(usize, f32, f32, f32, f32)> = margins
            .iter()
            .map(|(&id, v)| (id, v[0] * inv, v[1] * inv, v[2] * inv, v[3] * inv))
            .collect();
        cache.script_scroll_x = cache.clamp_scroll_x(self.scroll_x) / self.scale;
        let scroll_y_css = cache.clamp_scroll_y(self.scroll_y) / self.scale;
        cache.script_scroll_y = scroll_y_css;
        let doc_height_css = cache.content_h * inv;
        let image_requests = match &self.state {
            LoadState::Loaded { doc: Some(doc), .. } => doc
                .constructed_images
                .iter()
                .filter(|(_, rev)| **rev != 0)
                .map(|(id, rev)| (*id, *rev))
                .collect(),
            _ => Vec::new(),
        };
        Some(js::LayoutSnapshot {
            image_readbacks: match &self.state {
                LoadState::Loaded {
                    url,
                    images,
                    image_sources: Some(sources),
                    doc: Some(doc),
                    ..
                } => sources.readbacks(url, doc, images),
                _ => Default::default(),
            },
            failed_images: match &self.state {
                LoadState::Loaded {
                    images,
                    image_sources: Some(sources),
                    ..
                } => sources.failed_images(images),
                _ => Default::default(),
            },
            linked_styles: Vec::new(),
            inline_fragments: geometry.fragments,
            flow_ends: geometry.flow_ends,
            image_requests,
            rects: list,
            applied_scroll: self
                .element_scroll_offsets
                .iter()
                .map(|(id, &(x, y))| (id.0, (x * inv, y * inv)))
                .collect(),
            naturals,
            generated_sizes: cache
                .generated_images
                .iter()
                .map(|(&origin, (_, bitmap))| (origin, (bitmap.w as f32, bitmap.h as f32)))
                .collect(),
            animation_samples: self.animations.sampled().clone(),
            vector_sizes: match &self.state {
                LoadState::Loaded { images, .. } => vector_image_sizes(images),
                _ => HashMap::new(),
            },
            insets: inset_list,
            margins: margin_list,
            grid_tracks,
            paddings,
            scroll_x_css: cache.script_scroll_x,
            doc_width_css: cache.content_w * inv,
            scroll_y_css,
            doc_height_css,
            hit_regions: layout::HitRegions::from_layout(&cache.root, inv),
        })
    }

    /// Pull CSSOM element scroll offsets from the live JS context and apply their delta to the
    /// cached layout tree. Layout remains the source of sizes; this only changes visual geometry,
    /// so scrolling avoids cascade/reflow while paint, hit testing, and pushed client rects agree.
    fn sync_element_scroll_offsets(&mut self) -> bool {
        let raw = match &self.session {
            Some(session) => session.element_scroll_offsets(),
            None => self.frame_scroll_offsets.clone().unwrap_or_default(),
        };
        let mut next: HashMap<dom::NodeId, (f32, f32)> = HashMap::new();
        for entry in raw.split(';').filter(|s| !s.is_empty()) {
            let mut fields = entry.split(':');
            let (Some(id), Some(x), Some(y), None) = (
                fields.next().and_then(|v| v.parse::<usize>().ok()),
                fields.next().and_then(|v| v.parse::<f32>().ok()),
                fields.next().and_then(|v| v.parse::<f32>().ok()),
                fields.next(),
            ) else {
                continue;
            };
            next.insert(dom::NodeId(id), (x * self.scale, y * self.scale));
        }

        let mut keys: Vec<dom::NodeId> = self.element_scroll_offsets.keys().copied().collect();
        for key in next.keys().copied() {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        let Some(cache) = self.layout_cache.as_mut() else {
            return false;
        };
        let mut changed = false;
        for node in keys {
            let old = self
                .element_scroll_offsets
                .get(&node)
                .copied()
                .unwrap_or((0.0, 0.0));
            let new = next.get(&node).copied().unwrap_or((0.0, 0.0));
            let dx = old.0 - new.0;
            let dy = old.1 - new.1;
            if (dx.abs() > f32::EPSILON || dy.abs() > f32::EPSILON)
                && translate_scroll_descendants(&mut cache.root, node, dx, dy)
            {
                cache.observer_rects = None;
                cache.fixed_geometry = Default::default();
                changed = true;
            }
        }
        self.element_scroll_offsets = next;
        changed
    }

    /// Paint the current state into a fresh framebuffer and return a reference to it.
    pub fn render(&mut self) -> &Framebuffer {
        self.framebuffer = Some(self.render_owned());
        self.framebuffer.as_ref().unwrap()
    }

    /// Transfer the painted pixels directly to a shell that owns its frames.
    /// Unlike render(), this leaves no borrowed frame in the engine.
    pub fn render_owned(&mut self) -> Framebuffer {
        self.render_reusing(Vec::new())
    }

    /// Render into pixel storage returned by a previous shell frame.
    pub fn render_reusing(&mut self, pixels: Vec<u8>) -> Framebuffer {
        self.paint_frame(pixels, None)
    }

    /// Complete base and ordered overlays, independent of dropped frames.
    pub fn render_layers(&mut self, pixels: Vec<u8>) -> (Framebuffer, PageLayers) {
        let mut layers = PageLayers::default();
        let base = self.paint_frame(pixels, Some(&mut layers));
        (base, layers)
    }

    fn prepare_paint_layout(&mut self, dw: u32, dh: u32, header_h: f32) -> (bool, bool) {
        // Expensive: cascade + layout (cached across scrolls / repeated renders at this size).
        // When the layout was actually (re)built (first paint, viewport resize, or a DOM mutation
        // invalidated the cache), push the fresh rects to the JS Session so element-geometry reads
        // stay current. Scroll-only repaints need new rects only when viewport-positioned boxes moved in document space.
        let layout_changed = self.ensure_layout(dw, dh, header_h);
        // The painter and hit tester use document coordinates. Compensate for viewport
        // scroll once per fixed subtree, including on a rebuild at a nonzero offset.
        let positioned_changed = self.layout_cache.as_mut().is_some_and(|cache| {
            self.scroll_x = cache.clamp_scroll_x(self.scroll_x);
            let dx = self.scroll_x - cache.fixed_scroll_x;
            let y = cache.clamp_scroll_y(self.scroll_y);
            self.scroll_y = y;
            let dy = y - cache.fixed_scroll_y;
            if dx == 0. && dy == 0. {
                return false;
            }
            cache.fixed_scroll_x = self.scroll_x;
            cache.fixed_scroll_y = y;
            layout::offset_fixed_boxes(&mut cache.root, &cache.fixed_paths, dx, dy);
            let moved = layout::offset_sticky_boxes(
                &mut cache.root,
                &mut cache.sticky_paths,
                &cache.styles,
                y,
            );
            if moved {
                cache.fixed_geometry = Default::default();
            }
            let changed = moved || !cache.fixed_paths.is_empty();
            if changed {
                cache.observer_rects = None;
            }
            changed
        });
        let element_scroll_changed = self.sync_element_scroll_offsets();
        if layout_changed || element_scroll_changed {
            self.push_layout_rects();
        } else if positioned_changed {
            if let (Some(session), Some(cache), LoadState::Loaded { doc: Some(doc), .. }) =
                (&self.session, &mut self.layout_cache, &self.state)
            {
                let inv = 1. / self.scale;
                cache.script_scroll_y = cache.clamp_scroll_y(self.scroll_y) / self.scale;
                let geometry = cache.fixed_geometry.snapshot(
                    &cache.root,
                    doc,
                    &cache.styles,
                    &cache.fixed_paths,
                    inv,
                );
                if inv == 1. {
                    cache.observer_rects = Some(geometry.bounds.clone());
                }
                session.set_scroll_rects(
                    geometry,
                    layout::HitRegions::from_layout(&cache.root, inv),
                    cache.script_scroll_y,
                );
            }
        }

        (layout_changed, element_scroll_changed)
    }

    /// Publish geometry between wheel actions without rasterizing a frame
    /// that the next action would discard. Child documents still need their
    /// own viewport updates for hit testing.
    pub fn prepare_wheel_input(&mut self) {
        self.poll_lazy_images();
        self.framebuffer = None;
        let _host = self.js_context.enter();
        let _style_prefs = StylePreferenceGuard::enter(self);
        let dw = (self.vp_w as f32 * self.scale).round().max(1.) as u32;
        let dh = (self.vp_h as f32 * self.scale).round().max(1.) as u32;
        self.prepare_viewport(dw, dh, 0.);
        self.update_frame_bitmaps();
        self.publish_scroll();
    }

    fn publish_scroll(&mut self) {
        if let (Some(session), Some(cache)) = (&self.session, &mut self.layout_cache) {
            let y_css = self.scroll_y / self.scale;
            let x_css = self.scroll_x / self.scale;
            if cache.script_scroll_x != x_css || cache.script_scroll_y != y_css {
                session.set_viewport_scroll(x_css, y_css);
                cache.script_scroll_x = x_css;
                cache.script_scroll_y = y_css;
            }
        }
    }

    fn prepare_viewport(&mut self, dw: u32, dh: u32, header_h: f32) -> bool {
        let (mut layout_changed, element_scrolled) = self.prepare_paint_layout(dw, dh, header_h);
        // Scroll moves content under a stationary pointer. Re-hit-test after
        // clamping and translating fixed, sticky and scrollable descendants.
        // A boundary event can change style or DOM, so refresh geometry once.
        if let Some((x, y)) = self.pointer_position {
            let scroll = (self.scroll_x, self.scroll_y);
            if element_scrolled || scroll != self.pointer_scroll {
                self.pointer_scroll = scroll;
                if let Some(session) = &self.session {
                    session.set_viewport_scroll(scroll.0 / self.scale, scroll.1 / self.scale);
                }
                if self.update_hover(x, y, false) {
                    layout_changed |= self.prepare_paint_layout(dw, dh, header_h).0;
                }
            }
        }

        layout_changed
    }

    fn paint_frame(&mut self, pixels: Vec<u8>, mut layers: Option<&mut PageLayers>) -> Framebuffer {
        self.poll_lazy_images();
        self.framebuffer = None;
        let _host = self.js_context.enter();
        let _style_prefs = StylePreferenceGuard::enter(self);
        let dw = ((self.vp_w as f32) * self.scale).round().max(1.0) as u32;
        let dh = ((self.vp_h as f32) * self.scale).round().max(1.0) as u32;
        // No engine inset: page paints flush at (0,0); margin/padding come from CSS.
        let header_h = 0.0;

        let layout_changed = self.prepare_viewport(dw, dh, header_h);

        // Pull each <canvas>'s JS display list and rasterize it into a bitmap (composited below
        // exactly like a decoded <img>). Guarded so script-free / canvas-free pages pay nothing.
        self.update_canvas_bitmaps();
        // Resolve CSS content replacements before rasterizing their SVGs.
        // Compose per-box `background-image` bitmaps. Only when layout was (re)built — these can be
        // large (full-page backgrounds), so we don't recompose on every scroll repaint.
        if layout_changed
            || self
                .layout_cache
                .as_ref()
                .is_some_and(|cache| !cache.bitmaps_ready)
            || self.fixed_bg_scroll.is_some_and(|y| y != self.scroll_y)
        {
            self.update_bg_image_bitmaps();
        }

        // Rasterize each inline <svg> subtree to a bitmap (also composited like a decoded <img>).
        // After ensure_layout so each SVG's content-box device size is known for crisp output.
        if !self
            .layout_cache
            .as_ref()
            .is_some_and(|cache| cache.bitmaps_ready)
        {
            self.update_svg_bitmaps();
            self.update_mask_bitmaps();
            if let Some(cache) = self.layout_cache.as_mut() {
                cache.bitmaps_ready = true;
            }
        }
        self.update_frame_bitmaps();

        let mut video = self.videos.capture(self.video_waker.as_ref());
        let mut collector = None;
        let mut fb;
        let color_owner;
        let mut scroll_y = self.scroll_y;

        // A loaded HTML page paints on a real document canvas (white by default, or the html/body
        // background). The splash / non-HTML / error states (no layout tree) keep the chrome gradient.
        match (&self.state, &self.layout_cache) {
            (LoadState::Loaded { doc, .. }, Some(cache)) => {
                let background;
                (background, color_owner) = page_background(
                    &cache.root,
                    doc.as_ref(),
                    cache.root_scheme_dark,
                    self.transparent_canvas,
                );
                fb = Framebuffer::page_reusing(dw, dh, background, pixels, self.gpu_paint);
                // Then the propagated root/body background image (CSS background propagation), at the
                // canvas origin, scrolled with the page.
                if let Some(canvas) = &self.canvas_bg {
                    let bg = &canvas.bitmap;
                    let (w, h) = (bg.w as i32, bg.h as i32);
                    let origin = |offset: f32, size: i32, repeat: bool| {
                        let offset = offset.round() as i32;
                        if repeat {
                            -(offset % size)
                        } else {
                            -offset
                        }
                    };
                    let left = origin(self.scroll_x, w, canvas.repeat_x);
                    let mut y = origin(self.scroll_y, h, canvas.repeat_y);
                    while y < dh as i32 {
                        let mut x = left;
                        while x < dw as i32 {
                            fb.blit_rgba(Rect { x, y, w, h }, &bg.rgba, bg.w, bg.h);
                            if !canvas.repeat_x {
                                break;
                            }
                            x += w;
                        }
                        if !canvas.repeat_y {
                            break;
                        }
                        y += h;
                    }
                }
            }
            _ => {
                color_owner = None;
                fb = Framebuffer::new(dw, dh);
                paint_gradient(&mut fb);
            }
        }

        let px = 16.0 * self.scale;
        if let Some(font) = self.font.as_ref() {
            match &self.state {
                LoadState::Empty => {
                    draw_text(
                        &mut fb,
                        font,
                        "browser — phase 2",
                        12.0 * self.scale,
                        19.0 * self.scale,
                        13.0 * self.scale,
                        Color::rgb(120, 200, 255),
                    );
                    draw_text(
                        &mut fb,
                        font,
                        "Enter a URL and press Go.",
                        12.0 * self.scale,
                        60.0 * self.scale,
                        px,
                        Color::WHITE,
                    );
                }
                LoadState::Loaded {
                    url,
                    doc,
                    images,
                    styles: sheets,
                    ..
                } => {
                    let left = -self.scroll_x;
                    let page_max_y = dh as f32;
                    let viewport_height = (page_max_y - header_h).max(1.0);

                    if let Some(cache) = &self.layout_cache {
                        // Scroll just re-paints the cached layout at a new offset.
                        scroll_y = cache.clamp_scroll_y(scroll_y);
                        // Resolve the selection (if any) into a per-text-run highlight range, in the
                        // same DFS order the painter visits text runs. A running counter in the
                        // painter indexes into this so each run highlights its selected sub-range.
                        // A programmatic `getSelection()` selection (committed by page JS) takes
                        // precedence and carries per-element `::selection` colors; otherwise the
                        // mouse-drag selection paints the default highlight.
                        let active_sel = js::active_selection();
                        let highlights = js::active_highlights();
                        let (mut sel_ranges, mut sel_styles) =
                            if let Some((sn, so, en, eo)) = active_sel {
                                let runs = collect_text_runs(&cache.root);
                                let ranges = js_selection_ranges(&runs, sn, so, en, eo);
                                let styles =
                                    selection_styles(&runs, &ranges, doc, &cache.styles, sheets);
                                (ranges, styles)
                            } else if self.selection.is_some() {
                                let runs = collect_text_runs(&cache.root);
                                (
                                    self.selection_ranges(&runs),
                                    std::collections::HashMap::new(),
                                )
                            } else {
                                (Vec::new(), std::collections::HashMap::new())
                            };
                        // CSS Custom Highlight API: each registered `::highlight(name)` paints its
                        // highlighted runs on top of any selection (later-registered wins on overlap).
                        if !highlights.is_empty() {
                            let runs = collect_text_runs(&cache.root);
                            let (hr, hs) =
                                highlight_styles(&runs, &highlights, doc, &cache.styles, sheets);
                            if sel_ranges.len() < hr.len() {
                                sel_ranges.resize(hr.len(), None);
                            }
                            for (i, r) in hr.into_iter().enumerate() {
                                if r.is_some() {
                                    sel_ranges[i] = r;
                                }
                            }
                            sel_styles.extend(hs);
                        }
                        let mut run_idx = 0usize;
                        // Forced-colors backplate pre-pass: paint every line's Canvas backplate
                        // BEFORE any glyphs, so adjacent inline fragments on one line don't overwrite
                        // each other's text. Spans the full line box (the WPT refs use block bgs).
                        let has_bg_image = self.canvas_bg.is_some() || !self.bg_bitmaps.is_empty();
                        paint_backplates(
                            &mut fb,
                            &cache.root,
                            left,
                            header_h - scroll_y,
                            header_h,
                            page_max_y,
                            (0.0, dw as f32),
                            has_bg_image,
                        );
                        let painted = self.videos.overlay(images);
                        if let Some(page) = layers.as_mut() {
                            page.scroll = [self.scroll_x.round() as i32, scroll_y.round() as i32];
                        }
                        if let Some(page) = layers.filter(|_| {
                            video.is_none() && !cache.reads_backdrop && dw.max(dh) <= 8192
                        }) {
                            collector = Some(Collector {
                                styles: &cache.styles,
                                page,
                                base: None,
                                budget: fb.pixels.len().saturating_mul(8).min(128 * 1024 * 1024),
                            });
                        }
                        paint_box(
                            &mut fb,
                            Fonts {
                                system: font,
                                faces: self.active_fonts.as_ref().unwrap_or(&self.font_faces),
                            },
                            &cache.root,
                            left,
                            header_h - scroll_y,
                            header_h,
                            page_max_y,
                            &painted,
                            &cache.generated_images,
                            &mut video,
                            &self.canvas_bitmaps,
                            &self.svg_bitmaps,
                            &self.mask_bitmaps,
                            &self.bg_bitmaps,
                            self.canvas_bg
                                .as_ref()
                                .map(|canvas| canvas.node)
                                .or(color_owner),
                            &sel_ranges,
                            &mut run_idx,
                            &sel_styles,
                            collector.as_mut(),
                        );
                        let horizontal = !cache.scrollbar_hidden
                            && !cache.viewport_x_hidden
                            && cache.content_w > dw as f32 + 1.;
                        let vertical = !cache.scrollbar_hidden
                            && !cache.viewport_scroll_hidden
                            && cache.content_h > viewport_height + 1.;
                        let opacity = self
                            .scrollbars
                            .opacity((self.scroll_x, scroll_y), (horizontal, vertical));
                        if opacity > 0. {
                            let color = if cache.root_scheme_dark { 255 } else { 0 };
                            let thumb = Color {
                                r: color,
                                g: color,
                                b: color,
                                a: scale_alpha(114, opacity),
                            };
                            if horizontal {
                                paint_scrollbar(
                                    &mut fb,
                                    true,
                                    dw as f32,
                                    cache.content_w,
                                    if cache.root.viewport_reversed_x {
                                        cache.content_w - dw as f32 + self.scroll_x
                                    } else {
                                        self.scroll_x
                                    },
                                    self.scale,
                                    vertical,
                                    thumb,
                                );
                            }
                            if vertical {
                                paint_scrollbar(
                                    &mut fb,
                                    false,
                                    viewport_height,
                                    cache.content_h,
                                    scroll_y,
                                    self.scale,
                                    horizontal,
                                    thumb,
                                );
                            }
                        }
                    } else if doc.is_none() {
                        draw_text(
                            &mut fb,
                            font,
                            &format!("(non-HTML content: {})", url),
                            left,
                            header_h + px * 1.4,
                            px,
                            Color::WHITE,
                        );
                    }
                }
                LoadState::Failed {
                    url,
                    error,
                    focused,
                    ..
                } => {
                    error_page::paint(
                        &mut fb,
                        font,
                        self.scale,
                        self.is_dark,
                        url,
                        error,
                        *focused,
                    );
                }
            }
        }

        // DevTools "Elements" inspector overlay: AFTER the page, draw a translucent fill + 1px
        // outline over the highlighted node's border box (document→screen by subtracting both scroll offsets,
        // matching the rest of paint). Only when a node is set and it has a laid-out rect.
        if let Some(node) = self.inspect_node {
            if let Some(cache) = &self.layout_cache {
                let mut rects: HashMap<usize, layout::Rect> = HashMap::new();
                collect_node_rects(&cache.root, &self.state, &cache.styles, &mut rects);
                if let Some(r) = rects.get(&node.0) {
                    let x = (r.x - self.scroll_x).round() as i32;
                    let y = (r.y - scroll_y).round() as i32;
                    let w = r.width.round().max(0.0) as i32;
                    let h = r.height.round().max(0.0) as i32;
                    if w > 0 && h > 0 {
                        let fill = Color {
                            r: 90,
                            g: 160,
                            b: 255,
                            a: 64,
                        }; // rgba(90,160,255,0.25)
                        let line = Color {
                            r: 90,
                            g: 160,
                            b: 255,
                            a: 230,
                        }; // rgba(90,160,255,0.9)
                        fb.fill_rect(Rect { x, y, w, h }, fill);
                        // 1px solid outline around the border box.
                        fb.fill_rect(Rect { x, y, w, h: 1 }, line);
                        fb.fill_rect(
                            Rect {
                                x,
                                y: y + h - 1,
                                w,
                                h: 1,
                            },
                            line,
                        );
                        fb.fill_rect(Rect { x, y, w: 1, h }, line);
                        fb.fill_rect(
                            Rect {
                                x: x + w - 1,
                                y,
                                w: 1,
                                h,
                            },
                            line,
                        );
                    }
                }
            }
        }

        if let Some(c) = collector {
            c.finish(&mut fb);
        }
        self.scroll_y = scroll_y; // persist the clamped offset
        self.publish_scroll();
        fb.finish_paint();
        self.videos.layer = video.and_then(|v| v.finish(&mut fb));
        fb
    }

    /// Transfer the frame already painted by a dirty tick to the desktop.
    pub fn take_framebuffer(&mut self) -> Option<Framebuffer> {
        self.framebuffer.take()
    }

    /// Borrow the last-rendered framebuffer, if any.
    pub fn framebuffer(&self) -> Option<&Framebuffer> {
        self.framebuffer.as_ref()
    }

    /// JS heap bytes, currently 0 because Lumen does not expose heap accounting. For the tab tooltip.
    pub fn heap_bytes(&self) -> u64 {
        self.session.as_ref().map(|s| s.heap_bytes()).unwrap_or(0)
    }

    /// Cumulative active JS time on this tab's thread, in nanoseconds (0 if no session). The UI
    /// samples deltas over wall-clock to display a CPU %.
    pub fn cpu_ns(&self) -> u64 {
        self.session.as_ref().map(|s| s.cpu_ns()).unwrap_or(0)
    }

    /// The page's `<title>` text (whitespace-collapsed), if the loaded page has one.
    pub fn title(&self) -> Option<String> {
        let doc = match &self.state {
            LoadState::Loaded { doc: Some(d), .. } => d,
            _ => return None,
        };
        let mut title = String::new();
        for &child in &doc.get(doc.title_element()?).children {
            if let dom::NodeData::Text(text) = &doc.get(child).data {
                title.push_str(text);
            }
        }
        let title = title.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
        (!title.is_empty()).then_some(title)
    }
}

/// `::selection` background/text color for a selected run's element.
use crate::painter::SelStyle;

/// Resolve a highlight pseudo's (`::selection` / `::highlight(name)`) painted colors for an
/// originating element: its background, text, and (if it underlines) decoration colors. Forced
/// colors map the highlight to Highlight/HighlightText unless the ORIGINATING element opted out with
/// `forced-color-adjust: none` (the pseudo's own value is ignored, per css-pseudo-4 — a highlight
/// follows its originating element). Returns `None` if the pseudo has no style.
fn resolve_highlight_style(
    d: &dom::Document,
    sheets: &[css::Stylesheet],
    el_id: dom::NodeId,
    el: &style::ComputedStyle,
    pseudo_key: &str,
) -> Option<SelStyle> {
    let ps = style::compute_pseudo_style(d, sheets, el_id, el, pseudo_key)?;
    let (mut bg, mut fg) = (ps.background_color, Some(ps.color));
    if style::forced_colors_active() && !el.forced_color_adjust_off {
        bg = style::system_color("highlight");
        fg = style::system_color("highlighttext");
    }
    // The painter draws text-decoration lines in the text color (it doesn't honor a separate
    // text-decoration-color), so the highlight's underline takes the resolved text color too — this
    // keeps it consistent with how the WPT refs (a styled inline span) render their own underline.
    let underline = if ps.underline { fg } else { None };
    Some((bg, fg, underline))
}

/// Resolve the element a text run belongs to: a run's node is the text node, but highlight pseudos
/// cascade on its nearest ancestor element (the one with a computed style).
fn run_element(
    d: &dom::Document,
    styles: &std::collections::HashMap<dom::NodeId, style::ComputedStyle>,
    node: dom::NodeId,
) -> Option<dom::NodeId> {
    let mut el = node;
    while !styles.contains_key(&el) {
        el = d.get(el).parent?;
    }
    Some(el)
}

/// Map a programmatic selection's element boundaries `(startEl, startOff, endEl, endOff)` to a
/// per-run selected char range in DFS run order — the same shape `Engine::selection_ranges`
/// produces for a mouse selection. Offsets are clamped to each run's length.
fn js_selection_ranges(
    runs: &[TextRun],
    sn: usize,
    so: u32,
    en: usize,
    eo: u32,
) -> Vec<Option<(usize, usize)>> {
    let mut out = vec![None; runs.len()];
    let start = runs.iter().position(|r| r.node == Some(dom::NodeId(sn)));
    let end = runs.iter().rposition(|r| r.node == Some(dom::NodeId(en)));
    let (Some(s0), Some(e0)) = (start, end) else {
        return out;
    };
    // Order the boundaries in run order, carrying each one's char offset.
    let (sr, soff, er, eoff) = if s0 <= e0 {
        (s0, so as usize, e0, eo as usize)
    } else {
        (e0, eo as usize, s0, so as usize)
    };
    for (i, slot) in out.iter_mut().enumerate() {
        if i < sr || i > er {
            continue;
        }
        let len = runs[i].text.chars().count();
        let s = if i == sr { soff } else { 0 }.min(len);
        let e = if i == er { eoff } else { len }.min(len);
        if s < e {
            *slot = Some((s, e));
        }
    }
    out
}

/// Resolve the `::selection` background/text colors for each selected run's element. Applies forced
/// colors: the highlight becomes Highlight/HighlightText unless the ORIGINATING element opted out
/// with `forced-color-adjust: none` (the pseudo's own `forced-color-adjust` is ignored, per
/// css-pseudo-4 — a highlight follows its originating element's value).
fn selection_styles(
    runs: &[TextRun],
    ranges: &[Option<(usize, usize)>],
    doc: &Option<dom::Document>,
    styles: &std::collections::HashMap<dom::NodeId, style::ComputedStyle>,
    sheets: &[css::Stylesheet],
) -> std::collections::HashMap<dom::NodeId, SelStyle> {
    let mut out = std::collections::HashMap::new();
    let Some(d) = doc else {
        return out;
    };
    for (i, r) in runs.iter().enumerate() {
        if ranges.get(i).copied().flatten().is_none() {
            continue;
        }
        let Some(node) = r.node else { continue };
        if out.contains_key(&node) {
            continue;
        }
        let Some(el_id) = run_element(d, styles, node) else {
            continue;
        };
        let Some(el) = styles.get(&el_id) else {
            continue;
        };
        if let Some(st) = resolve_highlight_style(d, sheets, el_id, el, "selection") {
            out.insert(node, st);
        }
    }
    out
}

/// Resolve the Custom Highlight registrations (node id → highlight name) into per-run selected
/// ranges (each fully highlighted) and the resolved `::highlight(name)` colors per element.
fn highlight_styles(
    runs: &[TextRun],
    highlights: &[(usize, String)],
    doc: &Option<dom::Document>,
    styles: &std::collections::HashMap<dom::NodeId, style::ComputedStyle>,
    sheets: &[css::Stylesheet],
) -> (
    Vec<Option<(usize, usize)>>,
    std::collections::HashMap<dom::NodeId, SelStyle>,
) {
    let mut ranges = vec![None; runs.len()];
    let mut out = std::collections::HashMap::new();
    let Some(d) = doc else {
        return (ranges, out);
    };
    for (i, r) in runs.iter().enumerate() {
        let Some(node) = r.node else { continue };
        // The run is highlighted if its text node (or its element) is in any highlight's node set.
        let Some(el_id) = run_element(d, styles, node) else {
            continue;
        };
        let Some((_, name)) = highlights
            .iter()
            .find(|(id, _)| *id == node.0 || *id == el_id.0)
        else {
            continue;
        };
        ranges[i] = Some((0, runs[i].text.chars().count()));
        if out.contains_key(&node) {
            continue;
        }
        let Some(el) = styles.get(&el_id) else {
            continue;
        };
        let key = format!("highlight({name})");
        if let Some(st) = resolve_highlight_style(d, sheets, el_id, el, &key) {
            out.insert(node, st);
        }
    }
    (ranges, out)
}

/// Saves and restores thread-local style media preferences around layout/paint passes so cached
/// repaints and nested child-frame renders always observe the active `Engine`'s preferences.
struct StylePreferenceGuard {
    prev_dark: bool,
    prev_reduced_motion: bool,
    prev_contrast: style::ContrastPreference,
    prev_forced_colors: bool,
}

impl StylePreferenceGuard {
    fn enter(engine: &Engine) -> Self {
        let guard = Self {
            prev_dark: style::color_scheme_dark_current(),
            prev_reduced_motion: style::prefers_reduced_motion(),
            prev_contrast: style::prefers_contrast_explicit(),
            prev_forced_colors: style::forced_colors_explicit(),
        };
        style::set_color_scheme_dark(engine.is_dark);
        style::set_prefers_reduced_motion(engine.reduced_motion);
        style::set_prefers_contrast(engine.contrast);
        style::set_forced_colors(engine.forced_colors);
        guard
    }
}

impl Drop for StylePreferenceGuard {
    fn drop(&mut self) {
        style::set_color_scheme_dark(self.prev_dark);
        style::set_prefers_reduced_motion(self.prev_reduced_motion);
        style::set_prefers_contrast(self.prev_contrast);
        style::set_forced_colors(self.prev_forced_colors);
    }
}

#[cfg(test)]
#[test]
fn preview_retries_a_head_only_prefix_without_parsing_the_tail() {
    let html = format!(
        "<!doctype html><head><!--{}--></head><body>Lead{}<p>Tail</p>",
        " ".repeat(PREVIEW_PREFIX_BYTES),
        " ".repeat(PREVIEW_PREFIX_BYTES)
    );
    let bytes = html.as_bytes();
    assert!(preview_document(&bytes[..PREVIEW_PREFIX_BYTES], "text/html").is_none());
    let doc = preview_document(bytes, "text/html").unwrap();
    let text = (0..doc.len())
        .filter_map(|i| match &doc.get(dom::NodeId(i)).data {
            dom::NodeData::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect::<String>();
    assert_eq!(text.trim(), "Lead");
}

#[test]
#[cfg(test)]
fn preview_cascade_requires_unchanged_connected_content() {
    let mut engine = Engine::new();
    engine.set_viewport(200, 100, 1.);
    engine
        .paint_html_prefix(
            b"<!doctype html><style>.changed{color:red}</style><p>Hello</p>",
            "https://example.test/",
            "text/html",
            PrefixCss::Cached,
            &mut |_| {},
        )
        .unwrap();
    let LoadState::Loaded {
        doc: Some(original),
        ..
    } = &engine.state
    else {
        panic!()
    };
    let mut snapshot = original.clone();
    let id = (0..snapshot.len())
        .map(dom::NodeId)
        .find(|&id| matches!(&snapshot.get(id).data,dom::NodeData::Element(e) if e.tag=="p"))
        .unwrap();
    let mut changed = snapshot.clone();
    let dom::NodeData::Element(e) = &mut changed.get_mut(id).data else {
        panic!()
    };
    e.attrs.insert("class".into(), "changed".into());
    assert!(engine.preview_cascade(&changed).is_none());
    engine.focused_node = Some(id);
    assert!(engine.preview_cascade(&snapshot).is_none());
    engine.focused_node = None;
    // Reading through the mutable arena can break sharing without changing content.
    let _ = snapshot.get_mut(id);
    assert!(engine
        .preview_cascade(&snapshot)
        .unwrap()
        .0
        .contains_key(&id));
}

#[test]
#[cfg(test)]
fn complete_scripted_preview_paints_once_and_measures_live_styles() {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let html = format!(
        r#"<!doctype html><style>div {{ width: 71px }}</style>
        <div>Visible</div><script>
        const box = document.querySelector('div');
        window.beforeWidth = box.offsetWidth;
        box.style.width = '92px';
        window.afterWidth = box.getBoundingClientRect().width;
        </script><!--{}-->"#,
        " ".repeat(14 * 1024)
    );
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        for line in BufReader::new(&stream).lines() {
            if line.unwrap().is_empty() {
                break;
            }
        }
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}", html.len()).unwrap();
    });
    let mut engine = Engine::new();
    engine.set_viewport(200, 100, 1.);
    let mut paints = 0;
    assert_eq!(engine.load_page(&url, |_| paints += 1), 0);
    server.join().unwrap();
    assert_eq!(paints, 1);
    assert_eq!(
        engine.console_eval("window.beforeWidth + ',' + window.afterWidth"),
        "71,92"
    );
}

#[test]
#[cfg(test)]
fn single_chunk_preview_limits_work_without_consuming_the_tail() {
    let mut engine = Engine::new();
    engine.set_viewport(200, 100, 1.);
    let html=format!("<!doctype html><style>body{{background:red}}</style><body>First story{}<style>body{{background:blue}}</style><p>Last story</p>", " ".repeat(PREVIEW_PREFIX_BYTES));
    engine.navigation_css = Some(NavigationCss::default());
    assert!(engine
        .paint_html_prefix(
            b"<!doctype html><head><title>Head</title>",
            "https://example.test/",
            "text/html",
            PrefixCss::Cached,
            &mut |_| panic!("empty frame")
        )
        .is_none());
    assert!(engine.navigation_css.is_some());
    let mut painted = false;
    let (mut css, mut styles) = engine
        .paint_html_prefix(
            html.as_bytes(),
            "https://example.test/",
            "text/html",
            PrefixCss::Cached,
            &mut |frame| {
                assert_eq!(&frame.pixels[0..3], &[255, 0, 0]);
                painted = true;
            },
        )
        .unwrap();
    assert!(painted);
    let full = html::parse(&html);
    assert!(css.refresh(&full, "https://example.test/", &mut styles, &mut vec![]));
    assert_eq!(styles.len(), 2);
}

#[test]
fn media_preferences_propagate_to_css_and_match_media() {
    let mut engine = Engine::new();
    engine.set_viewport(800, 600, 1.0);
    engine.set_media_preferences(true, style::ContrastPreference::More, true);

    let html = r#"<!doctype html><html><head><style>
        #box { color: rgb(1, 2, 3); }
        @media (prefers-reduced-motion: reduce) and (prefers-contrast: more) and (forced-colors: active) {
            #box { opacity: 0.5; }
        }
    </style></head><body><div id="box">hi</div></body></html>"#;
    let mut path = std::env::temp_dir();
    path.push(format!("untitled_media_prefs_{}.html", std::process::id()));
    std::fs::write(&path, html).unwrap();
    assert_eq!(engine.load_url(&format!("file://{}", path.display())), 0);
    let _ = engine.render();

    assert_eq!(
        engine.console_eval("String(matchMedia('(prefers-reduced-motion: reduce)').matches)"),
        "true"
    );
    assert_eq!(
        engine.console_eval("String(matchMedia('(prefers-contrast: more)').matches)"),
        "true"
    );
    assert_eq!(
        engine.console_eval("String(matchMedia('(forced-colors: active)').matches)"),
        "true"
    );
    assert_eq!(
        engine.console_eval("getComputedStyle(document.getElementById('box')).opacity"),
        "0.5"
    );
    // Forced colors without an explicit contrast preference resolves to `prefers-contrast: custom`
    // identically across both CSS cascade and JS matchMedia.
    engine.set_media_preferences(false, style::ContrastPreference::NoPreference, true);
    let _ = engine.render();
    assert_eq!(
        engine.console_eval(
            "String(matchMedia('(forced-colors: active)').matches) + ',' + \
             String(matchMedia('(prefers-contrast: custom)').matches)"
        ),
        "true,true"
    );
    assert_eq!(
        style::effective_prefers_contrast(style::ContrastPreference::NoPreference, true),
        style::ContrastPreference::Custom
    );
    let _ = std::fs::remove_file(&path);
}

#[cfg(test)]
#[test]
fn forced_colors_env_matches_css_and_js_with_default_preferences() {
    // The environment override is read once per process. Isolate it from
    // other tests and leave the engine's own preferences at their defaults.
    if std::env::var_os("LUCID_FORCED_COLORS").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env("LUCID_FORCED_COLORS", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let mut engine = Engine::new();
    engine.set_viewport(240, 80, 1.0);
    let path = std::env::temp_dir().join(format!("forced_env_{}.html", std::process::id()));
    std::fs::write(
        &path,
        r#"<!doctype html><style>
        @media (forced-colors: active) and (prefers-contrast: custom) {
            #box { opacity: 0.5 }
        }
    </style><div id="box">test</div>"#,
    )
    .unwrap();
    assert_eq!(engine.load_url(&format!("file://{}", path.display())), 0);
    let _ = engine.render();
    assert_eq!(
        engine.console_eval("getComputedStyle(document.getElementById('box')).opacity"),
        "0.5"
    );
    assert_eq!(
        engine.console_eval(
            "String(matchMedia('(forced-colors: active)').matches && \
                             matchMedia('(prefers-contrast: custom)').matches)"
        ),
        "true"
    );
    let _ = std::fs::remove_file(path);
}

#[cfg(test)]
#[test]
fn alternating_engines_preserve_forced_colors_on_cached_paint() {
    let html = r#"<!doctype html><html><head><style>
        body {
            margin: 0;
            background-image: linear-gradient(rgb(200, 0, 0), rgb(200, 0, 0));
            color: rgb(0, 0, 200);
        }
        p { margin: 8px; font-size: 20px; }
    </style></head><body><p>Hello Backplate</p></body></html>"#;
    let mut path = std::env::temp_dir();
    path.push(format!("untitled_forced_alt_{}.html", std::process::id()));
    std::fs::write(&path, html).unwrap();
    let url = format!("file://{}", path.display());

    let mut engine_a = Engine::new();
    engine_a.set_viewport(240, 80, 1.0);
    assert_eq!(engine_a.load_url(&url), 0);
    let first_a = engine_a.render_owned();
    assert!(engine_a.layout_cache.is_some());

    let mut engine_b = Engine::new();
    engine_b.set_viewport(240, 80, 1.0);
    engine_b.set_media_preferences(false, style::ContrastPreference::NoPreference, true);
    assert_eq!(engine_b.load_url(&url), 0);
    let rendered_b = engine_b.render_owned();
    assert_ne!(
        first_a.pixels, rendered_b.pixels,
        "forced-colors must change painted output for this fixture"
    );

    // Repaint Engine A on a layout_cache hit on the same thread; Engine B's forced-colors must not
    // leak into Engine A's cached paint pass.
    assert!(engine_a.layout_cache.is_some());
    let second_a = engine_a.render_owned();
    assert_eq!(second_a.pixels, first_a.pixels);
    let _ = std::fs::remove_file(&path);
}

#[cfg(all(test, feature = "gpu-paint"))]
#[test]
fn desktop_page_paint_matches_headless_across_repaints() {
    let mut engine = Engine::new();
    assert!(engine.set_font_data(include_bytes!("../../desktop/assets/Inter-Regular.ttf").to_vec()));
    engine.set_viewport(317, 179, 1.);
    assert_eq!(engine.load_url("about:blank"), 0);
    engine.console_eval(r#"document.body.innerHTML = '<div style="background:rgb(12,34,56);width:240px;height:130px;overflow:hidden;border-radius:26px"><div style="background:rgba(255,0,0,0.5);height:90px;color:white">Page painting</div><svg width="120" height="40"><rect width="120" height="40" fill="blue"/></svg></div>'"#);
    let reference = engine.render_owned();
    assert!(!reference.accelerated());
    assert!(reference
        .pixels
        .as_chunks::<4>()
        .0
        .contains(&[12, 34, 56, 255]));
    engine.set_gpu_paint(true);
    let gpu = engine.render_owned();
    assert_eq!(gpu.accelerated(), paint::GpuPainter::shared().is_some());
    assert_eq!(gpu.pixels.len(), reference.pixels.len());
    assert!(gpu
        .pixels
        .iter()
        .zip(&reference.pixels)
        .all(|(&a, &b)| a.abs_diff(b) <= 2));
    engine.set_gpu_paint(false);
    assert_eq!(engine.render_reusing(gpu.pixels).pixels, reference.pixels);
}

#[cfg(test)]
fn enter_test_fullscreen(engine: &mut Engine) {
    let session = engine.session.as_ref().unwrap();
    let (_, doc, _) = session
        .repl_eval("document.getElementById('status').onclick = e => e.target.requestFullscreen()");
    let target = doc.find_fragment("status").unwrap();
    session.dispatch_event(target.0, "click", 0., 0.);
    assert_eq!(
        engine.console_eval("document.fullscreenElement === document.getElementById('status')"),
        "true"
    );
}

#[cfg(test)]
#[test]
fn fullscreen_ends_only_when_navigation_commits() {
    use std::sync::{Arc, Mutex};

    let path = std::env::temp_dir().join(format!("fullscreen-{}.html", std::process::id()));
    std::fs::write(
        &path,
        "<body><p id=status>ready</p><script>window.loaded = true</script>",
    )
    .unwrap();
    let url = format!("file://{}", path.display());
    let mut engine = Engine::new();
    let changes = Arc::new(Mutex::new(Vec::new()));
    let sent = Arc::clone(&changes);
    engine.set_fullscreen_handler(Some(Arc::new(move |active| {
        sent.lock().unwrap().push(active)
    })));
    engine.set_dialog_handler(Some(Arc::new(|_| crate::DialogAnswer {
        accept: false,
        text: String::new(),
    })));
    assert_eq!(engine.load_page(&url, |_| {}), 0);
    enter_test_fullscreen(&mut engine);
    engine.console_eval("onbeforeunload = () => 'stay'");
    assert!(!engine.fire_beforeunload(true));
    assert_eq!(
        engine.console_eval("document.fullscreenElement.id"),
        "status"
    );
    assert_eq!(*changes.lock().unwrap(), [true]);

    engine.console_eval("onbeforeunload = null");
    assert!(engine.fire_beforeunload(true));
    assert_eq!(*changes.lock().unwrap(), [true]);
    assert_eq!(engine.load_page(&url, |_| {}), 0);
    std::fs::remove_file(path).unwrap();
    assert_eq!(
        engine.console_eval("document.fullscreenElement === null"),
        "true"
    );
    assert_eq!(*changes.lock().unwrap(), [true, false]);
    engine.exit_fullscreen();
    assert_eq!(*changes.lock().unwrap(), [true, false]);
}

#[cfg(test)]
#[test]
fn attachment_download_preserves_active_document_and_js_session() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    // Isolate the process-wide proxy and disk cache from other tests.
    const CHILD: &str = "BROWSER_TEST_CACHED_ATTACHMENT";
    if std::env::var_os(CHILD).is_none() {
        let cache = std::env::temp_dir().join(format!("attachment-cache-{}", std::process::id()));
        std::fs::create_dir(&cache).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(CHILD, "1")
            .env("NET_CACHE_DIR", &cache)
            .status();
        std::fs::remove_dir_all(cache).unwrap();
        assert!(status.unwrap().success());
        return;
    }

    struct CaptureSink {
        buf: Arc<Mutex<Vec<u8>>>,
        done: Arc<Mutex<Option<Result<(), String>>>>,
    }
    impl net::DownloadSink for CaptureSink {
        fn write(&mut self, chunk: &[u8]) -> bool {
            self.buf.lock().unwrap().extend_from_slice(chunk);
            true
        }
        fn finish(self: Box<Self>, result: Result<(), String>) {
            *self.done.lock().unwrap() = Some(result);
        }
    }
    struct CaptureHandler {
        starts: AtomicUsize,
        buf: Arc<Mutex<Vec<u8>>>,
        done: Arc<Mutex<Option<Result<(), String>>>>,
    }
    impl net::DownloadHandler for CaptureHandler {
        fn start(&self, info: net::DownloadInfo) -> Option<Box<dyn net::DownloadSink>> {
            self.starts.fetch_add(1, Ordering::Relaxed);
            assert_eq!(info.suggested_name, "doc.html");
            Some(Box::new(CaptureSink {
                buf: Arc::clone(&self.buf),
                done: Arc::clone(&self.done),
            }))
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    // Loopback URLs are deliberately uncacheable. Use the local listener as
    // an HTTP proxy for a cache-eligible URL without relying on external DNS.
    net::set_proxy(Some(format!("http://{addr}")), Some("127.0.0.1".into())).unwrap();
    let file_url = "http://download.test/file";
    let server = std::thread::spawn(move || {
        let attachment = "Content-Disposition: attachment; filename=\"doc.html\"\r\n";
        let page = r#"<!doctype html><p id="status">init</p><script>window.__alive = 41; document.getElementById('status').textContent = 'ready';</script>"#;
        for (target, disposition, body) in [
            (file_url, attachment, "cached"),
            ("/page", "", page),
            (file_url, attachment, "live"),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
            let request = lines.next().unwrap();
            assert!(request.starts_with(&format!("GET {target} ")), "{request}");
            for line in lines.take_while(|line| !line.is_empty()) {
                assert!(!line.to_ascii_lowercase().starts_with("if-none-match:"));
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{disposition}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ).unwrap();
        }
    });

    assert_eq!(net::fetch(file_url).unwrap().body, b"cached");
    assert_eq!(
        net::cached_body_with_type(file_url),
        Some((b"cached".to_vec(), "text/html".into()))
    );
    let buf = Arc::new(Mutex::new(Vec::new()));
    let done = Arc::new(Mutex::new(None));
    let handler = Arc::new(CaptureHandler {
        starts: AtomicUsize::new(0),
        buf: Arc::clone(&buf),
        done: Arc::clone(&done),
    });
    let _dl_guard = net::with_thread_download_handler(Some(handler.clone()));
    // Ordinary subresource requests still use the cached body.
    assert_eq!(net::fetch(file_url).unwrap().body, b"cached");

    let mut engine = Engine::new();
    engine.set_viewport(320, 240, 1.0);
    let page_url = format!("http://{addr}/page");
    let changes = Arc::new(Mutex::new(Vec::new()));
    let sent = Arc::clone(&changes);
    engine.set_fullscreen_handler(Some(Arc::new(move |active| {
        sent.lock().unwrap().push(active)
    })));

    assert_eq!(engine.load_page(&page_url, |_| {}), 0);
    assert!(!engine.last_navigation_was_download());
    assert_eq!(engine.current_url(), Some(page_url.as_str()));
    assert_eq!(
        engine.console_eval("window.__alive += 1; window.__alive + ':' + document.getElementById('status').textContent"),
        "42:ready"
    );

    enter_test_fullscreen(&mut engine);
    assert_eq!(engine.load_page(file_url, |_| {}), 0);
    assert!(engine.last_navigation_was_download());
    assert_eq!(
        engine.console_eval("document.fullscreenElement.id"),
        "status"
    );
    assert_eq!(*changes.lock().unwrap(), [true]);
    assert_eq!(handler.starts.load(Ordering::Relaxed), 1);
    assert_eq!(buf.lock().unwrap().as_slice(), b"live");
    let log = net::network_log();
    let handoff = log
        .iter()
        .find(|entry| entry.url == file_url && entry.error == Some(net::DOWNLOAD_HANDOFF_CATEGORY))
        .unwrap();
    assert_eq!(handoff.size, 0, "no body bytes sent to the document parser");
    assert_eq!(done.lock().unwrap().as_ref(), Some(&Ok(())));
    assert_eq!(engine.current_url(), Some(page_url.as_str()));
    assert_eq!(
        engine.console_eval("window.__alive += 1; window.__alive + ':' + document.getElementById('status').textContent"),
        "43:ready"
    );

    server.join().unwrap();
}
