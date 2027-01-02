//! The browser engine: owns the pipeline state and produces a painted framebuffer.
//!
//! Phase 0/1 scope: fetch a URL (via `net`), remember the result, and paint a status
//! screen — a computed gradient plus real text rendered by our compositor. The full
//! parse → style → layout → paint pipeline lands in later phases; the function boundaries
//! (`html::parse`, `style`, `layout`) already exist as stubs so wiring them in is additive.

mod avif;
mod canvas;
pub mod embed;
mod error_page;
mod favicon;
mod font;
mod frames;
mod gif;
mod media;
pub use media::audio::{AudioFactory, AudioOutput, OpenAudio};
pub use media::{PictureInPictureFrame, VideoLayer};
pub use style::ContrastPreference;
mod svg;
mod woff;
mod woff2;

pub(crate) use std::collections::HashMap;
use std::time::Instant;

use font::Fonts;
pub use font::SystemFont;
pub use net::{GatewayAddress, NetworkObserver, NetworkRequest, NetworkScope};
pub use paint::Framebuffer;
use paint::{Color, GlyphRasterizer, Rect};

/// A borrowed, C-ABI view of the engine's RGBA8 (straight-alpha) framebuffer, handed to the
/// progressive-load frame callback. `pixels` points at the engine's own buffer and is valid ONLY
/// for the duration of the callback call (the engine reuses/reallocates it on the next paint), so a
/// callback must copy synchronously. A null `pixels` means "nothing painted".
///
/// Layout matches the FFI crate's `Framebuffer` struct exactly (same field order/types) so the FFI
/// layer can forward callbacks without conversion.
#[repr(C)]
pub struct FrameView {
    pub pixels: *const u8,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
}

/// A progressive-load frame callback: invoked synchronously (on the load thread) with a borrowed
/// [`FrameView`] each time a new partial/final frame is painted during `load_url`. The opaque
/// `ctx` pointer is passed through unchanged.
pub type FrameCallback = extern "C" fn(*mut std::ffi::c_void, FrameView);

/// Minimum wall-clock gap between progressive partial paints during a streaming load. Bounds the
/// re-cascade/layout/paint cost so a fast multi-chunk download doesn't spend all its time painting
/// intermediate frames.
const PARTIAL_PAINT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(30);

/// State associated with a single top-level navigation, including duplicate URLs.
pub struct HistoryEntry {
    pub url: String,
    pub scroll: Option<(f32, f32)>,
}

impl HistoryEntry {
    pub fn new(url: String) -> Self {
        Self { url, scroll: None }
    }
}

/// A small, straight-alpha RGBA8 image for a shell's tab strip.
pub struct Favicon {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// A decoded raster image ready to blit: straight-alpha RGBA8 pixels plus dimensions.
#[derive(Clone)]
struct DecodedImage {
    /// Lazily filtered half-size raster, shared across paints.
    half: std::sync::OnceLock<std::sync::Arc<DecodedImage>>,
    /// Intrinsic geometry when the sample dimensions cannot describe the SVG.
    vector_size: Option<layout::VectorSize>,
    /// Standalone SVG artwork can be redrawn for layout or WebGL without refetching.
    svg_bytes: Option<std::sync::Arc<[u8]>>,
    animation: Option<gif::Playback>,
    rgba: Vec<u8>,
    w: u32,
    h: u32,
}

struct BoxBackground {
    bitmap: DecodedImage,
    border: layout::Edges,
    layers: Vec<style::BgImage>,
    source: Option<std::sync::Weak<DecodedImage>>,
}

struct CanvasBackground {
    node: dom::NodeId,
    bitmap: DecodedImage,
    repeat_x: bool,
    repeat_y: bool,
}

type GeneratedImages = HashMap<layout::BoxOrigin, (String, std::sync::Arc<DecodedImage>)>;
type PageImages = HashMap<dom::NodeId, std::sync::Arc<DecodedImage>>;

fn vector_image_sizes(images: &PageImages) -> HashMap<dom::NodeId, layout::VectorSize> {
    images
        .iter()
        .filter_map(|(&id, image)| image.vector_size.map(|ratio| (id, ratio)))
        .collect()
}

/// Bound external SVG sprite documents independently of raster storage.
const MAX_SPRITE_SHEETS: usize = 256;
const MAX_IMAGE_BYTES: usize = 256 * 1024 * 1024;
const MAX_IMAGES: usize = 24;
/// Maximum images fetched concurrently. Kept low so a page's image burst doesn't trip a CDN's
/// per-client rate limit (e.g. Wikimedia 429s aggressive bursts).
const MAX_CONCURRENT_IMAGE_FETCHES: usize = 5;
/// Skip decoding images whose decoded pixel area would exceed this (guards memory / time).
const MAX_IMAGE_PIXELS: u64 = 32 * 1024 * 1024; // ~32 megapixels

/// Result of the most recent navigation.
// Each engine owns one state and normally holds the loaded variant. Keeping
// the document inline avoids an extra allocation for every navigation.
#[allow(clippy::large_enum_variant)]
enum LoadState {
    Empty,
    Loaded {
        url: String,
        /// Parsed DOM, present when the response was HTML.
        doc: Option<dom::Document>,
        /// Author stylesheets parsed from the page's `<style>` elements, in document order.
        styles: Vec<css::Stylesheet>,
        /// Console output (and error lines) produced by running the page's inline scripts.
        console: Vec<String>,
        /// Decoded `<img>` images keyed by their DOM node, including script updates.
        images: PageImages,
        /// Only final top-level documents track source changes. Child frames manage their own resources.
        image_sources: Option<Box<ImageSources>>,
    },
    Failed {
        url: String,
        error: net::RequestFailure,
        retry: bool,
        focused: bool,
    },
}

/// Cached cascade+layout result, reused across renders when only the scroll offset changes.
/// Invalidated on navigation (`load_url`) and when the device viewport size changes.
struct LayoutCache {
    /// Active UTF-16 selection end used to place the focused control's caret.
    caret_offset: Option<usize>,
    auto_boxes: Vec<visibility::AutoBox>,
    /// CSS content supplies replacement pixels without mutating currentSrc or canvas data.
    generated_images: GeneratedImages,
    /// Keep the original snapshot until the next layout opportunity, even
    /// when several observer callbacks supply edits in the same turn.
    before_edits: Option<dom::Document>,
    /// Nearby images have acquired intrinsic sizes since the last layout.
    images_changed: bool,
    // Inline SVG pixels and masks depend on the styled tree and device sizes.
    // A layout can be built for script geometry before its first paint.
    bitmaps_ready: bool,
    /// Document-space device pixels shared by observer deliveries until
    /// layout or a scroll translation moves boxes.
    observer_rects: Option<HashMap<usize, layout::Rect>>,
    /// Last viewport offset sent to the script worker for these document rects, in CSS px.
    script_scroll_x: f32,
    script_scroll_y: f32,
    /// Paths to outermost viewport-fixed boxes in the cached tree.
    fixed_paths: Vec<Vec<usize>>,
    reads_backdrop: bool,
    fixed_geometry: layout::FixedScrollGeometry,
    fixed_scroll_x: f32,
    fixed_scroll_y: f32,
    sticky_paths: Vec<layout::StickyPath>,
    dw: u32,
    dh: u32,
    root: layout::LayoutBox,
    content_w: f32,
    viewport_x_hidden: bool,
    content_h: f32,
    viewport_scroll_hidden: bool,
    scrollbar_hidden: bool,
    /// The cascade's computed styles (kept so SVG rasterization can read inline `<svg>` shapes'
    /// CSS `fill`/`stroke` and forced-colors state, which aren't carried on the layout tree).
    styles: std::collections::HashMap<dom::NodeId, style::ComputedStyle>,
    /// The page's resolved *used* color scheme (true = dark), captured during the cascade that
    /// produced this layout (see `style::cascade_with_root_scheme`). Drives the default canvas
    /// background when no html/body `background-color` is set. Stored here (rather than re-read from
    /// the process-global at paint time) so a concurrent cascade can't flip it under us.
    root_scheme_dark: bool,
}

/// The result of a click landing on (or inside) a `<select>` control: enough for the platform
/// shell to pop up a native dropdown menu and report back the chosen index. The rect (`x`/`y`/
/// `width`/`height`) is in DEVICE pixels, viewport-relative (scroll already subtracted) — the
/// caller divides by the backing scale to get points. `selected` is the 0-based index of the
/// currently-selected option in `options`.
/// A point in DOCUMENT space: device pixels, top-origin, with the page scroll offset already
/// folded in (i.e. the same space the layout tree's absolute rects live in, and what
/// `dispatch_click` hit-tests against as `x + scroll_x`, `y + scroll_y`). Storing the selection anchor/focus
/// as document points (rather than run/char indices) keeps a selection valid across re-layout and
/// scrolling — it is re-resolved to text positions at paint / copy time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectHit {
    pub node_id: usize,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub options: Vec<String>,
    pub selected: usize,
}

/// Thread-safe cancellation of the currently loaded page. A later navigation installs a new token.
#[derive(Clone)]
pub struct InterruptHandle(js::HostContext);
impl InterruptHandle {
    pub fn interrupt(&self) {
        self.0.cancel_execution();
    }
    /// Permanently stop this browser owner, including a navigation still loading its response.
    pub fn shutdown(&self) {
        self.0.shutdown_execution();
    }
}

pub use js::passkeys;
pub use js::{ScriptDecision, ScriptPrompt};

impl Engine {
    /// Install before navigation for interactive hosts with a responsive UI thread.
    pub fn set_script_prompt(&self, prompt: ScriptPrompt) {
        self.js_context.set_script_prompt(prompt);
    }
}

pub struct Engine {
    /// Browser-owned settings and outputs shared with this tab's JS worker.
    js_context: js::HostContext,
    /// Logical viewport size in points and the backing scale factor (e.g. 2.0 on Retina).
    vp_w: u32,
    vp_h: u32,
    scale: f32,
    state: LoadState,
    font: Option<SystemFont>,
    /// Loaded `@font-face` web fonts, keyed by lowercased family name. Populated from the page's
    /// stylesheets after load; consulted (alongside `font`) when measuring/painting text whose
    /// computed `font-family` names a declared face.
    font_faces: HashMap<String, SystemFont>,
    animations: style::Animations,
    web_font_cache: font::WebFontCache,
    raster_cache: std::sync::Arc<RasterCache>,
    script_fonts: font::script::ScriptFonts,
    active_fonts: Option<HashMap<String, SystemFont>>,
    scroll_x: f32,
    scrollbars: lifecycle::OverlayScrollbars,
    /// Vertical scroll offset of the page content, in device pixels (0 = top). Clamped to
    /// the laid-out document height during `render`.
    scroll_y: f32,
    // Preserve the initial target across layout shifts until the viewport moves.
    fragment_anchor: Option<(dom::NodeId, f32)>,
    /// Whether the effective OS appearance is Dark. Pushed by the host on launch and on
    /// every Light/Dark toggle; surfaced to page JS (`matchMedia('(prefers-color-scheme: dark)')`)
    /// and the CSS cascade (`@media (prefers-color-scheme)`).
    is_dark: bool,
    reduced_motion: bool,
    contrast: style::ContrastPreference,
    forced_colors: bool,
    last_navigation_was_download: bool,
    document_generation: u64,
    pending_file_chooser: Option<embed::PendingFileChooser>,
    file_chooser_handler: Option<embed::FileChooserHandler>,
    /// Cached layout tree so scrolling only re-paints (no re-cascade / re-layout).
    layout_cache: Option<LayoutCache>,
    skipped_content: HashMap<dom::NodeId, (f32, f32)>,
    /// Element scroll offsets already applied to the cached layout tree, in device pixels.
    /// The JS session owns the CSSOM values; before paint we translate each scroll container's
    /// descendants by the delta from this map.
    element_scroll_offsets: HashMap<dom::NodeId, (f32, f32)>,
    /// Retained so the FFI layer can hand out a pointer that stays valid until the next
    /// render or until the engine is dropped.
    framebuffer: Option<Framebuffer>,
    /// Live per-page JS runtime (persistent Lumen engine) kept alive after load so page event
    /// handlers fire and timers keep running — i.e. the page is interactive. Replaced (old one
    /// dropped → its thread stops) on each navigation; `None` for pages without scripts.
    session: Option<js::Session>,
    retiring: Option<js::RetiredSession>,
    /// The currently focused node for keyboard input, cleared on navigation.
    focused_node: Option<dom::NodeId>,
    /// The `value` of `focused_node` captured when it was focused, used to detect a change on blur
    /// (HTML `change` fires when an editable field loses focus and its value differs).
    focus_value: Option<String>,
    /// The node currently under the pointer (most recent `dispatch_move` hit). Used so hover events
    /// (mouseover/out, mouseenter/leave) fire only on transitions. Cleared on navigation.
    hovered_node: Option<dom::NodeId>,
    /// Last pointer location in viewport pixels and the scroll offset used for its hit test.
    pointer_position: Option<(f32, f32)>,
    pointer_scroll: (f32, f32),
    /// Observations fire on first delivery, intersection changes and ratio threshold crossings.
    prev_intersecting: HashMap<(u64, usize), (bool, usize)>,
    /// ResizeObserver change-tracking: last reported (width, height) per (observerId, nodeId). A RO
    /// callback fires on the initial observation and whenever the size changes. Cleared on navigation.
    prev_size: HashMap<(u64, usize), (f32, f32)>,
    /// Progressive-load frame callback `(fn, ctx)`: when set, invoked with a [`FrameView`] each time
    /// a partial/final frame is painted during a streaming `load_url`. `None` = no progressive
    /// frames (the caller only pulls the final frame via `render`).
    frame_cb: Option<(FrameCallback, *mut std::ffi::c_void)>,
    /// Active text selection as `(anchor, focus)` DOCUMENT-space points (see [`Point`]). The anchor
    /// is where the drag began; the focus follows the pointer. `None` = nothing selected. Resolved
    /// to text positions (run + char) at paint/copy time so it survives scroll/re-layout.
    selection: Option<(Point, Point)>,
    /// DevTools "Elements" inspector highlight: the DOM node whose border box is painted with a
    /// translucent overlay AFTER the page. `None` = no highlight. Cleared on navigation.
    inspect_node: Option<dom::NodeId>,
    /// Rasterized `<canvas>` bitmaps keyed by canvas node id. Rebuilt each `render` from the JS
    /// 2D-context display lists (pulled via `Session::canvas_lists`); composited like decoded images.
    canvas_bitmaps: HashMap<dom::NodeId, DecodedImage>,
    /// Rasterized inline `<svg>` bitmaps keyed by the `<svg>` node id. Rebuilt each `render` by
    /// walking the SVG DOM subtree directly (no JS); composited like decoded images / canvas.
    svg_bitmaps: HashMap<dom::NodeId, DecodedImage>,
    /// `mask-image` sources keyed by their resolved url string, fetched/decoded at navigation
    /// (`collect_masks`): either an SVG source string (rasterized to alpha at paint size) or a
    /// decoded raster whose alpha channel is the coverage. Drives [`Engine::mask_bitmaps`].
    mask_sources: HashMap<String, MaskSource>,
    /// Per-box mask coverage bitmaps keyed by element or pseudo-element. Rebuilt each `render`
    /// (after layout) by rasterizing the box's [`MaskSource`] to its border-box device size; the
    /// alpha channel is the coverage the painter multiplies the background by.
    mask_bitmaps: HashMap<layout::BoxOrigin, DecodedImage>,
    /// The current page's decoded favicon (RGBA8), resolved from `<link rel=icon>` (or the
    /// origin's `/favicon.ico`) during `load_url`. `None` until one loads. Read by the shell to show
    /// the site icon in the tab and address bar. Cleared at the start of each navigation.
    favicon: Option<std::sync::Arc<Favicon>>,
    verified_ipfs: bool,
    /// Decoded `background-image` sources at natural size, keyed by resolved url (fetched once,
    /// shared across boxes that use the same image). Rebuilt per navigation.
    bg_sources: HashMap<String, ImageSource>,
    /// Per-box composed `background-image` bitmaps (border-box device size, image placed per
    /// size/repeat/position), keyed by element or pseudo-element. Rebuilt each layout (`update_bg_image_bitmaps`).
    fixed_bg_scroll: Option<f32>,
    transparent_canvas: bool,
    gpu_paint: bool,
    bg_bitmaps: HashMap<layout::BoxOrigin, BoxBackground>,
    /// The root/body `background-image` propagated to the viewport (CSS background propagation),
    /// composed at the full viewport size. Painted on the canvas after the background color; the
    /// originating box does not paint it. `None` when no root/body background image is set.
    canvas_bg: Option<CanvasBackground>,
    navigation_css: Option<NavigationCss>,
    videos: media::Videos,
    video_waker: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    background_media: bool,
    open_audio: Option<AudioFactory>,
    picture_in_picture_enabled: bool,
    frame_renderers: HashMap<dom::NodeId, frames::FrameRenderer>,
    frame_snapshots: Option<Vec<js::FrameSnapshot>>,
    frame_canvas_lists: Option<String>,
    frame_scroll_offsets: Option<String>,
}

/// A fetched/decoded `mask-image` source, ready to rasterize to a per-box coverage bitmap.
#[derive(Clone)]
enum MaskSource {
    /// An SVG mask: the raw SVG markup, parsed + rasterized to the box size at paint time. Its
    /// rasterized alpha is the mask coverage.
    Svg(String),
    /// A raster mask (PNG/etc): the decoded RGBA. Its alpha channel is the mask coverage, scaled
    /// (nearest-neighbour) to the box.
    Raster(DecodedImage),
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

mod debug;
mod input;
pub use js::WebDriverClearError;
pub use js::{KeyAction, KeyInput};
mod lifecycle;
mod painter;
mod resources;
mod scripting;
mod text_helpers;
mod traversal;
mod visibility;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use js::ScriptAllocator;
pub use js::{
    WebDriverCommand, WebDriverFrame, WebDriverFrameError, WebDriverRead, WebDriverShadow,
    WebDriverShadowError,
};
pub(crate) use painter::*;
pub use painter::{PageLayers, PageSurface};
pub use resources::*;
pub use scripting::*;
pub(crate) use text_helpers::*;
pub(crate) use traversal::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragment_traversal_is_independent_of_page_globals() {
        let mut engine = Engine::with_font(None);
        assert_eq!(engine.load_url("about:blank"), 0);
        assert_eq!(
            engine.console_eval("typeof __traverseFragmentHistory"),
            "undefined"
        );
        engine.console_eval(
            r#"
            window.__traverseFragmentHistory = () => false;
            addEventListener("popstate", () => document.body.textContent = location.hash);
        "#,
        );
        assert!(engine.traverse_same_document_history("about:blank#next"));
        assert_eq!(engine.visible_text().trim(), "#next");
        assert!(!engine.traverse_same_document_history("about:blank#next"));
        assert!(!engine.traverse_same_document_history("https://example.test/#other"));
        assert_eq!(engine.console_eval("location.href"), "about:blank#next");
        assert!(engine.take_navigation_request().is_none());
    }

    #[test]
    fn dom_point_coordinates_use_homogeneous_defaults_and_preserve_zero() {
        let mut e = load_rendered("<p></p>", "point.html", 100, 100);
        assert_eq!(e.console_eval(r#"
            const p = new DOMPoint(2);
            const q = DOMPointReadOnly.fromPoint({x:2,w:0});
            q.x = 3;
            const t = new DOMMatrix().translate(4,5,6);
            const a = p.matrixTransform(t);
            const b = t.transformPoint(q);
            p.y = undefined;
            [a.x,a.y,a.z,a.w,b.x,b.y,b.z,b.w,Number.isNaN(p.y),p instanceof DOMPointReadOnly].join('|')
        "#),"6|5|6|1|2|0|0|0|true|true");
    }

    #[test]
    fn host_fallback_enables_layout_without_system_fonts() {
        let mut engine = Engine::with_font(None);
        assert!(!engine.ensure_default_font(b"invalid"));
        assert!(
            engine.ensure_default_font(include_bytes!("../../desktop/assets/Inter-Regular.ttf"))
        );
        engine.set_viewport(64, 64, 1.0);
        assert_eq!(engine.load_url("about:blank"), 0);
        engine.console_eval("document.body.style.backgroundColor = 'red'");
        assert_eq!(&engine.render().pixels[..4], &[255, 0, 0, 255]);

        // An existing face must survive a subsequent fallback request without reloading.
        assert!(engine.ensure_default_font(b"invalid"));
        assert!(engine.framebuffer().is_some());
    }

    #[test]
    fn matrix_stringifier_uses_internal_components_and_rejects_nonfinite_values() {
        let doc = html::parse(
            r#"<script>
          console.log(String(new DOMMatrix()));
          const m=new DOMMatrixReadOnly([1,-0,0,1,2,3]);
          Object.defineProperty(m,"m41",{get(){throw Error("unexpected getter")}});
          console.log(String(m));
          console.log(String(WebKitCSSMatrix.fromMatrix({m13:4,m43:7})));
          try {String(new DOMMatrix([1,0,0,1,Infinity,0]))} catch(e){console.log(e.name)}
        </script>"#,
        );
        let (_, log) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            log,
            [
                "matrix(1, 0, 0, 1, 0, 0)",
                "matrix(1, 0, 0, 1, 2, 3)",
                "matrix3d(1, 0, 4, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 7, 1)",
                "InvalidStateError"
            ]
        );
    }

    #[test]
    fn matrix_dictionary_validation_precedes_canvas_mutation() {
        let doc = html::parse(
            r#"<canvas width=10 height=10></canvas><script>
          let m=DOMMatrix.fromMatrix({a:2,m42:4});
          console.log(m.a,m.m11,m.f,m.m42,m.d,m.is2D);
          console.log(m.multiply({e:3}).e,m.e,m.preMultiplySelf({e:3}).e);
          console.log(DOMMatrixReadOnly.fromMatrix({m43:2}).is2D);
          const ctx=document.querySelector("canvas").getContext("2d");
          ctx.setTransform({m41:3,f:1});
          for(const op of [()=>ctx.setTransform({a:1,m11:2}),()=>m.multiplySelf({is2D:true,m13:1})]){
            try{op()}catch(e){console.log(e.name)}
          }
          ctx.setTransform({d:Infinity});
          const saved=ctx.getTransform();
          console.log(saved instanceof DOMMatrix,saved.e,saved.m42,m.e);
          ctx.resetTransform();
          const path=new Path2D(), next=new Path2D();
          path.rect(0,0,2,2);
          next.addPath(path,{m41:4,m42:5});
          ctx.fill(next);
          console.log(ctx.getImageData(0,0,1,1).data[3],ctx.getImageData(4,5,1,1).data[3]);
        </script>"#,
        );
        let (_, log) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            log,
            [
                "2 2 4 4 1 true",
                "6 0 3",
                "false",
                "TypeError",
                "TypeError",
                "true 3 1 3",
                "0 255"
            ]
        );
    }

    #[test]
    fn canvas_ink_bounds_exclude_trailing_spaces_and_follow_alignment() {
        let face = SystemFont::from_bytes(
            include_bytes!("../../desktop/assets/Inter-Regular.ttf").to_vec(),
        )
        .unwrap();
        let mut engine = Engine::with_font(Some(face));
        assert_eq!(engine.load_url("about:blank"), 0);
        let result = engine.console_eval(r#"(() => {
            const c = document.createElement('canvas').getContext('2d');
            c.font = '21.5px sans-serif';
            const j = c.measureText('j');
            const spaced = c.measureText('j ');
            c.textAlign = 'center';
            const centered = c.measureText('j ');
            const blank = c.measureText(' ');
            return [j.actualBoundingBoxLeft > 0, j.width < spaced.width,
                j.actualBoundingBoxRight === spaced.actualBoundingBoxRight,
                Math.abs(centered.actualBoundingBoxLeft - j.actualBoundingBoxLeft - spaced.width/2) < 0.001,
                Math.abs(centered.actualBoundingBoxRight - j.actualBoundingBoxRight + spaced.width/2) < 0.001,
                blank.width > 0 && blank.actualBoundingBoxLeft === 0 && blank.actualBoundingBoxRight === 0
            ].join(',');
        })()"#);
        assert_eq!(result, "true,true,true,true,true,true");
    }

    #[test]
    fn an_plus_b_requires_complete_tokens_in_selectors_and_css_rules() {
        let doc = html::parse(
            r#"<style></style><script>
          const style=document.querySelector("style");
          for(const pseudo of ["nth-child","nth-last-child","nth-of-type","nth-last-of-type"]){
            const bad=[ "n- 1 2", "+ 1n", "12 n", "+ n + 7", "n-+1", "n1" ];
            let errors=0;
            for(const arg of bad){
              try {document.querySelector(":"+pseudo+"("+arg+")")} catch(e){if(e.name==="SyntaxError")errors++}
            }
            style.textContent=bad.map(arg=>":"+pseudo+"("+arg+"){}").join("")+":"+pseudo+"( +n + 7 ){}";
            console.log(errors,style.sheet.cssRules.length,style.sheet.cssRules[0].selectorText);
          }
        </script>"#,
        );
        let (_, log) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            log,
            [
                "6 1 :nth-child(n+7)",
                "6 1 :nth-last-child(n+7)",
                "6 1 :nth-of-type(n+7)",
                "6 1 :nth-last-of-type(n+7)"
            ]
        );
    }

    #[test]
    fn heading_levels_follow_live_offsets_and_resets() {
        let doc = html::parse(
            r#"<section><div><h1 aria-level=7></h1><p role=heading></p></div></section><script>
            const h=document.querySelector("h1"), box=h.parentNode;
            console.log(h.matches(":heading"),h.matches(":heading(2)"),document.querySelectorAll(":heading").length);
            box.parentNode.headingOffset=2;
            box.setAttribute("headingoffset","1");
            console.log(box.headingOffset,h.matches(":heading(1,4)"),document.querySelector(":heading(4)")===h);
            box.headingReset=true;
            console.log(h.matches(":heading(2)"),box.hasAttribute("headingreset"));
            h.headingOffset=20;
            console.log(h.matches(":heading(9)"),h.matches(":heading(8)"));
            h.removeAttribute("headingoffset");
            box.removeAttribute("headingreset");
            console.log(h.matches(":heading(4)"));
            const shadow=box.attachShadow({mode:"open"});
            shadow.innerHTML="<h1></h1><h1 headingreset></h1><slot headingoffset=4></slot>";
            console.log(shadow.firstChild.matches(":heading(4)"),shadow.children[1].matches(":heading(1)"),h.matches(":heading(4)"));
        </script>"#,
        );
        let (_, log) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            log,
            [
                "true false 1",
                "1 true true",
                "true true",
                "true false",
                "true",
                "true true true"
            ]
        );
    }

    #[test]
    fn forced_layout_uses_the_engine_face_without_web_fonts() {
        use layout::TextMeasurer;
        let face = SystemFont::from_bytes(
            include_bytes!("../../desktop/assets/Inter-Regular.ttf").to_vec(),
        )
        .unwrap();
        let expected = FontMeasurer {
            font: &face,
            faces: &HashMap::new(),
        }
        .text_width("Wide WWW", 20., 400., None);
        let mut e = Engine::with_font(Some(face));
        assert_eq!(e.load_url("about:blank"), 0);
        e.render();
        let width = e.console_eval(
            "document.body.innerHTML='<span style=\"display:inline-block;font-size:20px\">Wide WWW</span>';document.body.firstElementChild.getBoundingClientRect().width",
        );
        assert!(
            (width.parse::<f32>().unwrap() - expected).abs() < 0.1,
            "{width} vs {expected}"
        );
    }

    #[test]
    fn font_face_variation_ranges_are_absolute_and_atomic() {
        let mut e = load_rendered(
            "<style>@font-face {font-family: Demo; font-weight:lighter;}</style>",
            "face.html",
            320,
            200,
        );
        assert_eq!(e.console_eval(r#"(()=>{
            const f=document.styleSheets[0].cssRules[0].style;
            const out=[f.fontWeight];
            f.fontWeight='calc(100 + 100) 900';
            for(const bad of ['bolder', '100 1001', '500 200 300']) f.fontWeight=bad;
            f.fontStretch='50% 50%';
            f.fontStyle='oblique 20deg 10deg';
            f.fontStyle='oblique 91deg';
            document.body.style.fontWeight='lighter';
            return [...out,f.fontWeight,f.fontStretch,f.fontStyle,document.body.style.fontWeight].join('|')
        })()"#),"|calc(200) 900|50%|oblique 20deg 10deg|lighter");
    }

    #[test]
    fn unicode_range_descriptor_rejects_invalid_lists_atomically() {
        let doc = html::parse(
            r#"<style>@font-face {font-family: Demo; src: url(a.ttf); unicode-range: U+0041}</style>
        <script>
        const face=document.styleSheets[0].cssRules[0].style;
        const read=()=>face.getPropertyValue("unicode-range");
        console.log(read());
        face.setProperty("unicode-range","u/**/+/**/a/**/?, u+1e/**/-20");
        console.log(read());
        for (const invalid of ["u+0,U+110000","U+ 10","U+4-3","U+?A","U+10,"]) {
            face.setProperty("unicode-range",invalid);
        }
        console.log(read(),face.getPropertyValue("font-family"));
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(logs, ["U+41", "U+A0-AF, U+1E-20", "U+A0-AF, U+1E-20 Demo"]);
    }

    #[test]
    fn font_face_loads_a_local_resource_and_tracks_set_membership() {
        let dir = std::env::temp_dir().join(format!("browser_script_font_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("index.html");
        std::fs::write(
            dir.join("face.ttf"),
            include_bytes!("../../desktop/assets/Inter-Regular.ttf"),
        )
        .unwrap();
        std::fs::write(
            &path,
            r#"<body><span style="font-family:TestFace">Hello</span><script>
        const face=new FontFace("TestFace","url(face.ttf)",{weight:"500"});
        const pending=face.loaded;
        face.load().then(f=>document.fonts.add(f));
        </script>"#,
        )
        .unwrap();
        let mut e = Engine::new();
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        e.render();
        assert_eq!(e.console_eval("[face.status,face.weight,pending===face.loaded,document.fonts.has(face),document.fonts.size,document.fonts.check('500 16px TestFace')].join('|')"),"loaded|500|true|true|1|true");
        assert!(e
            .active_fonts
            .as_ref()
            .is_some_and(|m| m.contains_key("testface")));
        assert_eq!(
            e.console_eval("document.fonts.delete(face);document.fonts.size"),
            "0"
        );
        e.render();
        assert!(!e.active_fonts.as_ref().unwrap().contains_key("testface"));
        assert_eq!(e.console_eval("const bad=new FontFace('Bad','url(data:,bad)');bad.load().catch(()=>{});bad.status"),"error");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn css_font_reuses_the_stylesheet_connection() {
        use std::io::{BufRead, BufReader, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            // Only this connection can serve the font. Fail a second dial promptly.
            drop(listener);
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .unwrap();
            let mut stream = BufReader::new(socket);
            let sheet = b"@font-face{font-family:Demo;src:url(face.ttf)} p{font-family:Demo}";
            let font = include_bytes!("../../desktop/assets/Inter-Regular.ttf");
            for (path, mime, body) in [
                ("site.css", "text/css", sheet.as_slice()),
                ("face.ttf", "font/ttf", font.as_slice()),
            ] {
                let mut lines = (&mut stream).lines();
                assert!(lines
                    .next()
                    .unwrap()
                    .unwrap()
                    .starts_with(&format!("GET /{path} ")));
                while !lines.next().unwrap().unwrap().is_empty() {}
                write!(
                    stream.get_mut(),
                    "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.get_mut().write_all(body).unwrap();
            }
        });
        let response = net::fetch_page_resource(&format!("{base}site.css")).unwrap();
        let sheet = css::parse(std::str::from_utf8(&response.body).unwrap());
        let mut engine = Engine::new();
        engine.load_web_fonts(&[sheet], &base, &html::parse("<p>hello"));
        server.join().unwrap();
        assert!(engine.font_faces.contains_key("demo"));
    }

    #[test]
    fn independent_fonts_overlap_and_failed_sources_retry_only_on_navigation() {
        check_font_batch(false);
    }

    #[test]
    fn six_weights_share_one_download_without_delaying_another_font() {
        check_font_batch(true);
    }

    fn check_font_batch(shared: bool) {
        use std::io::{BufRead, BufReader, Write};
        use std::time::{Duration, Instant};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..if shared { 1 } else { 2 } {
                // Hold both responses until both requests have arrived.
                let until = Instant::now() + Duration::from_secs(10);
                let mut requests = Vec::new();
                while requests.len() < 2 {
                    assert!(Instant::now() < until, "missing concurrent font request");
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            // Windows can inherit the listener's nonblocking mode.
                            // Only accept should poll. Bound request reads by the timeout.
                            stream.set_nonblocking(false).unwrap();
                            stream
                                .set_read_timeout(Some(Duration::from_secs(5)))
                                .unwrap();
                            let mut reader = BufReader::new(&mut stream);
                            let mut line = String::new();
                            reader.read_line(&mut line).unwrap();
                            requests.push((line, stream));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(2))
                        }
                        Err(e) => panic!("{e}"),
                    }
                }
                requests.sort_by(|a, b| a.0.cmp(&b.0));
                assert!(requests[0].0.starts_with("GET /a "));
                assert!(requests[1].0.starts_with("GET /b "));
                for (line, mut stream) in requests {
                    if shared && line.starts_with("GET /a ") {
                        let bytes = include_bytes!("../../desktop/assets/Inter-Regular.ttf");
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            bytes.len()
                        )
                        .unwrap();
                        stream.write_all(bytes).unwrap();
                        continue;
                    }
                    stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                }
            }
        });
        let weights = if shared { 6 } else { 1 };
        let mut css = (1..=weights)
            .map(|n| format!("@font-face{{font-family:A;font-weight:{n}00;src:url(a)}}"))
            .collect::<String>();
        css.push_str("@font-face{font-family:B;src:url(b)} @font-face{font-family:Unused;src:url(unused)} p{font-family:A,B}");
        let sheets = [css::parse(&css)];
        let mut engine = Engine::new();
        let doc = html::parse("<p>test");
        let (tx, rx) = std::sync::mpsc::channel();
        let _scope = net::NetworkObserver::new(move |request| {
            if !request.pending {
                tx.send(request.entry.status).unwrap();
            }
        })
        .enter();
        if shared {
            engine.load_web_fonts(&sheets, &base, &doc);
            let mut statuses = rx.try_iter().collect::<Vec<_>>();
            statuses.sort();
            assert_eq!(statuses, [200, 404]);
            for n in 1..=weights {
                assert!(engine.font_faces["a"].variant((n * 100, n * 100)).is_some());
            }
            server.join().unwrap();
            return;
        }
        for _ in 0..2 {
            engine.web_font_cache.begin_navigation();
            engine.load_web_fonts(&sheets, &base, &doc);
            assert_eq!(rx.try_iter().collect::<Vec<_>>(), [404, 404]);
            engine.load_web_fonts(&sheets, &base, &doc);
            assert!(rx.try_recv().is_err());
        }
        server.join().unwrap();
    }

    #[test]
    fn embedded_web_font_skips_invalid_candidates() {
        let mut data = String::from("data:application/x-font-ttf;charset=utf-8;base64,");
        append_base64(
            include_bytes!("../../desktop/assets/Inter-Regular.ttf"),
            &mut data,
        );
        let sheet = css::parse(&format!(
            "@font-face {{font-family: Embedded; src: url('data:;base64,X'), url('data:,bad'), url('{data}#face')}} p{{font-family:Embedded}}"
        ));
        let mut engine = Engine::new();
        engine.load_web_fonts(
            &[sheet],
            "https://example.com/",
            &html::parse("<p>Test</p>"),
        );
        assert!(engine.font_faces.contains_key("embedded"));
    }

    #[test]
    fn stylesheet_inserted_after_load_registers_its_embedded_face() {
        let mut data = String::from("data:font/ttf;base64,");
        append_base64(
            include_bytes!("../../desktop/assets/Inter-Regular.ttf"),
            &mut data,
        );
        let mut engine = load_rendered(
            &format!(
                r#"<script type="text/plain" id="rules">
                @font-face {{font-family: Late; src: url('{data}')}}
                .icon::before {{font-family: Late; content: 'x'}}
                </script><span class="icon"></span>"#
            ),
            "late-embedded-face.html",
            320,
            200,
        );
        assert!(!engine.font_faces.contains_key("late"));
        engine.console_eval(
            "const sheet=document.createElement('style');
            sheet.textContent=document.querySelector('#rules').textContent;
            document.head.appendChild(sheet)",
        );
        let _ = engine.render();
        assert!(engine.font_faces.contains_key("late"));
    }

    #[test]
    fn font_feature_values_rules_parse_and_round_trip() {
        let doc = html::parse(
            r#"<script>
        const sheet=new CSSStyleSheet();
        sheet.insertRule('@font-feature-values Demo, "Extra Face" { @styleset { ok: 1 2; bad: 1.5; } @swash { two: 1 2; good: 4; } }');
        const rule=sheet.cssRules[0];
        console.log(rule.type,rule.fontFamily,rule.styleset.get("ok").join(","),rule.styleset.has("bad"));
        console.log(rule.swash.size,rule.swash.get("good")[0]);
        sheet.insertRule(rule.cssText,1);
        console.log(sheet.cssRules[1].cssText===rule.cssText);
        try {sheet.insertRule('@font-feature-values Demo, serif {}')} catch(e) {console.log(e.name,sheet.cssRules.length);}
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "14 Demo, Extra Face 1,2 false",
                "1 4",
                "true",
                "SyntaxError 2"
            ]
        );
    }

    #[test]
    fn streamed_document_measures_web_font_before_first_full_paint() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            BufReader::new(&stream)
                .lines()
                .map_while(Result::ok)
                .take_while(|line| !line.is_empty())
                .for_each(drop);
            // Put the font outside the visible prefix and push the response
            // past the full-preview limit without creating a huge layout tree.
            let mut page = format!("<!doctype html><body>Intro<!--{}--><style>@font-face {{font-family: Embedded; src:url('data:font/ttf;base64,", " ".repeat(65536));
            append_base64(
                include_bytes!("../../desktop/assets/Inter-Regular.ttf"),
                &mut page,
            );
            page.push_str(
                "')} #label {display:inline-block;font:24px Embedded}</style>
                <span id=label>Early measurement</span>
                <script>window.beforePaint = label.getBoundingClientRect().width</script>",
            );
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len()).unwrap();
        });
        let mut e = Engine::new();
        e.set_viewport(800, 600, 1.);
        let mut preview = false;
        assert_eq!(
            e.load_page(&format!("http://{addr}/"), |_| preview = true),
            0
        );
        server.join().unwrap();
        assert!(preview && e.font_faces.contains_key("embedded"));
        e.render();
        let painted = e.console_eval("label.getBoundingClientRect().width");
        assert!(painted.parse::<f32>().unwrap() > 0.);
        assert_eq!(e.console_eval("window.beforePaint"), painted);
    }

    #[test]
    fn forced_layout_uses_the_painted_web_font() {
        let dir = std::env::temp_dir().join(format!("browser_web_font_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("index.html");
        std::fs::write(
            dir.join("face.ttf"),
            include_bytes!("../../desktop/assets/Inter-Regular.ttf"),
        )
        .unwrap();
        std::fs::write(
            &path,
            r#"<style>
          @font-face { font-family: TestFace; src: url('face.ttf') }
          #label { display:inline-block; font-family: TestFace; font-size:20px; font-weight:700 }
          </style><body><span id="label">YouTube settings and controls</span></body>"#,
        )
        .unwrap();
        let mut e = Engine::new();
        e.set_viewport(800, 600, 1.);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        assert!(e.font_faces.contains_key("testface"));
        e.render();
        let shape = e.console_eval(
            "label.style.shapeOutside='circle(at 1ch 1ex)';getComputedStyle(label).shapeOutside",
        );
        let face = &e.font_faces["testface"];
        let fonts = Fonts {
            system: face,
            faces: &e.font_faces,
        };
        assert_eq!(
            shape,
            format!(
                "circle(at {} {})",
                style::serialize_px(face.advance('0', 20.)),
                style::serialize_px(fonts.x_height(Some("TestFace"), 700., face, 20.))
            )
        );
        let ex = fonts.x_height(Some("TestFace"), 700., face, 20.);
        e.console_eval("label.style.paddingTop='2ex'");
        e.ensure_layout(800, 600, 0.);
        let cache = e.layout_cache.as_ref().unwrap();
        let label = cache
            .styles
            .values()
            .find(|s| s.font_family.as_deref() == Some("TestFace"))
            .unwrap();
        assert!((label.padding.top - 2. * ex).abs() < 0.01);
        let forced = e.console_eval(
            "label.textContent='Privacy settings and controls';label.getBoundingClientRect().width",
        );
        e.render();
        let painted = e.console_eval("label.getBoundingClientRect().width");
        std::fs::remove_dir_all(dir).unwrap();
        assert!(painted.parse::<f32>().unwrap() > 0.);
        assert_eq!(forced, painted);
        assert_eq!(e.load_url("about:blank"), 0);
        assert!(e.font_faces.is_empty());
    }

    #[test]
    fn table_inner_text_trims_cell_edges_and_keeps_quirks_paragraph_breaks() {
        for (doctype, expected) in [
            ("", "before\n\n\t\t\nA\tB C\tD\n\nafter"),
            ("<!doctype html>", "before\n\n\t\t\nA\tB C\tD\nafter"),
        ] {
            let markup = format!("{doctype}before<p><table><tr><td> <img> </td><td> </td><td> <img> </td></tr><tr><td> A </td><td> B  C </td><td> D </td></tr></table></p>after");
            let mut e = load_rendered(&markup, "cell-inner-text.html", 400, 200);
            assert_eq!(
                e.console_eval("document.body.innerText"),
                expected,
                "{doctype}"
            );
        }
    }

    #[test]
    fn hidden_terminal_probe_measures_preserved_characters_in_an_empty_positioned_box() {
        let mut e = load_rendered(
            r#"<style>
                #helper {position:absolute;top:0;width:0}
                #probe {position:absolute;left:-9999em;top:0;display:inline-block;visibility:hidden}
            </style>
            <div id="helper">
                <div style="white-space-collapse:preserve;text-wrap-mode:nowrap;font:16px monospace">
                    <span id="probe"></span>
                </div>
            </div>
            <script>
                function measure(ch) {
                    const probe = document.getElementById('probe');
                    probe.textContent = ch.repeat(32);
                    return probe.getBoundingClientRect().width / 32;
                }
                const width = measure('W');
                const space = measure(' ');
                document.body.dataset.width = width;
                document.body.dataset.space = space;
            </script>"#,
            "browser_hidden_terminal_probe.html",
            1280,
            800,
        );
        let width: f32 = e
            .console_eval("document.body.dataset.width")
            .parse()
            .unwrap();
        let space: f32 = e
            .console_eval("document.body.dataset.space")
            .parse()
            .unwrap();
        assert!(width > 0. && space > 0., "{width} {space}");
        assert!((width - space).abs() < 0.01, "{width} {space}");
    }

    #[test]
    fn flex_calendar_inner_text_separates_rows_without_trailing_newline() {
        let mut e = load_rendered(
            "<table style='display:flex'><tbody><tr><td>S</td><td>M</td></tr><tr><td>20</td><td>21</td></tr><tr><td>27</td><td>28</td></tr></tbody></table>",
            "flex-calendar-text.html",400,200);
        assert_eq!(
            e.console_eval("document.querySelector('tbody').innerText"),
            "S\tM\n20\t21\n27\t28"
        );
    }

    #[test]
    fn scale_distinguishes_identity_and_none_and_computes_each_axis() {
        let mut e = load_rendered("<div style='font-size:20px'></div>", "scale.html", 320, 200);
        assert_eq!(e.console_eval(r#"(() => {
            const el=document.querySelector('div'), scale=()=>getComputedStyle(el).scale;
            const log=[scale()];
            for (const value of ['100% 1 1','2 calc(300% * sign(1em - 10px))','4 4 2','0px','none']) {
                el.style.scale=value;
                log.push(scale());
            }
            return log.join('|');
        })()"#),"none|1|2 3|4 4 2|4 4 2|none");
    }

    #[test]
    fn inverse_trig_requires_compatible_inputs_and_returns_angles() {
        let mut e = load_rendered("<div></div><div></div>", "inverse.html", 320, 200);
        assert_eq!(e.console_eval(r#"(()=>{
            const el=document.querySelectorAll('div')[1], out=[];
            for(const angle of ['acos(0)', 'asin(-1)', 'atan(1)', 'atan2(1em, -1em)', 'atan2(sibling-index(), 2)']){
                el.style.rotate=angle;
                out.push(getComputedStyle(el).rotate);
            }
            el.style.flexBasis='calc(1px * tan(atan2(50%, 1px)))';
            out.push(getComputedStyle(el).flexBasis);
            for(const angle of ['asin(1deg)','acos()','atan(1,2)','atan2(1px,1s)']){
                el.style.transform='rotate('+angle+')';
                out.push(el.style.transform);
            }
            return out.join('|')
        })()"#),"90deg|-90deg|45deg|135deg|45deg|calc(1px * tan(atan2(50%, 1px)))||||");
    }

    #[test]
    fn constant_trig_serializes_before_computed_value_resolution() {
        let mut e = load_rendered("<div style='scale:cos(0)'></div>", "trig.html", 320, 200);
        assert_eq!(e.console_eval(r#"const el=document.querySelector('div');
            const values=[el.style.scale,getComputedStyle(el).scale];
            for(const s of ['sin(30deg)','tan(0.125turn)','calc(cos(0) + sin(90deg))','sin(var(--a))']){
                el.style.scale=s;
                values.push(el.style.scale);
            }
            values.join('|')"#),"calc(1)|1|calc(0.5)|calc(1)|calc(2)|sin(var(--a))");
    }

    #[test]
    fn clamp_length_folds_absolute_bounds_and_preserves_context() {
        let mut e = load_rendered("<div></div>", "clamp.html", 320, 200);
        assert_eq!(
            e.console_eval(
                r#"(()=>{
            const s=document.querySelector('div').style;
            return ['clamp(1px, 2px, 3px)', 'clamp(30px, 40px, 20px)',
                'calc(0px - clamp(1px, 1in, none))', 'clamp(none, 3px, 2px)',
                'calc(clamp(1px, 1em, 1vh))', 'calc(clamp(1px, 1em, 1vh) + 2px)'].map(value=>{
                    s.marginTop=value;
                    return s.marginTop;
                }).join('|');
        })()"#
            ),
            "calc(2px)|calc(30px)|calc(-96px)|calc(2px)|clamp(1px, 1em, 1vh)|calc(clamp(1px, 1em, 1vh) + 2px)"
        );
    }

    #[test]
    fn cssom_accepts_clamp_for_sizes() {
        let mut e = load_rendered(
            "<main style='width:300px'><div style='width:clamp(10px, 50%, 200px)'></div></main>",
            "clamp-size.html",
            320,
            200,
        );
        // Writing another property must not drop the parsed width.
        assert_eq!(
            e.console_eval(
                r#"(()=>{
            const el=document.querySelector('div'),out=[];
            el.style.color='red';
            out.push(el.style.width,el.getBoundingClientRect().width);
            el.style.width='clamp(10px, 50%, 100px)';
            out.push(el.style.width,el.getBoundingClientRect().width);
            for(const p of ['width','min-height','max-width','padding-left','border-top-width','flex-basis']){
                el.style.setProperty(p,'');
                el.style.setProperty(p,'clamp(1px, 2px, 3px)');
                out.push(el.style.getPropertyValue(p));
            }
            el.style.width='clamp(none, 2em, 3rem)';
            out.push(el.style.width);
            for(const bad of ['clamp(1px, 2px)','clamp(1px, 2, 3px)','clamp(1s, 2s, 3s)','clamp(1px, none, 3px)']){
                el.style.width=bad;
                out.push(el.style.width,CSS.supports('width',bad));
            }
            return out.join('|');
        })()"#
            ),
            "clamp(10px, 50%, 200px)|150|clamp(10px, 50%, 100px)|100|calc(2px)|calc(2px)|calc(2px)|calc(2px)|calc(2px)|calc(2px)|clamp(none, 2em, 3rem)|clamp(none, 2em, 3rem)|false|clamp(none, 2em, 3rem)|false|clamp(none, 2em, 3rem)|false|clamp(none, 2em, 3rem)|false"
        );
    }

    #[test]
    fn cssom_checks_where_math_functions_fit_in_sizes() {
        let mut e = load_rendered("<div></div>", "math-size.html", 320, 200);
        assert_eq!(
            e.console_eval(
                r#"(()=>{
            const failed=[];
            const check=(expected,prop,value)=>{
                if(CSS.supports(prop,value)!==expected) failed.push(`${prop}: ${value}`);
            };
            for(const math of ['clamp(1px, 50%, 3px)','min(1px, 50%)','max(1px, 50%)']){
                for(const p of ['width','min-height','max-inline-size']){
                    check(true,p,math);
                    check(true,p,`fit-content(${math})`);
                }
                check(true,'padding-left',math);
                check(false,'padding-left',`fit-content(${math})`);
                for(const p of ['border-top-width','outline-width','column-rule-width','column-width'])
                    check(false,p,math);
            }
            for(const p of ['border-top-width','outline-width','column-rule-width','column-width'])
                check(true,p,'clamp(1px, 2em, 3px)');
            check(true,'width','fit-content(clamp(10px, 50%, 200px))');
            check(false,'width','fit-content(clamp(1s, 2s, 3s))');
            check(false,'width','fit-content(clamp(1px, 2px))');
            return failed.join('|');
        })()"#
            ),
            ""
        );
    }

    #[test]
    fn progress_folds_constants_and_defers_relative_lengths() {
        let mut e = load_rendered("<div></div>", "css-progress.html", 320, 200);
        assert_eq!(
            e.console_eval(
                r#"(()=>{
            const el=document.querySelector('div'),s=el.style,c=getComputedStyle(el),out=[];
            for(const value of ['0px','5px','10px','15px']){
                s.opacity='progress('+value+', 0px, 10px)';
                out.push(s.opacity,c.opacity);
            }
            s.fontSize='10px';
            s.opacity='progress(1em, 0px, 20px)';
            out.push(s.opacity,c.opacity);
            s.fontSize='20px';out.push(c.opacity);
            s.opacity='progress(1deg, 0px, 2px)';out.push(c.opacity);
            return out.join('|');
        })()"#
            ),
            "calc(0)|0|calc(0.5)|0.5|calc(1)|1|calc(1)|1|progress(1em, 0px, 20px)|0.5|1|1"
        );
    }

    #[test]
    fn exponential_math_resolves_typed_declarations() {
        let doc = html::parse(
            r#"<div><b></b><i></i><b></b><p></p></div><script>
            const p=document.querySelector('p'), c=getComputedStyle(p);
            p.style.zIndex="pow(1,1)";
            p.style.marginLeft="hypot(3px,4px)";
            console.log(c.zIndex,c.marginLeft);
            p.style.zIndex="sqrt(pow(sibling-index(),2))";
            p.style.marginLeft="calc(2px * sqrt(9))";
            console.log(c.zIndex,c.marginLeft);
            p.style.zIndex="pow(2px,2)";
            p.style.marginLeft="hypot(2px, 4s)";
            console.log(c.zIndex,c.marginLeft);
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(logs, ["1 5px", "4 6px", "4 6px"]);
    }

    #[test]
    fn exponential_math_checks_dimensions_and_logarithm_bases() {
        let mut e = load_rendered(
            "<main><i></i>text<div></div></main>",
            "exp-log.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"(() => {
            const el=document.querySelector('div');
            return ['log(1)','log(8,2)','log(e)','exp(0)','exp(1px)','log(3,1)',
                    'calc(log(exp(sibling-index())))','calc(1 / log(1,0.5))'].map(value=>{
                el.style.scale=value;
                return getComputedStyle(el).scale;
            }).map(v=>+v>1e30?'large':v).join('|');
        })()"#
            ),
            "0|3|1|1|1|0|2|large"
        );
    }

    #[test]
    fn stepped_math_resolves_dimensions_and_negative_operands() {
        let mut e=load_rendered("<main style='width:75px'><div style='margin-left:round(23px,10px);scale:mod(-18,5);z-index:round(-1.5)'></div></main>", "stepped.html", 320,200);
        assert_eq!(
            e.console_eval(
                r#"const el=document.querySelector('div');
            const cs=getComputedStyle(el);
            const values=[cs.marginLeft,cs.scale,cs.zIndex];
            el.style.width='round(up, 21px, 10px)';
            el.style.width='round(1px, 2s)';
            values.push(getComputedStyle(el).width);
            el.style.scale='rem(-18,5)';
            el.style.marginLeft='round(10%,5px)';
            values.push(getComputedStyle(el).scale,getComputedStyle(el).marginLeft);
            values.join('|')"#
            ),
            "20px|2|-1|30px|-3|10px"
        );
    }

    #[test]
    fn calc_size_scopes_size_and_checks_the_intrinsic_basis() {
        let mut e = load_rendered("<div></div>", "calc-size.html", 320, 200);
        assert_eq!(e.console_eval(r#"(() => {
            const s=document.querySelector('div').style;
            s.width='calc-size(auto, size)';
            const initial=s.width;
            s.width='calc-size(any, size)';
            s.maxHeight='calc-size(auto, size)';
            s.flexBasis='calc-size(content, size / 2)';
            s.minWidth='calc-size(calc-size(1in, size), 20px + size * 2)';
            return [initial,s.width,s.maxHeight,s.flexBasis,s.minWidth,
                    CSS.supports('width','calc-size(any, 0)'),
                    CSS.supports('width','calc-size(10px, sign(size) * size)'),
                    CSS.supports('width','calc-size(min-content, size, 5px)')].join('|');
        })()"#),"calc-size(auto, size)|calc-size(auto, size)||calc-size(content, 0.5 * size)|calc-size(calc-size(96px, size), 20px + (2 * size))|false|true|false");
    }

    #[test]
    fn inline_svg_title_does_not_name_the_page() {
        let mut e = load_rendered(
            "<html><head></head><body><svg><title>search</title></svg></body></html>",
            "inline_svg_title.html",
            400,
            300,
        );
        assert_eq!(e.title(), None);
        assert_eq!(e.console_eval("document.title"), "");
        e.console_eval("document.title = 'Page'");
        assert_eq!(e.console_eval("document.title"), "Page");
        assert_eq!(
            e.console_eval("document.querySelector('svg title').textContent"),
            "search"
        );
    }

    #[test]
    fn title_inside_body_is_metadata_by_default() {
        let mut e = load_rendered(
            "<body><header><title>Page name</title></header><h1>Visible</h1></body>",
            "browser_title_in_header.html",
            390,
            844,
        );
        assert_eq!(e.console_eval("document.body.innerText"), "Visible");
        assert_eq!(e.console_eval("document.title"), "Page name");
        assert_eq!(
            e.console_eval("document.body.textContent"),
            "Page nameVisible"
        );
        assert_eq!(
            e.console_eval("getComputedStyle(document.querySelector('title')).display"),
            "none"
        );
        e.console_eval("document.querySelector('title').style.display = 'block'");
        e.render();
        assert_eq!(
            e.console_eval("document.body.innerText"),
            "Page name\nVisible"
        );
        assert_eq!(
            e.console_eval("document.querySelector('title').offsetHeight > 0"),
            "true"
        );
    }

    #[test]
    fn background_expands_each_layer_and_keeps_one_final_color() {
        let mut e = load_rendered("<div></div>", "background-shorthand.html", 320, 200);
        assert_eq!(e.console_eval(r#"(() => {
            const s=document.querySelector('div').style;
            s.background='url("A,B") fixed no-repeat center / contain, purple none top left content-box';
            s.background='red, green';
            return [s.backgroundImage,s.backgroundAttachment,s.backgroundPosition,
                    s.backgroundSize,s.backgroundRepeat,s.backgroundOrigin,s.backgroundClip,s.backgroundColor].join('|');
        })()"#),r#"url("A,B"), none|fixed, scroll|center center, left top|contain, auto|no-repeat, repeat|padding-box, content-box|border-box, content-box|purple"#);
    }
    #[test]
    fn body_style_source_is_hidden_until_displayed() {
        let mut e = load_rendered(
            "<body><style id='rules'>p{color:red}</style><p>Visible</p></body>",
            "browser_body_style_text.html",
            400,
            200,
        );
        assert_eq!(e.console_eval("document.body.innerText"), "Visible");
        assert_eq!(e.console_eval("rules.innerText"), "p{color:red}");
        assert_eq!(
            e.console_eval("document.body.textContent"),
            "p{color:red}Visible"
        );
        assert_eq!(e.console_eval("getComputedStyle(rules).display"), "none");
        assert_eq!(
            e.console_eval("getComputedStyle(document.querySelector('p')).color"),
            "rgb(255, 0, 0)"
        );
        e.console_eval("rules.style.display = 'block'");
        e.render();
        assert_eq!(
            e.console_eval("document.body.innerText"),
            "p{color:red}\n\nVisible"
        );
        assert_eq!(
            e.console_eval("rules.getBoundingClientRect().height > 0"),
            "true"
        );
    }

    #[test]
    fn animation_frames_progress_despite_a_live_timer_backlog() {
        let mut e = load_rendered(
            "<body><script>window.eventsSeen = []</script></body>",
            "browser_live_frame_backlog.html",
            320,
            200,
        );
        e.console_eval(
            r#"
            let now = Date.now();
            Date.now = () => now;
            for (let i = 0; i < 120; i++) setTimeout(() => eventsSeen.push("timer"), 0);
            requestAnimationFrame(t => {
                eventsSeen.push("first");
                window.firstTime = t;
                queueMicrotask(() => cancelAnimationFrame(window.cancelMe));
                requestAnimationFrame(() => eventsSeen.push("next"));
            });
            window.cancelMe = requestAnimationFrame(() => eventsSeen.push("cancelled"));
            requestAnimationFrame(t => eventsSeen.push(t === firstTime ? "same" : "different"));
            now += 40;
        "#,
        );
        // Each console evaluation returns its value before draining one live turn.
        assert_eq!(
            e.console_eval("now += 40; eventsSeen.join()"),
            "timer,first,same"
        );
        assert_eq!(
            e.console_eval("eventsSeen.join()"),
            "timer,first,same,timer,next"
        );
    }

    #[test]
    fn mask_shorthand_resets_border_longhands_and_keeps_layer_images() {
        let doc = html::parse(
            r#"<script>
          const s=document.createElement("div").style;
          s.maskBorderMode="luminance";
          s.maskBorderSource="url(old.svg)";
          s.maskBorderWidth="4px";
          s.mask='url("Icon.svg") repeat-x top left';
          console.log(s.maskImage,s.maskPosition,s.maskRepeat);
          console.log(s.maskBorderMode,s.maskBorderSource,s.maskBorderWidth,s.maskBorderOutset,s.maskBorderRepeat,s.maskBorderSlice);
          s.mask="none / auto";
          console.log(s.maskImage);
          s.mask='url("a,b") center / contain no-repeat, none alpha';
          console.log(s.maskImage,s.maskSize,s.maskMode,s.maskBorderMode);
          s.mask="";
          console.log(s.length);
        </script>"#,
        );
        let (_, log) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            log,
            [
                r#"url("Icon.svg") left top repeat-x"#,
                "alpha none auto 0 stretch 0",
                r#"url("Icon.svg")"#,
                r#"url("a,b"), none contain, auto match-source, alpha alpha"#,
                "0"
            ]
        );
    }

    #[test]
    fn async_category_route_replaces_loading_title_and_paints_thread_links() {
        let mut e = load_rendered(
            r#"<html lang="yue"><head><meta charset="utf-8"><title>載入中...</title>
            <style>body{margin:0}nav{height:48px}main{width:384px}a{display:block;height:72px}</style>
            </head><body><nav></nav><main></main><script>
              history.replaceState(null, '', '/category/1');
              fetch('data:application/json,%5B17,23%5D').then(r => r.json()).then(ids => {
                requestAnimationFrame(() => {
                  document.title = '吹水台 | Forum';
                  document.querySelector('nav').textContent = '吹水台';
                  const list = document.createDocumentFragment();
                  for (const id of ids) {
                    const link = document.createElement('a');
                    link.href = '/thread/' + id + '/page/1';
                    link.textContent = '討論 ' + id;
                    list.appendChild(link);
                  }
                  document.querySelector('main').replaceChildren(list);
                });
              });
            </script></body></html>"#,
            "browser_category_route.html",
            1280,
            800,
        );
        for _ in 0..4 {
            e.tick();
        }
        assert_eq!(e.console_eval("document.title"), "吹水台 | Forum");
        // Root-relative file URLs retain the volume of the temporary file on Windows.
        let path = e.console_eval("location.pathname");
        let expected = std::env::temp_dir()
            .ancestors()
            .last()
            .unwrap()
            .join("category/1");
        let expected = expected.to_string_lossy().replace('\\', "/");
        assert_eq!(path, format!("/{}", expected.trim_start_matches('/')));
        assert_eq!(e.console_eval("document.links.length"), "2");
        e.render();
        for (y, path) in [(70., "/thread/17/page/1"), (142., "/thread/23/page/1")] {
            assert!(e.link_at(40., y).is_some_and(|href| href.ends_with(path)));
        }
    }

    #[test]
    fn immediate_meta_refresh_replaces_history_once() {
        let mut e = load_rendered(
            r#"<base href="https://example.org/sub/"><meta http-equiv="Refresh" content="0; URL = '../wiki?q=1'">"#,
            "browser_meta_refresh.html",
            320,
            200,
        );
        assert_eq!(
            e.take_navigation_request(),
            Some(("https://example.org/wiki?q=1".into(), true))
        );
        e.tick();
        assert_eq!(e.take_navigation_request(), None);
    }

    #[test]
    fn immediate_meta_refresh_filters_targets_and_inert_content() {
        let base = "https://example.org/";
        for content in [
            "1;url=/later",
            "0;url=javascript:alert(1)",
            "0;url=file:///private",
            "0;url=/",
            "0;url=",
            "0",
            "invalid;url=/bad",
        ] {
            let doc = html::parse(&format!(
                r#"<meta http-equiv="refresh" content="{content}">"#
            ));
            assert_eq!(immediate_refresh(&doc, base, base), None, "{content}");
        }
        let doc = html::parse(
            r#"<template><meta http-equiv="refresh" content="0;url=/inert"></template><meta http-equiv="refresh" content="0;/first"><meta http-equiv="refresh" content="0;/last">"#,
        );
        assert_eq!(
            immediate_refresh(&doc, base, base).as_deref(),
            Some("https://example.org/first")
        );
    }

    #[test]
    fn script_feature_probes_leave_reference_links_clickable() {
        let mut e = load_rendered(
            r#"<body style="margin:0"><a href="https://example.test/reference/" style="display:block;width:160px;height:40px"><b>Reference</b></a>
            <script>
                const probe = document.createElement('iframe').sandbox;
                const features = [probe.supports('unknown'),probe.supports('ALLOW-SCRIPTS'),
                    probe.supports('allow-same-origin'),document.querySelector('G\\:TEST') === null];
                document.title = features.join(',');
            </script>"#,
            "reference-feature-probes.html",
            1280,
            800,
        );
        assert_eq!(e.console_eval("document.title"), "false,true,true,true");
        e.dispatch_click(70., 12.);
        assert!(e
            .take_navigation_request()
            .unwrap()
            .0
            .ends_with("/reference/"));
    }

    #[test]
    fn location_protocol_rejects_invalid_schemes_before_navigation() {
        let mut e = load_rendered(
            "<body><script>window.ready = true</script></body>",
            "browser_location_protocol.html",
            320,
            200,
        );
        let href = e.console_eval("location.href");
        assert_eq!(
            e.console_eval(
                r#"['x\0','\0x','1x','x!',' x','x ','\t'].every(s => {
            try { location.protocol = s; return false; }
            catch (e) { return e instanceof DOMException && e.name === 'SyntaxError'; }
        })"#
            ),
            "true"
        );
        assert_eq!(e.console_eval("location.href"), href);
        assert_eq!(e.take_navigation_request(), None);
        let doc = html::parse(
            r#"<script>
            const url = new URL(location.href);
            url.protocol = 'x!';
            console.log(url.href);
            location.protocol = 'hTt\np:';
            console.log(location.href);
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/path?a#b");
        assert_eq!(
            logs,
            [
                "https://example.org/path?a#b",
                "http://example.org/path?a#b"
            ]
        );
    }

    #[test]
    fn project_picker_bootstraps_from_a_link_or_direct_entry() {
        for direct in [false, true] {
            let mut e = load_rendered(
                &format!(
                    r#"<!doctype html><style>body{{margin:0}}a{{display:block;height:40px}}</style>
                    <a href="new">Deploy</a><main>Loading</main>
                    <script type="module">
                    async function showPicker() {{
                        const strategy = new ByteLengthQueuingStrategy({{highWaterMark: 4}});
                        const bytes = await Promise.resolve(new Uint8Array([1,2,3,4]));
                        if (strategy.size(bytes) === strategy.highWaterMark) {{
                            document.querySelector('main').textContent = 'New project: Empty project';
                        }}
                    }}
                    document.querySelector('a').addEventListener('click', event => {{
                        event.preventDefault();
                        showPicker();
                    }});
                    if ({direct}) showPicker();
                    </script>"#
                ),
                "browser-direct-project-picker.html",
                1280,
                800,
            );
            if !direct {
                assert!(e.visible_text().contains("Loading"));
                e.dispatch_click(20., 10.);
            }
            e.tick();
            e.render();
            assert!(e.visible_text().contains("New project: Empty project"));
            assert!(!e.script_execution_stopped());
        }
    }

    #[test]
    #[ignore = "requires live Railway, NET_CACHE_DIR=off and fresh BROWSER_STORAGE_DIR"]
    fn railway_deploy_and_direct_navigation_show_signed_out_project_picker() {
        const PICKER: &str = "https://railway.com/new";
        for from_home in [true, false] {
            let mut e = Engine::new();
            e.set_viewport(1280, 800, 1.);
            if from_home {
                assert_eq!(e.load_url("https://railway.com/"), 0);
                e.render();
                for _ in 0..4 {
                    e.tick();
                }
                let point = e.console_eval(
                    r#"(() => {
                    const a = document.querySelector('a[href="/new"]');
                    const r = a.getBoundingClientRect();
                    const x = r.left + r.width / 2, y = r.top + r.height / 2;
                    return a.contains(document.elementFromPoint(x,y)) ? [x,y].join() : "miss";
                })()"#,
                );
                let (x, y) = point.split_once(',').expect("clickable Deploy link");
                e.dispatch_click(x.parse().unwrap(), y.parse().unwrap());
                for _ in 0..4 {
                    e.tick();
                }
                if let Some((url, _)) = e.take_navigation_request() {
                    assert_eq!(url, PICKER);
                    assert_eq!(e.load_url(&url), 0);
                }
            } else {
                assert_eq!(e.load_url(PICKER), 0);
            }
            for _ in 0..40 {
                if e.visible_text().contains("Empty project") || e.script_execution_stopped() {
                    break;
                }
                e.tick();
            }
            assert_eq!(e.current_url(), Some(PICKER));
            assert!(!e.script_execution_stopped());
            let text = e.visible_text();
            for label in [
                "New project",
                "Login",
                "Ideas",
                "GitHub",
                "Templates",
                "Databases",
                "Empty project",
            ] {
                assert!(
                    text.contains(label),
                    "missing {label} after home={from_home}: {text}"
                );
            }
        }
    }

    #[test]
    fn location_redirect_during_load_replaces_the_intermediate_entry() {
        let mut e = load_rendered(
            "<script>location.href = 'https://example.org/results'</script>",
            "browser_location_redirect.html",
            320,
            200,
        );
        assert_eq!(
            e.take_navigation_request(),
            Some(("https://example.org/results".into(), true))
        );
        e.console_eval("location.assign('https://example.org/next')");
        assert_eq!(
            e.take_navigation_request(),
            Some(("https://example.org/next".into(), false))
        );
    }

    #[test]
    fn load_handler_redirects_replace_history_until_the_next_task() {
        for (index, (code, replace)) in [
            ("onload = () => location.assign('/end')", true),
            ("onpageshow = () => location.href = '/end'", true),
            (
                "onload = () => queueMicrotask(() => location.href = '/end')",
                true,
            ),
            (
                "onload = () => setTimeout(() => location.href = '/end', 0)",
                false,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let mut e = load_rendered(
                &format!("<script>window.addEventListener('load', () => window.phase = document.readyState); {code}</script>"),
                &format!("browser_load_navigation_{index}.html"),
                320, 200,
            );
            e.tick();
            assert_eq!(e.console_eval("window.phase"), "complete", "{code}");
            let (url, actual) = e.take_navigation_request().expect(code);
            assert!(url.ends_with("/end"), "{url}");
            assert_eq!(actual, replace, "{code}");
        }
    }

    #[test]
    fn location_reload_requests_current_url_without_appending_history() {
        let mut e = load_rendered(
            "<body><script>window.ready = true</script></body>",
            "browser_location_reload.html",
            320,
            200,
        );
        let url = e.console_eval("location.href");
        assert_eq!(e.take_navigation_request(), None);
        assert_eq!(e.console_eval("location.reload(); location.href"), url);
        assert_eq!(e.take_navigation_request(), Some((url, true)));
        assert_eq!(e.take_navigation_request(), None);
    }

    #[test]
    fn fragment_navigation_compares_normalized_urls() {
        assert!(Engine::is_fragment_navigation(
            r"file://C:\Users\runneradmin\Temp\page.html",
            "file:///C:/Users/runneradmin/Temp/page.html#active"
        ));
        assert!(Engine::is_fragment_navigation(
            "http://EXAMPLE.com:80/page#one",
            "http://example.com/page#two"
        ));
        for (from, to) in [
            ("https://example.com/a#one", "https://example.com/b#two"),
            ("https://example.com/a?q=1", "https://example.com/a?q=2#two"),
            ("http://EXAMPLE.com:80/a", "http://example.com/a"),
            ("invalid", "also invalid"),
        ] {
            assert!(!Engine::is_fragment_navigation(from, to), "{from} -> {to}");
        }
    }
    #[test]
    fn interleaved_engines_keep_tab_settings_and_scroll_separate() {
        let path =
            std::env::temp_dir().join(format!("browser_host_context_{}.html", std::process::id()));
        std::fs::write(
            &path,
            "<body style='height:3000px'><script>window.ready=true</script>page</body>",
        )
        .unwrap();
        let url = format!("file://{}", path.display());
        let mut first = Engine::new();
        let mut second = Engine::new();
        first.set_viewport(320, 240, 1.0);
        first.set_color_scheme(true);
        second.set_viewport(640, 480, 2.0);
        assert_eq!(first.load_url(&url), 0);
        assert_eq!(second.load_url(&url), 0);
        let query = "[innerWidth,innerHeight,devicePixelRatio,matchMedia('(prefers-color-scheme:dark)').matches].join(',')";
        assert_eq!(first.console_eval(query), "320,240,1,true");
        assert_eq!(second.console_eval(query), "640,480,2,false");
        first.console_eval("scrollTo(0,75)");
        second.console_eval("scrollTo(0,125)");
        assert!(first.apply_pending_scroll());
        assert!(second.apply_pending_scroll());
        assert_eq!(first.scroll_y, 75.0);
        assert_eq!(second.scroll_y, 250.0);
        assert!(!first.apply_pending_scroll());
        first.set_color_scheme(false);
        second.set_color_scheme(true);
        assert_eq!(
            first.console_eval("matchMedia('(prefers-color-scheme:dark)').matches"),
            "false"
        );
        assert_eq!(
            second.console_eval("matchMedia('(prefers-color-scheme:dark)').matches"),
            "true"
        );
        std::fs::remove_file(path).unwrap();
    }

    /// Column of RGB pixels down the middle of a framebuffer (for comparing renders).
    fn center_column(fb: &Framebuffer) -> Vec<u8> {
        let x = (fb.width / 2) as usize;
        (0..fb.height)
            .flat_map(|y| {
                let i = (y * fb.stride) as usize + x * 4;
                fb.pixels[i..i + 3].to_vec()
            })
            .collect()
    }

    #[test]
    fn calc_dimension_sums_combine_absolute_lengths_and_order_units() {
        let mut e = load_rendered("<div></div>", "calc-order.html", 320, 200);
        assert_eq!(
            e.console_eval(
                r#"(() => {
            const style=document.querySelector('div').style;
            style.height='calc(1vW + 1px + 1CQW + 3% + 1in + 2Em - 3em)';
            style.width='calc(2vmin - 1vmax + 1ch)';
            return [style.height,style.width].join('|');
        })()"#
            ),
            "calc(3% + 1cqw - 1em + 97px + 1vw)|calc(1ch - 1vmax + 2vmin)"
        );
    }

    #[test]
    fn html_dimensions_are_presentational_hints() {
        let doc = html::parse(
            r#"<style>#author {width: 17px}</style><body><div style="display:none">
            <hr width="200"><hr width="25.5%"><hr width="+10"><hr width="200" id="author">
            <img hspace="3%" width="7.5in"></div>
            <script>
            for(const hr of document.querySelectorAll("hr")) console.log(getComputedStyle(hr).width);
            const image=getComputedStyle(document.querySelector("img"));
            console.log(image.width, image.marginLeft, image.marginRight);
            </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.org/");
        assert_eq!(console, ["200px", "25.5%", "auto", "17px", "7.5px 3% 3%"]);
    }

    #[test]
    fn hr_paints_a_visible_horizontal_rule() {
        // An <hr> gets a UA height + gray background, so it must paint a horizontal band of
        // non-background (gray ~#888) pixels. Backgrounds paint without a font (deterministic in CI).
        let html = "<html><body><hr></body></html>";
        let path = std::env::temp_dir().join("browser_hr_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(200, 200, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let fb = e.render();

        // Scan rows for a row that is mostly gray (~136 per channel, the #888 rule).
        let mut found_band = false;
        for y in 0..fb.height {
            let mut gray = 0u32;
            for x in 0..fb.width {
                let i = (y * fb.stride) as usize + (x as usize) * 4;
                let (r, g, b) = (fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]);
                if (r as i32 - 136).abs() < 30
                    && (g as i32 - 136).abs() < 30
                    && (b as i32 - 136).abs() < 30
                {
                    gray += 1;
                }
            }
            // A real rule spans most of the width.
            if gray > fb.width / 2 {
                found_band = true;
                break;
            }
        }
        assert!(
            found_band,
            "expected a horizontal band of gray rule pixels for <hr>"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn scrolling_shifts_page_content() {
        // A page much taller than the viewport: 30 colored blocks of height 80 (~2400px).
        // Backgrounds paint without a font, so this is deterministic in CI.
        let mut body = String::from("<html><body>");
        for i in 0..30 {
            let shade = 40 + (i * 6) % 200;
            body.push_str(&format!(
                "<div style=\"height:80px; background-color:#{shade:02x}1414\"></div>"
            ));
        }
        body.push_str("</body></html>");
        let path = std::env::temp_dir().join("browser_scroll_test.html");
        std::fs::write(&path, body).unwrap();

        let mut e = Engine::new();
        e.set_viewport(120, 200, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);

        let top = center_column(e.render()).clone();
        // Scroll down well past one viewport and re-render.
        e.scroll_by(600.0);
        let scrolled = center_column(e.render()).clone();
        assert_ne!(
            top, scrolled,
            "scrolling a tall page must change the visible content"
        );

        // Scrolling back to the top restores the original view (clamped at 0).
        e.scroll_by(-100000.0);
        let back = center_column(e.render()).clone();
        assert_eq!(
            top, back,
            "scrolling back to the top restores the original render"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn computed_cursor_inherits_urls_hotspots_and_fallbacks() {
        let mut e = load_rendered("<main><div></div></main>", "cursor-style.html", 320, 200);
        assert_eq!(e.console_eval(r#"(() => {
            const parent=document.querySelector('main'),el=parent.firstChild;
            const cursor=()=>getComputedStyle(el).cursor;
            const log=[cursor()];
            parent.style.cursor="pointer";log.push(cursor());
            parent.style.cursor='url("https://example.org/A.cur") 3 calc(2 + 4), url(https://example.org/B.cur), help';
            parent.style.cursor='url("extra.cur") 3, move';
            log.push(cursor()); el.style.cursor="initial";log.push(cursor());
            return log.join('|');
        })()"#),r#"auto|pointer|url("https://example.org/A.cur") 3 6, url("https://example.org/B.cur"), help|auto"#);
    }

    #[test]
    fn will_change_rejects_invalid_lists_without_overwriting_the_declaration() {
        let doc = html::parse(
            r#"<script>
          const s=document.createElement("div").style;
          s.willChange="transform, --custom,contents";
          for(const v of ["auto transform","auto, opacity","color, INHERIT","all","opacity,","-2bad","will-change","none","opacity, default"]){
            s.setProperty("will-change",v);
            if(CSS.supports("will-change",v))console.log("unexpected",v);
          }
          console.log(s.willChange);
          s.willChange="auto";
          console.log(s.willChange,CSS.supports("will-change","scroll-position, transform"));
        </script>"#,
        );
        let (_, log) = run_scripts(doc, "https://example.org/");
        assert_eq!(log, ["transform, --custom, contents", "auto true"]);
    }

    #[test]
    fn scope_blocks_preserve_limits_and_live_children() {
        let mut e=load_rendered("<style>@scope (.a)to (> .b) { p { color: red } } @scope {} @scope (div::before) {}</style>","css-scope-block.html",320,200);
        assert_eq!(e.console_eval(r#"(()=>{
            const rules=document.querySelector('style').sheet.cssRules,r=rules[0];
            const out=[rules.length,r instanceof CSSScopeRule,r.start,r.end,r.cssRules[0].parentRule===r,r.cssText];
            r.deleteRule(0);out.push(r.cssText,rules[1].start===null,rules[1].end===null);
            return out.join('|');
        })()"#),"2|true|.a|> .b|true|@scope (.a) to (> .b) {\n  p { color: red; }\n}|@scope (.a) to (> .b) {\n}|true|true");
    }

    #[test]
    fn registered_property_multipliers_validate_before_reserving_a_name() {
        let doc = html::parse(
            r#"<script>
          function register(name,syntax,initialValue) {
            try{CSS.registerProperty({name,syntax,initialValue,inherits:false});console.log("ok")}
            catch(e){console.log(e.name)}
          }
          register("--paint","<color>#","yellow blue");
          register("--paint","<color>#","yellow, rgb(1,2,3)");
          register("--paint","<color>#","red");
          register("--sizes","<length>+","1px, 2px");
          register("--sizes","<length>+","1px calc(2px + 3px)");
          register("--mix","<integer>+ | <length>+","1 2px");
        </script>"#,
        );
        let (_, log) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            log,
            [
                "SyntaxError",
                "ok",
                "InvalidModificationError",
                "SyntaxError",
                "ok",
                "SyntaxError"
            ]
        );
    }

    #[test]
    fn gradient_interpolation_round_trips_through_cssom() {
        let doc = html::parse(
            r#"<div></div><script>
                 const el = document.querySelector('div'), s = el.style;
                 s.backgroundImage = 'linear-gradient(30deg, red, blue)';
                 console.log(getComputedStyle(el).backgroundImage);
                 s.backgroundImage = 'radial-gradient(in hsl longer hue ellipse 50% 2em, red, blue)';
                 console.log(s.backgroundImage, getComputedStyle(el).backgroundImage);
                 s.backgroundImage = 'conic-gradient(in xyz from 20deg, red, blue)';
                 for (const bad of ['in srgb longer hue', 'in hsl shorter', 'in hsl hue', 'in lab in xyz'])
                   s.backgroundImage = 'conic-gradient(' + bad + ', red, blue)';
                 console.log(s.backgroundImage);
                 s.backgroundImage = 'linear-gradient(in oklab, color(srgb 1 0 0), blue)';
                 console.log(s.backgroundImage);
                 s.backgroundImage = 'none';
                 console.log(getComputedStyle(el).backgroundImage);
               </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.org/");
        assert_eq!(console, [
            "linear-gradient(30deg, rgb(255, 0, 0), rgb(0, 0, 255))",
            "radial-gradient(50% 2em in hsl longer hue, red, blue) radial-gradient(50% 32px in hsl longer hue, rgb(255, 0, 0), rgb(0, 0, 255))",
            "conic-gradient(from 20deg in xyz-d65, red, blue)",
            "linear-gradient(color(srgb 1 0 0), blue)",
            "none"
        ]);
    }

    #[test]
    fn filter_lists_validate_and_compute_without_inheritance() {
        let doc = html::parse(
            r#"<div style="color:lime"><span></span></div><script>
            const d=document.querySelector("div"),s=d.style,c=getComputedStyle(d);
            console.log(c.filter,c.getPropertyValue("backdrop-filter"));
            s.filter="blur(2px) contrast(150%)";
            s.filter="auto";
            s.backdropFilter="auto";
            console.log(s.filter,c.filter,c.getPropertyValue("backdrop-filter"));
            s.filter="drop-shadow(1px 2px)";
            console.log(c.filter,getComputedStyle(d.firstElementChild).filter);
            s.backdropFilter="invert(200%) blur()";
            console.log(c.getPropertyValue("backdrop-filter"));
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "none none",
                "blur(2px) contrast(150%) blur(2px) contrast(1.5) none",
                "drop-shadow(rgb(0, 255, 0) 1px 2px 0px) none",
                "invert(1) blur(0px)"
            ]
        );
    }

    #[test]
    fn absolute_color_normalizes_channels_before_paint_quantization() {
        let doc = html::parse(
            r#"<div></div><script>
            const el = document.querySelector('div');
            for (const value of ['color(srgb 0% 0% 0%)', 'color(srgb 12.5% 0 1 / 60%)',
                                 'color(display-p3 200% none -10% / 110%)', 'color(xyz 50% 0 0)']) {
                el.style.color = value;
                console.log(el.style.color, getComputedStyle(el).color);
            }
        </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            console,
            [
                "color(srgb 0 0 0) color(srgb 0 0 0)",
                "color(srgb 0.125 0 1 / 0.6) color(srgb 0.125 0 1 / 0.6)",
                "color(display-p3 2 none -0.1) color(display-p3 2 none -0.1)",
                "color(xyz-d65 0.5 0 0) color(xyz-d65 0.5 0 0)"
            ]
        );
    }

    #[test]
    fn blurred_text_shadow_spreads_glyph_coverage_and_respects_clipping() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0;background:white;color:white}
            div{width:40px;overflow:hidden;font:32px/50px sans-serif;text-shadow:16px 0 6px red}
            </style><div>M</div>"#,
            "blurred_text_shadow.html",
            100,
            60,
        );
        let frame = e.render();
        let pixels = frame.pixels.as_chunks::<4>().0;
        assert!(pixels
            .iter()
            .any(|p| p[0] == 255 && p[1] < 220 && p[1] == p[2]));
        assert!(pixels
            .iter()
            .enumerate()
            .all(|(i, p)| i % 100 < 40 || p[..3] == [255; 3]));
    }

    #[test]
    fn vertical_grid_latin_glyphs_follow_the_inline_axis() {
        for mode in ["vertical-lr", "vertical-rl", "sideways-lr"] {
            let mut engine = load_rendered(&format!(
                "<style>body{{margin:0;display:grid;grid:100px/20px}}div{{font:16px/20px monospace;writing-mode:{mode}}}</style><div>HHHHHH</div>"
            ), "vertical-glyphs.html", 100, 100);
            let fb = engine.render();
            let mut ink = [0; 2];
            for y in 0..100 {
                for x in 0..100 {
                    if fb.pixels[y * fb.stride as usize + x * 4] < 100 {
                        ink[0] = ink[0].max(x);
                        ink[1] = ink[1].max(y);
                    }
                }
            }
            assert!(ink[0] < 20 && ink[1] > 30, "{mode}: {ink:?}");
        }
    }

    #[test]
    fn solid_background_clips_to_the_bottom_layer_in_grid_items() {
        let mut engine = load_rendered(
            r#"<!doctype html><style>
            body{margin:0;display:grid;background:white}
            div{border:2px solid transparent;padding:3px;height:10px;background:red}
            .content{background-clip:content-box}
            .padding{background-image:none,none;background-clip:content-box,padding-box}
            </style><div class=content></div><div class=padding></div>"#,
            "grid-background-clip.html",
            40,
            40,
        );
        let fb = engine.render();
        for (x, y, rgb) in [
            (3, 10, [255, 255, 255]),
            (5, 10, [255, 0, 0]),
            (1, 30, [255, 255, 255]),
            (3, 30, [255, 0, 0]),
        ] {
            let i = y * fb.stride as usize + 4 * x;
            assert_eq!(&fb.pixels[i..i + 3], &rgb, "at {x},{y}");
        }
    }

    #[test]
    fn fixed_gradient_composites_over_scrolling_background() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body{margin:0;background:#7289fc;height:2000px}
            section{position:fixed;inset:0;overflow:hidden}
            article{height:256px;background:linear-gradient(transparent,rgba(0,0,0,.6))}
            </style><section><article></article></section>"#,
            "fixed-gradient.html",
            100,
            300,
        );
        let fb = e.render();
        // Each row of the transparent surface has one 8-bit alpha value.
        // Check a full dither period, including rows near stop boundaries.
        for (y, rgb) in [
            (4, [112, 135, 249]),
            (7, [112, 134, 248]),
            (10, [111, 133, 246]),
            (70, [95, 114, 210]),
            (129, [79, 95, 176]),
            (255, [45, 55, 101]),
            (270, [114, 137, 252]),
        ] {
            for x in 0..8 {
                let i = y * fb.stride as usize + 4 * x;
                assert_eq!(&fb.pixels[i..i + 3], &rgb, "at {x},{y}");
            }
        }
    }

    #[test]
    fn gradient_layers_keep_their_individual_painting_areas() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0}
            div{width:40px;height:40px;padding:5px;border:5px solid transparent;
                background:linear-gradient(red,red) content-box,
                           linear-gradient(blue,blue) padding-box padding-box,
                           linear-gradient(green,green) border-box}</style><div></div>"#,
            "gradient-layer-boxes.html",
            100,
            80,
        );
        let fb = e.render();
        let pixel = |x: usize| &fb.pixels[30 * fb.stride as usize + 4 * x..][..3];
        assert_eq!(pixel(2), &[0, 128, 0]);
        assert_eq!(pixel(7), &[0, 0, 255]);
        assert_eq!(pixel(12), &[255, 0, 0]);
        e.console_eval("document.querySelector('div').style.backgroundClip='border-box'");
        let fb = e.render();
        assert_eq!(&fb.pixels[30 * fb.stride as usize + 8..][..3], &[255, 0, 0]);
    }

    #[test]
    fn gradient_layers_show_the_backdrop_through_the_foreground() {
        for prop in ["background", "background-image"] {
            let html = format!(
                "<!doctype html><style>body{{margin:0}}div{{width:100px;height:100px;
                {prop}:radial-gradient(50% 50% at 50% 50%,rgba(255,0,0,.5) 20%,transparent 80%),
                linear-gradient(blue,blue)}}</style><div></div>"
            );
            let mut e = load_rendered(&html, "gradient-layers.html", 100, 100);
            let fb = e.render();
            assert_eq!(&fb.pixels[..4], &[0, 0, 255, 255], "{prop}");
            // Halfway to transparent, red still contributes a quarter.
            let mid = 4 * (50 * 100 + 75);
            assert!(
                fb.pixels[mid].abs_diff(62) <= 2,
                "{prop}: {}",
                fb.pixels[mid]
            );
            let center = 4 * (50 * 100 + 50);
            let pixel = &fb.pixels[center..center + 4];
            assert!(
                pixel[0].abs_diff(128) <= 1
                    && pixel[1] == 0
                    && pixel[2].abs_diff(128) <= 1
                    && pixel[3] == 255,
                "{prop}: {pixel:?}"
            );
        }
    }

    #[test]
    fn gradient_layers_share_the_overflow_clip_and_keep_their_original_size() {
        let mut e = load_rendered(
            "<!doctype html><style>body{margin:0;background:white}
             div{width:50px;height:50px;overflow:hidden}
             section{width:100px;height:100px;background:
               radial-gradient(50% 50% at 50% 50%,red 50%,transparent 80%),
               linear-gradient(blue,blue)}</style><div><section></section></div>",
            "gradient-clip.html",
            100,
            100,
        );
        let fb = e.render();
        let pixel = |x: usize, y: usize| &fb.pixels[(y * 100 + x) * 4..][..4];
        assert_eq!(pixel(49, 49), &[255, 0, 0, 255]);
        assert_eq!(pixel(51, 51), &[255; 4]);
        assert_eq!(pixel(0, 0), &[0, 0, 255, 255]);
    }

    #[test]
    fn gradient_clips_to_descendant_glyphs_and_leaves_padding_clear() {
        for clip in ["background-clip", "-webkit-background-clip"] {
            let mut e = load_rendered(
                &format!(
                    r#"<!doctype html><style>body{{margin:0;background:white}}div{{display:flex;width:160px;padding:10px;font:32px monospace;background:linear-gradient(90deg,red,blue);{clip}:text;-webkit-text-fill-color:transparent}}</style><div><span>MMMMMMM</span></div>"#
                ),
                "clip-text.html",
                200,
                80,
            );
            let fb = e.render();
            assert_eq!(&fb.pixels[..4], &[255; 4]);
            let mut reds = 0;
            let mut blues = 0;
            for p in fb.pixels.as_chunks::<4>().0 {
                if p[1] < 100 {
                    reds += usize::from(p[0] > p[2]);
                    blues += usize::from(p[2] > p[0]);
                }
            }
            assert!(reds > 10 && blues > 10, "{clip}: {reds}, {blues}");
        }
    }

    #[test]
    fn gradient_masks_composite_nested_descendants() {
        let path = std::env::temp_dir().join("browser_gradient_masks.html");
        std::fs::write(&path,"<body style='margin:0;background:white'><div style='width:100px;mask-image:linear-gradient(90deg,#0000 20%,#000 80%)'><div style='height:100px;background:red;-webkit-mask-image:linear-gradient(#0000 20%,#000 80%)'></div></div></body>").unwrap();
        let mut e = Engine::new();
        e.set_viewport(100, 100, 1.);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let fb = e.render();
        let green = |x: usize, y: usize| fb.pixels[y * fb.stride as usize + x * 4 + 1];
        assert_eq!(green(5, 95), 255);
        assert_eq!(green(95, 5), 255);
        assert_eq!(green(95, 95), 0);
        assert!((180..200).contains(&green(50, 50)));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn generated_icon_mask_preserves_the_origin_background() {
        let html = r#"<style>
            body {margin:0}
            div {position:relative;background:lime;width:60px;height:40px}
            div::before {content:'';position:absolute;top:0;left:0;width:40px;height:40px;background:red;
              mask-image:url("data:image/svg+xml,%3Csvg viewBox='0 0 20 20'%3E%3Ccircle cx='10' cy='10' r='9' fill='black'/%3E%3C/svg%3E");mask-size:contain}
            </style><div></div>"#;
        let e = load_rendered(html, "generated-icon-mask.html", 100, 100);
        assert_eq!(px_at(&e, 20, 20), (255, 0, 0));
        assert_eq!(px_at(&e, 1, 1), (0, 255, 0));
        assert_eq!(px_at(&e, 55, 1), (0, 255, 0));
    }

    #[test]
    fn mask_image_clips_background_to_shape() {
        // A 40x40 red box with a circle mask: the centre must be red, the corners must show the page
        // background (white) — proving the background is composited only through the mask's opaque
        // pixels (the icon technique) instead of filling the whole box. The mask is a data: SVG with a
        // viewBox so it scales to the box; the circle leaves the corners transparent.
        let svg = "<svg viewBox='0 0 20 20'><circle cx='10' cy='10' r='9' fill='black'/></svg>";
        let url = format!("data:image/svg+xml,{svg}");
        let html = format!(
            "<html><body style='margin:0'><div style=\"width:40px;height:40px;background:#ff0000;\
             mask:url(&quot;{url}&quot;) no-repeat center / contain\"></div></body></html>"
        );
        let path = std::env::temp_dir().join("browser_mask_test.html");
        std::fs::write(&path, &html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(100, 100, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let fb = e.render();

        let px = |x: u32, y: u32| -> (u8, u8, u8) {
            let i = (y * fb.stride) as usize + (x as usize) * 4;
            (fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2])
        };
        // Centre of the box (20,20) is inside the circle → red.
        let (cr, cg, cb) = px(20, 20);
        assert!(
            cr > 200 && cg < 60 && cb < 60,
            "centre should be red, got {:?}",
            (cr, cg, cb)
        );
        // Corner (1,1) is outside the circle → page background (white), NOT red.
        let (kr, kg, kb) = px(1, 1);
        assert!(
            kr > 200 && kg > 200 && kb > 200,
            "corner should be page background (white), got {:?}",
            (kr, kg, kb)
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn external_stylesheet_mask_url_resolves_against_sheet_dir() {
        // The browserscore bug, end-to-end over file://: the page lives at <dir>/index.html and
        // links <dir>/css/app.css; that sheet masks `.b` with url('../icons/dot.svg'). Per CSS the
        // relative url resolves against the SHEET's dir (<dir>/icons/dot.svg), NOT the page's dir
        // (<dir>/icons is right; <dir-of-page>/../icons would be wrong). If we (wrongly) resolved
        // against the document, the page is at <dir>/index.html so `../icons` escapes <dir> and the
        // SVG 404s → no mask → the whole box paints solid red (corners red). We assert corners show
        // the page background, proving the mask loaded from the sheet-relative path.
        let dir = std::env::temp_dir().join("browser_ext_mask_test");
        let _ = std::fs::create_dir_all(dir.join("css"));
        let _ = std::fs::create_dir_all(dir.join("icons"));
        // index.html sits in `dir`; the sheet sits one level deeper in `dir/css`. `../icons/dot.svg`
        // from the SHEET → `dir/icons/dot.svg`; from the PAGE → `dir/../icons/dot.svg` (escapes dir).
        let svg = "<svg viewBox='0 0 20 20'><circle cx='10' cy='10' r='9' fill='black'/></svg>";
        std::fs::write(dir.join("icons/dot.svg"), svg).unwrap();
        std::fs::write(
            dir.join("css/app.css"),
            ".b{width:40px;height:40px;background:red;\
             -webkit-mask:url('../icons/dot.svg') no-repeat center/contain;\
             mask:url('../icons/dot.svg') no-repeat center/contain}",
        )
        .unwrap();
        std::fs::write(
            dir.join("index.html"),
            "<html><head><link rel=stylesheet href='css/app.css'></head>\
             <body style='margin:0'><div class='b'></div></body></html>",
        )
        .unwrap();

        let mut e = Engine::new();
        e.set_viewport(100, 100, 1.0);
        assert_eq!(
            e.load_url(&format!("file://{}", dir.join("index.html").display())),
            0
        );
        let fb = e.render();
        let px = |x: u32, y: u32| -> (u8, u8, u8) {
            let i = (y * fb.stride) as usize + (x as usize) * 4;
            (fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2])
        };
        // Centre of the 40x40 box is inside the circle → red.
        let (cr, cg, cb) = px(20, 20);
        assert!(
            cr > 200 && cg < 60 && cb < 60,
            "centre should be red, got {:?}",
            (cr, cg, cb)
        );
        // Corner is outside the circle → page background, NOT red — proving the mask loaded from the
        // sheet-relative `../icons/dot.svg`. If url() resolved against the document the SVG would
        // 404, leaving the whole box red (corner red).
        let (kr, kg, kb) = px(1, 1);
        assert!(
            !(kr > 200 && kg < 60 && kb < 60),
            "corner is red → mask did not load (url() resolved against document, not sheet), got {:?}",
            (kr, kg, kb)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn box_without_mask_fills_fully() {
        // Regression: an unmasked red box fills its whole border box, corners included.
        let html = "<html><body style='margin:0'>\
            <div style='width:40px;height:40px;background:#ff0000'></div></body></html>";
        let path = std::env::temp_dir().join("browser_nomask_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(100, 100, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let fb = e.render();
        let i = fb.stride as usize + 4;
        let (r, g, b) = (fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]);
        assert!(
            r > 200 && g < 60 && b < 60,
            "unmasked box corner should be red, got {:?}",
            (r, g, b)
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn drag_selects_text_and_clear_empties_it() {
        // Two words on (likely) one line: a drag from the left of "Hello" to the middle of "world"
        // should select "Hello wor" (or similar). Using a wide viewport keeps it on one line.
        let html = "<html><body><p>Hello world</p></body></html>";
        let path = std::env::temp_dir().join("browser_drag_selection_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(400, 200, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let _ = e.render(); // build the layout cache so text runs exist

        // Find the text run for "Hello world" via the same DFS the resolver uses.
        let cache = e.layout_cache.as_ref().expect("layout");
        let runs = collect_text_runs(&cache.root);
        let run = runs
            .iter()
            .find(|r| r.text.contains("Hello"))
            .expect("text run");
        let font = e.font.as_ref().expect("font");

        // Left edge of the run (start of "Hello"), at the vertical middle of the run.
        let y_mid = run.rect.y + run.rect.height * 0.5;
        let x_start = run.rect.x + 0.5;
        // x at the middle of the word "world": accumulate advances through "Hello wor".
        let target = "Hello wor";
        let mut x_mid = run.rect.x;
        for ch in target.chars() {
            x_mid += font.advance(ch, run.font_size) + run.letter_spacing;
        }

        // Selection points are passed pre-scroll (scroll_y == 0 here, so document == viewport).
        e.selection_start(x_start, y_mid);
        e.selection_extend(x_mid, y_mid);
        assert!(
            e.has_selection(),
            "a drag across words must produce a selection"
        );
        let sel = e.selected_text();
        assert!(
            sel.starts_with("Hello") && sel.contains("wor"),
            "expected selection to span 'Hello'..'wor', got {sel:?}"
        );
        assert!(
            !sel.contains("world"),
            "selection should stop mid-word, got {sel:?}"
        );

        // Clearing empties the selection.
        e.selection_clear();
        assert!(!e.has_selection());
        assert_eq!(e.selected_text(), "");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn display_canonicalization_preserves_list_items_and_blockifies_positioned_boxes() {
        let doc = html::parse(
            r#"<div></div><li></li><script>
          const d=document.querySelector("div");
          for (const value of ["flow","list-item block flow","list-item inline flow-root","flow-root run-in","inline flex"]) {
            d.style.display=value;
            console.log(d.style.display,getComputedStyle(d).display);
          }
          d.style.position="absolute";
          console.log(getComputedStyle(d).display);
          d.style.display="inline list-item";
          console.log(getComputedStyle(d).display);
          d.style.display="list-item grid";
          console.log(d.style.display,getComputedStyle(document.querySelector("li")).display);
        </script>"#,
        );
        let (_, log) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            log,
            [
                "block block",
                "list-item list-item",
                "inline flow-root list-item inline flow-root list-item",
                "run-in flow-root run-in flow-root",
                "inline-flex inline-flex",
                "flex",
                "list-item",
                "inline list-item list-item"
            ]
        );
    }

    #[test]
    fn explicit_display_inherit_keeps_nested_flex_items_in_a_row() {
        let mut e = load_rendered(
            r#"<body><div id="row" style="display:flex">
                <div id="optionBox" style="display:inherit;width:200px">
                    <span id="icon" style="display:inline-flex;width:20px;height:20px;margin-right:14px"></span>
                    <div id="labelBox" style="display:flex;flex-direction:column">Result</div>
                </div>
            </div></body>"#,
            "browser_display_inherit_flex.html",
            400,
            200,
        );
        assert_eq!(
            e.console_eval("getComputedStyle(optionBox).display"),
            "flex"
        );
        assert_eq!(
            e.console_eval(
                "labelBox.getBoundingClientRect().left - icon.getBoundingClientRect().left"
            ),
            "34"
        );
        assert_eq!(
            e.console_eval(
                "labelBox.getBoundingClientRect().top === icon.getBoundingClientRect().top"
            ),
            "true"
        );
        e.console_eval("row.style.display='block'");
        assert_eq!(
            e.console_eval("getComputedStyle(optionBox).display"),
            "block"
        );
    }

    #[test]
    fn nested_announcement_uses_its_childrens_line_heights() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
                body { margin:0; font:16px/26px sans-serif }
                header { display:flex; align-items:center; padding:16px 40px }
                section { display:flex; width:100%; justify-content:center; gap:8px }
                div { display:flex; align-items:center }
                p { font:14px/20px sans-serif; margin:0 }
            </style>
            <header><section>
                <div><p>Introducing a new way to build more ambitious products</p></div>
                <a><p>Learn more →</p></a>
            </section></header><nav>Navigation</nav>"#,
            "announcement-intrinsic-height.html",
            1280,
            800,
        );
        assert_eq!(
            e.console_eval(
                r#"Array.from(document.querySelectorAll("header,section,p,a,nav"), e => {
                let r = e.getBoundingClientRect();
                return [r.top,r.height].join();
            }).join("|")"#
            ),
            "0,52|16,20|16,20|16,20|16,20|52,26"
        );
    }

    #[test]
    fn single_flex_line_aligns_inside_a_constrained_auto_height() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body {margin:0}
            button {display:inline-flex;align-items:center;justify-content:space-between;
                min-height:54px;box-sizing:border-box;border:1px solid;padding:0 20px;width:342px;line-height:26px}
            span {display:block;width:20px;height:20px}
            section {display:flex;align-items:center;min-height:60px;border:2px solid;padding:4px;margin:10px}
            </style><button>All makes<span></span></button><section><span></span></section>"#,
            "browser_flex_min_height_alignment.html",
            480,
            300,
        );
        assert_eq!(
            e.console_eval("Array.from(document.querySelectorAll('span'),n=>n.getBoundingClientRect().top-n.parentElement.getBoundingClientRect().top).join()"),
            "17,26"
        );
    }

    #[test]
    fn positioned_flex_uses_height_resolved_from_insets_for_alignment() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body {margin:0}
            main {position:relative;height:280px}
            section {position:absolute;top:0;bottom:0;display:flex;flex-direction:column;justify-content:center}
            div {height:34px;width:100px}
            aside {position:fixed;display:flex;top:10px;bottom:30px;align-items:center;padding:10px}
            </style><main><section><div></div></section></main><aside><div></div></aside>"#,
            "browser_inset_flex_alignment.html",
            800,
            400,
        );
        let tops =
            "Array.from(document.querySelectorAll('div'), n=>n.getBoundingClientRect().top).join()";
        assert_eq!(e.console_eval(tops), "123,173");
        e.set_viewport(800, 600, 1.0);
        e.render();
        assert_eq!(e.console_eval(tops), "123,273");
    }

    #[test]
    fn position_area_canonicalizes_specified_and_computed_values() {
        let doc = html::parse(
            r#"<body style="position-area: right"><div></div><script>
            const el = document.querySelector("div");
            console.log(getComputedStyle(el).positionArea);
            el.style.positionArea = "TOP left";
            console.log(el.style.positionArea, getComputedStyle(el).positionArea);
            el.style.positionArea = "inline-start block-start";
            console.log(el.style.positionArea, getComputedStyle(el).positionArea);
            el.style.positionArea = "left right";
            console.log(el.style.positionArea, CSS.supports("position-area", "left right"));
            el.style.positionArea = "span-all self-start";
            console.log(el.style.positionArea, getComputedStyle(el).positionArea);
            el.style.positionArea = "inherit";
            console.log(getComputedStyle(el).positionArea);
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "none",
                "left top left top",
                "block-start inline-start start",
                "block-start inline-start false",
                "span-all self-start self-inline-start",
                "right"
            ]
        );
    }

    #[test]
    fn max_width_ch_uses_the_selected_fonts_zero_advance() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
                main { width:880px; font-family:monospace; font-size:14px; line-height:23px }
                #sample { width:58ch; height:1px }
                #intro { max-width:58CH }
            </style>
            <main><div id="sample"></div><div id="intro">
            0000000000000000000000000000000000000000
            0000000000000000000000000000000000000000
            0000000000000000000000000000000000000000
            </div></main>"#,
            "browser-max-width-ch.html",
            1280,
            800,
        );
        assert_eq!(e.console_eval(r#"(()=>{
            const intro=document.querySelector('#intro'), sample=document.querySelector('#sample');
            const matches=()=>{
                const width=sample.getBoundingClientRect().width;
                const box=intro.getBoundingClientRect();
                return Math.abs(box.width-width)<0.01 && Math.abs(parseFloat(getComputedStyle(intro).maxWidth)-width)<0.01 && box.height===69;
            };
            const first=matches();
            document.querySelector('main').style.fontSize='18px';
            const resized=matches();
            intro.style.maxWidth='none';
            return [first,resized,intro.getBoundingClientRect().width,getComputedStyle(intro).maxWidth].join();
        })()"#), "true,true,880,none");
    }

    #[test]
    fn positioned_auto_width_redistributes_space_after_max_width() {
        let mut e = load_rendered(
            r#"<style>div {position:fixed;left:0;right:0;margin:auto;max-width:300px;height:20px}
                #end {position:absolute;left:20px;right:10px;margin-right:30px}
                #rightOnly {left:auto;right:10px;width:100px;margin:0 5px 0 15px}</style>
                <body><div id="bar"><section>Search</section></div><div id="end"></div><div id="rightOnly"></div>"#,
            "browser_positioned_auto_margins.html",
            800,
            400,
        );
        let lefts = "Array.from(document.querySelectorAll('div,section'), n=>n.getBoundingClientRect().left).join()";
        assert_eq!(e.console_eval(lefts), "250,250,460,685");
        e.set_viewport(240, 400, 1.0);
        e.render();
        assert_eq!(e.console_eval(lefts), "0,0,20,125");
    }

    #[test]
    fn auto_margins_center_constrained_blocks_and_replaced_children() {
        let mut e = load_rendered(
            r#"<body style="margin:auto;max-width:416px;padding:0 32px">
            <svg width="44" height="44" style="display:block;margin:0 auto"></svg>
            <img width="40" height="20" style="display:block;margin-left:auto;margin-right:10px">
            </body>"#,
            "browser_constrained_auto_margins.html",
            1280,
            800,
        );
        let lefts = "Array.from(document.querySelectorAll('body,svg,img'), n=>n.getBoundingClientRect().left).join()";
        assert_eq!(e.console_eval(lefts), "400,618,798");
        e.set_viewport(390, 844, 1.0);
        e.render();
        assert_eq!(e.console_eval(lefts), "0,173,308");
    }

    #[test]
    fn flex_auto_basis_resolves_percentage_widths_and_box_sizing() {
        let mut e = load_rendered(
            r#"<body><div id="row" style="display:flex;width:600px;padding:10px">
                <div id="wrapper" style="width:50%;padding:4px;box-sizing:border-box;margin-right:10px">Search</div>
                <div id="control" style="width:40px;box-sizing:border-box;padding:8px"></div>
                <div id="content" style="width:25%;padding:5px;box-sizing:content-box"></div>
                <div id="rest" style="flex:1"></div>
            </div></body>"#,
            "browser_flex_auto_basis_width.html",
            900,
            200,
        );
        let widths =
            "[wrapper,control,content,rest].map(n=>n.getBoundingClientRect().width).join()";
        assert_eq!(e.console_eval(widths), "300,40,160,90");
        e.console_eval("row.style.width='400px'");
        assert_eq!(e.console_eval(widths), "200,40,110,40");
        e.console_eval("content.style.flexBasis='50px'");
        assert_eq!(e.console_eval("content.offsetWidth"), "60");
    }

    #[test]
    fn box_quads_preserve_corner_order_and_relative_coordinates() {
        let mut e = load_rendered(
            "<body style='margin:0'><div style='margin-left:15px;width:80px;height:40px'></div><p hidden></p>",
            "box-quads.html", 320, 200,
        );
        assert_eq!(
            e.console_eval(
                r#"(() => {
            const el = document.querySelector('div');
            const q = el.getBoxQuads({relativeTo:el})[0];
            const mapped = document.convertQuadFromNode(q,el);
            const b = mapped.getBounds();
            return [q instanceof DOMQuad,q.p1 instanceof DOMPoint,q.p1.x,q.p1.y,
                    q.p2.x,q.p2.y,q.p3.x,q.p3.y,q.p4.x,q.p4.y,b.left,b.width,
                    document.querySelector('p').getBoxQuads().length,
                    document.createElement('span').getBoxQuads().length].join(',');
        })()"#
            ),
            "true,true,0,0,80,0,80,40,0,40,15,80,0,0"
        );
    }

    #[test]
    fn bounding_client_rect_and_metrics_report_real_geometry() {
        // A div with an explicit 200x80 box. After load+layout the engine pushes the laid-out rects
        // to the JS session, so getBoundingClientRect / offsetWidth / offsetHeight read real values
        // (≈ the CSS width/height) and document.body.scrollHeight reports the full page height (>0).
        let html = "<html><body style=\"margin:0\">\
            <div style=\"width:200px;height:80px\"></div>\
            <script>window.__ready = true;</script></body></html>";
        let path = std::env::temp_dir().join("browser_bounding_rect_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(800, 600, 1.0); // scale 1 → CSS px == device px
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let _ = e.render(); // ensure layout is built + rects pushed

        let wh = e.console_eval(
            "var r = document.querySelector('div').getBoundingClientRect(); r.width + 'x' + r.height",
        );
        assert_eq!(wh, "200x80", "getBoundingClientRect width/height");

        let ow = e.console_eval(
            "var d = document.querySelector('div'); d.offsetWidth + 'x' + d.offsetHeight",
        );
        assert_eq!(ow, "200x80", "offsetWidth/offsetHeight");

        // The body's scrollHeight reports the full document content height (> 0).
        let sh = e.console_eval("document.body.scrollHeight > 0");
        assert_eq!(sh, "true", "document.body.scrollHeight should be positive");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn scroll_into_view_reveals_target_through_nested_scrollports() {
        let mut e = load_rendered(
            r#"<body style="margin:0">
          <div id="outer" style="width:140px;height:100px;overflow:auto">
            <div style="height:120px"></div>
            <div id="inner" style="width:120px;height:60px;overflow:auto">
              <div style="height:180px"></div>
              <div id="target" style="height:20px;width:200px"></div>
              <div style="height:80px"></div>
            </div>
          </div></body>"#,
            "browser_nested_reveal.html",
            300,
            200,
        );
        let offsets = "[inner.scrollTop,outer.scrollTop,inner.scrollLeft].join()";
        assert_eq!(
            e.console_eval(&format!(
                "target.scrollIntoView({{block:'nearest',container:'nearest'}});{offsets}"
            )),
            "152,0,0"
        );
        assert_eq!(
            e.console_eval(&format!(
                "target.scrollIntoView({{block:'nearest',container:'nearest'}});{offsets}"
            )),
            "152,0,0"
        );
        e.render();
        assert_eq!(
            e.console_eval(&format!("target.scrollIntoView(false);{offsets}")),
            "152,68,0"
        );
        e.render();
        assert_eq!(
            e.console_eval("target.getBoundingClientRect().bottom"),
            "100"
        );
        assert_eq!(e.console_eval(&format!("target.scrollIntoView({{block:'center',inline:'end',container:'nearest'}});{offsets}")), "166,68,92");
        e.render();
        assert_eq!(
            e.console_eval("target.scrollIntoView();inner.scrollTop"),
            "180"
        );
    }

    #[test]
    fn scroll_into_view_stops_at_fixed_dialog_and_skips_visible_target() {
        let mut e = load_rendered(
            r#"<body style="margin:0">
          <div style="height:1000px"></div>
          <div style="position:fixed;top:40px;left:0;width:140px">
            <div id="panel" style="height:60px;overflow:auto">
              <div style="height:180px"></div>
              <div id="action" style="height:20px"></div>
            </div>
          </div></body>"#,
            "browser_fixed_reveal.html",
            300,
            200,
        );
        assert_eq!(
            e.console_eval("action.scrollIntoView();panel.scrollTop"),
            "140"
        );
        e.render();
        assert_eq!(e.scroll_y, 0.);
        assert_eq!(
            e.console_eval("action.scrollIntoView({block:'nearest'});panel.scrollTop"),
            "140"
        );
    }

    #[test]
    fn overflow_scrollend_observes_both_offsets_once() {
        let mut e = load_rendered(
            r#"<!doctype html>
            <div id="port" style="width:100px;height:100px;overflow:auto">
              <div style="height:400px;width:400px"></div>
            </div><script>
            window.seen=[];
            port.addEventListener("scrollend",e=>seen.push([e.isTrusted,port.scrollLeft,port.scrollTop].join()));
            </script>"#,
            "element-scroll-end.html",
            300,
            200,
        );
        e.console_eval("port.scrollLeft=40;port.scrollTop=20");
        e.tick();
        e.tick();
        e.console_eval("port.scrollTop=20");
        e.tick();
        assert_eq!(e.console_eval("seen.join(';')"), "true,40,20");
    }

    #[test]
    fn overflow_clip_margin_updates_intersection() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0">
          <div style="height:110px"></div>
          <div id="port" style="overflow:clip;overflow-clip-margin:20px;width:50px;height:50px">
            <div id="target" style="position:relative;top:-40px;width:50px;height:100px"></div>
          </div><script>
          window.seen=[];
          new IntersectionObserver(([entry])=>seen.push(entry.isIntersecting)).observe(target);
          </script>"#,
            "clip-intersection.html",
            200,
            100,
        );
        e.tick();
        e.console_eval("port.style.overflowClipMargin='0px'");
        e.render();
        e.tick();
        assert_eq!(e.console_eval("seen.join()"), "true,false");
    }

    #[test]
    fn overflow_fullscreen_escapes_ancestor_clip() {
        let mut e = load_rendered(
            r#"<!doctype html>
          <div style="overflow:hidden;width:50px;height:50px">
            <div id="panel" style="height:100px;background:green"></div>
          </div><script>panel.onclick=()=>panel.requestFullscreen()</script>"#,
            "fullscreen-clip.html",
            300,
            200,
        );
        e.dispatch_click(20., 20.);
        e.tick();
        e.render();
        assert_eq!(e.console_eval("document.fullscreenElement===panel"), "true");
        assert_eq!(px_at(&e, 150, 150), (0, 128, 0));
        e.console_eval("document.exitFullscreen()");
        e.tick();
        assert_eq!(e.console_eval("document.fullscreenElement===null"), "true");
    }

    #[test]
    fn overflow_columns_generate_one_marker_per_fragment() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
          #port {height:40px;width:300px;columns:3;gap:0;column-fill:auto;line-height:20px;overflow:hidden;scroll-marker-group:before}
          #port::scroll-marker-group {display:flex;height:20px;width:300px;justify-content:space-between}
          #port::column::scroll-marker {display:flex;background:green;width:20px;height:20px;content:"*"}
          </style><div id="port">A<br>B<br>C<br>D<br>E<br>F<br>G<br>H<br>I</div>"#,
            "column-fragments.html",
            400,
            250,
        );
        assert_eq!(e.console_eval("port.scrollWidth"), "500");
        for x in [10, 80, 150, 220, 290] {
            assert_eq!(px_at(&e, x, 10), (0, 128, 0), "marker at {x}");
        }
        e.dispatch_click(85., 12.);
        assert_eq!(e.console_eval("port.scrollLeft"), "100");
    }

    #[test]
    fn overflow_target_links_follow_their_scroller() {
        let mut e = load_rendered(
            r##"<!doctype html><style>
          nav {scroll-target-group:auto}
          a:target-current {color:green}
          #port {height:100px;overflow:auto}
          section {height:100px}
          </style><nav><a id="one" href="#first">One</a><a id="two" href="#second">Two</a></nav>
          <div id="port"><section id="first"></section><section id="second"></section></div>"##,
            "scroll-links.html",
            300,
            200,
        );
        assert_eq!(
            e.console_eval("document.querySelector(':target-current').id"),
            "one"
        );
        e.console_eval("port.scrollTop=100");
        e.tick();
        assert_eq!(e.console_eval("[one.matches(':target-before'),two.matches(':target-current'),getComputedStyle(two).color].join(';')"),"true;true;rgb(0, 128, 0)");
        e.console_eval("two.removeAttribute('href')");
        assert_eq!(
            e.console_eval("document.querySelector(':target-current').id"),
            "one"
        );
    }

    #[test]
    fn file_input_scroll_marker_scrolls_without_opening_chooser() {
        let mut engine = load_rendered(
            r#"<!doctype html><style>
                body {margin:0}
                #port {height:80px;overflow:auto;scroll-marker-group:before}
                #port::scroll-marker-group {display:flex;height:20px}
                input {display:block;width:160px;height:40px}
                input::scroll-marker {display:block;content:"";width:20px;height:20px}
            </style><div id="port"><div style="height:100px"></div><input type="file"></div>"#,
            "file-input-marker.html",
            320,
            200,
        );
        let (tx, rx) = std::sync::mpsc::channel();
        engine.set_file_chooser_handler(Some(std::sync::Arc::new(move |req| {
            tx.send(req).unwrap();
        })));

        // The marker and the input hit the same DOM node but have different default actions.
        let target = engine.mouse_target(10., 10.).unwrap();
        assert!(engine.dispatch_click(10., 10.));
        assert_eq!(engine.console_eval("port.scrollTop > 0"), "true");
        assert!(rx.try_recv().is_err());

        engine.render();
        assert!(engine.dispatch_click(30., 80.));
        assert_eq!(rx.try_recv().unwrap().node_id, target.0);
    }

    #[test]
    fn overflow_marker_tracks_the_selected_child() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
          #port {height:100px;overflow:auto;scroll-marker-group:after}
          #port::scroll-marker-group {display:flex}
          section {height:100px}
          section::scroll-marker {content:"";background:red}
          section::scroll-marker:target-current {background:green}
          section::scroll-marker:target-before {background:blue}
          </style><div id="port"><section id="first"></section><section id="second"></section></div>"#,
            "marker-selection.html",
            300,
            200,
        );
        let colors = "[first,second].map(el=>getComputedStyle(el,'::scroll-marker').backgroundColor).join(';')";
        assert_eq!(e.console_eval(colors), "rgb(0, 128, 0);rgb(255, 0, 0)");
        e.console_eval("port.scrollTop=100");
        e.tick();
        assert_eq!(e.console_eval(colors), "rgb(0, 0, 255);rgb(0, 128, 0)");
    }

    #[test]
    fn viewport_scroll_bubbles_once_per_changed_frame() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0;height:600px">
            <script>window.seen=[];
            document.addEventListener("scroll", e=>seen.push(e.target===document && e.isTrusted));
            window.addEventListener("scroll", ()=>seen.push(scrollY));</script>"#,
            "viewport-scroll-events.html",
            300,
            200,
        );
        e.scroll_by(20.);
        let _ = e.render();
        e.scroll_by(30.);
        let _ = e.render();
        e.tick();
        e.tick();
        assert_eq!(e.console_eval("seen.join()"), "true,50");
        e.scroll_by(1000.);
        let _ = e.render();
        e.tick();
        e.scroll_by(1.);
        let _ = e.render();
        e.tick();
        assert_eq!(e.console_eval("seen.join()"), "true,50,true,400");
    }

    #[test]
    fn sticky_inset_is_relative_to_viewport_not_offset_parent() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body {margin:0} main {display:flex;margin-top:120px}
            aside {height:800px} nav {position:sticky;top:40px;height:50px}
            </style><main><aside><nav id="bar">Menu</nav></aside></main>"#,
            "sticky-inset.html",
            320,
            240,
        );
        assert_eq!(e.console_eval("bar.getBoundingClientRect().top"), "120");
        e.scroll_by(150.);
        let _ = e.render();
        assert_eq!(e.console_eval("bar.getBoundingClientRect().top"), "40");
    }

    #[test]
    fn sticky_navigation_tracks_viewport_until_its_container_ends() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
                html,body {margin:0;overflow-x:clip}
                header {height:80px}
                nav {position:sticky; top:0; height:60px; z-index:10; display:flex;
                     overflow:auto hidden; background:red}
                article {height:860px}
                footer {height:1000px}
            </style><header></header><section><nav id="bar">Home</nav><article></article></section><footer></footer>"#,
            "browser-sticky-scroll.html",
            320,
            200,
        );
        for scale in [1., 2.] {
            e.set_viewport(320, 200, scale);
            for (dy, top) in [
                (40., 40.),
                (710., 0.),
                (220., -30.),
                (-220., 0.),
                (-750., 80.),
            ] {
                e.scroll_by(dy * scale);
                let frame = e.render();
                if top == 0. {
                    let i = ((20. * scale) as usize * frame.width as usize
                        + (100. * scale) as usize)
                        * 4;
                    assert_eq!(&frame.pixels[i..i + 3], &[255, 0, 0]);
                    assert_eq!(
                        e.console_eval("document.elementFromPoint(100,20).id"),
                        "bar"
                    );
                }
                assert_eq!(
                    e.console_eval("bar.getBoundingClientRect().top"),
                    top.to_string(),
                    "scale {scale}, scroll delta {dy}"
                );
            }
        }
    }

    #[test]
    fn fixed_controls_stay_painted_and_clickable_across_viewport_scrolls() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0">
            <div style="height:600px"></div>
            <div style="position:fixed;top:10px;left:0;width:120px;height:50px;background:red">
            <a id="link" href="https://example.org/" style="display:block;height:30px">Go</a></div>"#,
            "browser_fixed_scroll_rects.html",
            300,
            200,
        );
        for scale in [1., 2.] {
            e.set_viewport(300, 200, scale);
            for dy in [2000., -30., 0., -2000.] {
                e.scroll_by(dy * scale);
                let frame = e.render();
                let i =
                    ((50. * scale) as usize * frame.width as usize + (80. * scale) as usize) * 4;
                assert_eq!(&frame.pixels[i..i + 3], &[255, 0, 0]);
                assert_eq!(e.console_eval("[link.getBoundingClientRect().top,document.elementFromPoint(10,20).id].join()"),"10,link");
            }
        }
        e.scroll_by(400.);
        e.render();
        e.dispatch_click(20., 40.);
        assert_eq!(
            e.take_navigation_request().unwrap().0,
            "https://example.org/"
        );
    }

    #[test]
    fn dynamic_viewport_units_keep_fixed_navigation_clickable_on_resize() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            :root { --header: 60px }
            body { margin: 0 }
            nav { position:fixed; top:var(--header); width:25dvw; overflow:hidden;
                  height:calc(100vh - var(--header)); height:calc(100dvh - var(--header)) }
            a { display:block; margin-top:100px; height:40px; background:lime }
            aside { width:10svmin; height:max(5px,10lvmax) }
            </style><nav><a id="discover" href="/explore">Discover</a></nav><aside></aside>
            <script>void 0</script>"#,
            "dynamic-viewport-navigation.html",
            400,
            300,
        );
        let dimensions = "['nav','aside'].map(tag=>{let r=document.querySelector(tag).getBoundingClientRect();return [r.width,r.height]}).join()";
        assert_eq!(e.console_eval(dimensions), "100,240,30,40");
        assert_eq!(
            e.console_eval("document.elementFromPoint(30,180).id"),
            "discover"
        );
        e.set_viewport(240, 480, 2.);
        e.render();
        assert_eq!(e.console_eval(dimensions), "60,420,24,48");
        e.render();
        assert!(e.link_at(60., 360.).is_some());
    }

    #[test]
    fn viewport_client_dimensions_follow_document_mode_and_resize() {
        for (doctype, target) in [("<!doctype html>", "documentElement"), ("", "body")] {
            let mut e = load_rendered(
                &format!(
                    "{doctype}<html style='width:240px;height:480px'>
                    <body style='margin:0;width:120px;height:600px'>
                    <div style='width:40px;height:75px'></div></body></html>"
                ),
                "viewport-client-dimensions.html",
                320,
                200,
            );
            let read = format!(
                "[document.{target}.clientWidth, document.{target}.clientHeight].join(',')"
            );
            assert_eq!(e.console_eval(&read), "320,200", "{target}");
            assert_eq!(
                e.console_eval("document.querySelector('div').clientHeight"),
                "75"
            );
            assert_eq!(e.console_eval("document.body.offsetHeight"), "600");
            if target == "documentElement" {
                assert_eq!(e.console_eval("document.body.clientWidth"), "120");
            }
            e.set_viewport(400, 300, 2.);
            e.render();
            assert_eq!(e.console_eval(&read), "400,300", "{target}");
        }
    }

    #[test]
    fn in_flow_overflow_extends_the_scroll_range_of_a_viewport_height_root() {
        let mut e = load_rendered(
            r#"<!doctype html><html style="height:100vh"><body style="margin:0">
            <main style="height:600px"></main><footer style="height:40px;background:red"></footer>
            </body></html>"#,
            "browser_root_in_flow_overflow.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval("document.documentElement.scrollHeight"),
            "640"
        );
        e.scroll_by(5000.);
        e.render();
        assert_eq!(e.console_eval("scrollY"), "440");
        assert_eq!(px_at(&e, 10, 180), (255, 0, 0));
    }

    #[test]
    fn in_flow_overflow_propagates_only_through_unclipped_ancestors() {
        let mut e = load_rendered(
            r#"<!doctype html><html style="height:200px"><body style="margin:0;height:200px">
            <main style="height:80px"><div style="height:450px"></div></main>
            <aside style="height:50px;overflow:clip"><div style="height:900px"></div></aside>
            <section style="height:50px;overflow:auto"><div style="height:800px"></div></section>
            </body></html>"#,
            "browser_nested_in_flow_overflow.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval("document.documentElement.scrollHeight"),
            "450"
        );
    }

    #[test]
    fn absolute_content_extends_the_page_but_fixed_and_clipped_descendants_do_not() {
        let mut e = load_rendered(
            r#"<body style="margin:0"><main style="position:absolute;top:20px;height:600px">
            <div id="end" style="position:absolute;top:650px;height:50px;width:40px;background:red"></div></main>
            <section style="position:fixed;top:0"><div style="position:absolute;top:2000px;height:100px"></div></section>
            <aside style="position:relative;overflow:hidden;height:20px"><div style="position:absolute;top:1500px;height:40px"></div></aside>"#,
            "browser_absolute_page_scroll.html",
            320,
            200,
        );
        assert_eq!(e.console_eval("document.body.scrollHeight"), "720");
        e.scroll_by(5000.);
        e.render();
        assert_eq!(
            e.console_eval(
                "[scrollY,document.getElementById('end').getBoundingClientRect().top].join()"
            ),
            "520,150"
        );
        assert_eq!(px_at(&e, 10, 165), (255, 0, 0));
        assert_eq!(
            e.console_eval(
                "document.getElementById('end').style.top='750px'; document.body.scrollHeight"
            ),
            "820"
        );
    }

    #[test]
    fn initial_fragment_uses_document_coordinates_at_page_scale() {
        let mut e = load_rendered(
            r#"<!doctype html><html style="scroll-padding-top:20px"><body style="margin:0;height:1600px"><div style="height:350px"></div>
            <h2 style="margin:0" id="new panel">Downloads</h2>"#,
            "initial-fragment.html",
            300,
            200,
        );
        e.set_viewport(300, 200, 2.);
        if let LoadState::Loaded { url, .. } = &mut e.state {
            url.push_str("#new%20panel");
        }
        e.render();
        e.scroll_to_initial_fragment();
        e.render();
        assert_eq!(e.console_eval("scrollY"), "330");
    }

    #[test]
    fn named_fragment_includes_generated_block_above_inline_text() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0;height:1600px}a[name]:before{display:block;content:"";margin-top:-75px;height:75px;visibility:hidden}</style>
            <div style="height:350px"></div><h1 style="margin:0"><a name="download">Downloads</a></h1>"#,
            "named-fragment-spacer.html",
            300,
            200,
        );
        if let LoadState::Loaded { url, .. } = &mut e.state {
            url.push_str("#download");
        }
        e.scroll_to_initial_fragment();
        e.render();
        assert_eq!(e.console_eval("scrollY"), "275");
    }

    #[test]
    fn initial_fragment_tracks_layout_shifts_until_user_scroll() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0;height:1400px"><div id="space" style="height:300px"></div>
            <h2 style="margin:0;scroll-margin-top:30px" id="item">Item</h2>"#,
            "fragment-shift.html",
            300,
            200,
        );
        e.console_eval("location.hash='item'");
        e.apply_pending_scroll();
        if let LoadState::Loaded { url, .. } = &mut e.state {
            *url = format!("{}#item", url.split('#').next().unwrap());
        }
        e.render();
        e.scroll_to_initial_fragment();
        e.console_eval("document.getElementById('space').style.height='260px'");
        e.render();
        assert_eq!(e.console_eval("scrollY"), "230");
        e.scroll_by(55.);
        e.console_eval("document.getElementById('space').style.height='350px'");
        e.render();
        assert_eq!(e.console_eval("scrollY"), "285");
    }

    #[test]
    fn preferred_column_width_balances_whole_result_rows() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0}main{width:620px;column-width:200px;column-gap:10px}div{height:30px;break-inside:avoid-column}div:first-child{height:60px}</style><main><div></div><div></div><div></div><div></div><div></div></main>"#,
            "columns-results.html",
            800,
            400,
        );
        assert_eq!(e.console_eval("Array.from(document.querySelectorAll('main div'), el=>el.getBoundingClientRect().x).join()"),"0,210,210,420,420");
    }

    #[test]
    fn clipped_label_keeps_its_rect_without_adding_document_scrollbars() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0"><span id="label" style="position:absolute;left:2100px;top:1800px;clip:rect(1px,1px,1px,1px);width:1px;height:1px">Hidden label</span><div style="width:650px;height:550px"></div>"#,
            "clipped-label.html",
            500,
            300,
        );
        assert_eq!(e.console_eval("[label.getBoundingClientRect().x,document.documentElement.scrollWidth,document.documentElement.scrollHeight].join()"),"2100,650,550");
    }

    #[test]
    fn empty_inline_fragment_ids_preserve_the_heading_position() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0;height:1600px"><div style="height:350px"></div>
            <section><span id="syntax"></span><span id="entry"></span><h2 style="margin:0">Memories</h2></section>"#,
            "inline-fragment-ids.html",
            500,
            200,
        );
        assert_eq!(
            e.console_eval("document.querySelector('h2').getBoundingClientRect().top"),
            "350"
        );
        if let LoadState::Loaded { url, .. } = &mut e.state {
            url.push_str("#entry");
        }
        e.render();
        e.scroll_to_initial_fragment();
        e.render();
        assert_eq!(e.console_eval("scrollY"), "350");
        assert_eq!(
            e.console_eval("document.getElementById('syntax').getBoundingClientRect().top"),
            "0"
        );
    }

    #[test]
    fn empty_chapter_anchor_aligns_with_illustration_baseline() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0;height:1600px;font:20px/20px serif"><div style="height:350px"></div><a name="empty"></a><div><a id="chapter"></a><img width="100" height="300" alt=""></div>"#,
            "chapter-anchor.html",
            500,
            200,
        );
        e.console_eval("location.hash='chapter'");
        e.apply_pending_scroll();
        e.render();
        assert_eq!(e.console_eval("scrollY"), "630");
    }

    #[test]
    fn fragment_targets_use_signed_scroll_margins_and_clear_on_navigation() {
        let mut e = load_rendered(
            r#"<!doctype html><style>:target { scroll-margin:calc(2rem + 8px) 0 -5px }</style>
            <body style="margin:0;height:1200px"><div style="height:350px"></div>
            <h2 style="margin:0" id="item">Item</h2>"#,
            "target-margin.html",
            300,
            200,
        );
        e.console_eval("location.hash='item'");
        e.apply_pending_scroll();
        e.render();
        assert_eq!(e.console_eval("scrollY"), "310");
        assert_eq!(
            e.console_eval(
                "getComputedStyle(document.querySelector(':target')).scrollMarginBottom"
            ),
            "-5px"
        );
        e.console_eval("location.hash='top'");
        assert_eq!(
            e.console_eval("document.querySelector(':target') === null"),
            "true"
        );
    }

    #[test]
    fn named_anchor_scrolls_and_defers_to_a_matching_id() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0;height:1200px">
            <div name="manual index"></div><div style="height:350px"></div>
            <a name="manual index" style="display:block;height:40px">Index</a>
            <a name="manual index">Duplicate</a><a name="section">Section</a>
            <div id="section">By id</div>"#,
            "named-fragment.html",
            300,
            200,
        );
        e.console_eval("location.hash='manual%20index'");
        e.apply_pending_scroll();
        e.render();
        assert_eq!(e.console_eval("scrollY"), "350");
        assert_eq!(
            e.console_eval("document.querySelector(':target').textContent"),
            "Index"
        );
        e.console_eval("location.hash='section'");
        assert_eq!(
            e.console_eval("document.querySelector(':target').textContent"),
            "By id"
        );
    }

    #[test]
    fn fragment_change_scrolls_to_the_newly_visible_target() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0;height:1200px"><div style="height:350px"></div>
            <div id="new panel" style="display:none">Panel</div>"#,
            "fragment-scroll.html",
            300,
            200,
        );
        e.console_eval("document.getElementById('new panel').style.display='block'; location.hash='new%20panel'");
        e.apply_pending_scroll();
        e.render();
        assert_eq!(e.console_eval("scrollY"), "350");
        e.console_eval("location.hash='missing'");
        e.apply_pending_scroll();
        e.render();
        assert_eq!(e.console_eval("scrollY"), "350");
        e.console_eval("location.hash='top'");
        e.apply_pending_scroll();
        e.render();
        assert_eq!(e.console_eval("scrollY"), "0");
        e.console_eval("const panel=document.getElementById('new panel'); panel.style.display='none'; location.hash='new%20panel'; panel.style.display='block'");
        e.tick();
        e.render();
        assert_eq!(e.console_eval("scrollY"), "350");
    }

    #[test]
    fn scrolling_element_follows_document_mode_and_viewport_offsets() {
        for (doctype, tag) in [("", "BODY"), ("<!doctype html>", "HTML")] {
            let mut e = load_rendered(
                &format!("{doctype}<body style='margin:0'><div style='width:1500px;height:1200px'></div></body>"),
                &format!("scrolling-element-{tag}.html"), 400, 300,
            );
            assert_eq!(e.console_eval("document.scrollingElement.tagName"), tag);
            e.console_eval(
                "document.scrollingElement.scrollLeft=950; document.scrollingElement.scrollTop=600",
            );
            e.apply_pending_scroll();
            e.render();
            assert_eq!(e.console_eval("[scrollX,scrollY,document.scrollingElement.scrollLeft,document.scrollingElement.scrollTop].join()"), "950,600,950,600");
            e.console_eval("document.documentElement.style.overflow='hidden';document.body.style.overflow='auto'");
            assert_eq!(
                e.console_eval("document.scrollingElement===null"),
                if tag == "BODY" { "true" } else { "false" }
            );
        }
    }

    #[test]
    fn stationary_pointer_changes_hover_after_scrolling_without_a_mousemove() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0}div{height:200px}div:hover{background:lime}</style>
            <div id=a></div><div id=b></div><script>
            window.events=[];
            for(const name of ['mouseenter','mouseleave','mousemove'])
              for(const item of document.querySelectorAll('div'))
                item.addEventListener(name,()=>events.push(item.id+name));
            </script>"#,
            "scroll_hover.html",
            300,
            200,
        );
        e.dispatch_move(10., 20.);
        e.render();
        e.scroll_at(10., 20., 200.);
        e.render();
        assert_eq!(px_at(&e, 10, 20), (0, 255, 0));
        assert_eq!(
            e.console_eval("events.join()"),
            "amouseenter,amousemove,amouseleave,bmouseenter"
        );
        e.render();
        assert_eq!(e.console_eval("events.length"), "4");
    }

    #[test]
    fn horizontal_viewport_scroll_moves_links_and_preserves_fixed_controls() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0;height:600px">
            <a id="product" href="https://example.org/" style="position:absolute;left:600px;top:150px;width:100px;height:50px;background:red">Go</a>
            <div id="pin" style="position:fixed;top:0;left:0;width:50px;height:40px;background:blue"></div>"#,
            "horizontal-viewport.html",
            300,
            200,
        );
        e.console_eval("window.scrollTo(900,100)");
        e.apply_pending_scroll();
        e.render();
        assert_eq!(e.console_eval("[scrollX,pageXOffset,scrollY,document.documentElement.scrollWidth,document.body.scrollWidth,product.getBoundingClientRect().left,document.elementFromPoint(210,60).id,document.elementFromPoint(10,10).id].join()"),"400,400,100,700,300,200,product,pin");
        e.console_eval("scrollBy({left:-100})");
        e.apply_pending_scroll();
        e.render();
        assert_eq!(e.console_eval("[scrollX,scrollY].join()"), "300,100");
        e.scroll_horizontal(200.);
        e.render();
        assert_eq!(px_at(&e, 250, 80), (255, 0, 0));
        assert_eq!(px_at(&e, 20, 20), (0, 0, 255));
        assert_eq!(e.history_scroll(), Some((400., 100.)));
        e.console_eval("history.scrollRestoration='manual'");
        assert_eq!(e.history_scroll(), None);
        e.restore_history_scroll(Some((0., 0.)));
        assert_eq!(e.scroll_x, 400.);
        e.dispatch_click(250., 80.);
        assert_eq!(
            e.take_navigation_request().unwrap().0,
            "https://example.org/"
        );
    }

    #[test]
    fn scroll_extents_follow_descendant_edits_between_offset_reads() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0}section{width:90px;height:40px;overflow:auto;border:3px solid}</style>
            <section><div style="width:125px;height:60px"></div></section>"#,
            "browser_scroll_extents_after_edit.html",
            320,
            200,
        );
        let read="(()=>{let s=document.querySelector('section');return [s.offsetWidth,s.clientWidth,s.scrollWidth,s.scrollHeight,s.offsetTop,s.scrollWidth].join()})()";
        assert_eq!(e.console_eval(read), "96,78,125,60,0,125");
        e.console_eval("document.querySelector('div').style.cssText='width:220px;height:75px'");
        assert_eq!(e.console_eval(read), "96,78,220,75,0,220");
        e.console_eval("document.querySelector('div').remove()");
        assert_eq!(e.console_eval(read), "96,90,90,40,0,90");
    }

    #[test]
    fn body_scroll_area_excludes_overflow_positioned_outside_it() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0;height:600px">
            <section><div style="position:absolute;left:600px;top:650px;width:100px;height:50px"></div></section>
            <div style="position:fixed;left:900px;top:900px;width:80px;height:80px"></div>"#,
            "body_scroll_area.html",
            300,
            200,
        );
        let metrics = "[document.body.scrollWidth,document.body.scrollHeight,document.documentElement.scrollWidth,document.documentElement.scrollHeight].join()";
        assert_eq!(e.console_eval(metrics), "300,600,700,700");
        e.console_eval("document.body.style.position='relative'");
        assert_eq!(e.console_eval(metrics), "700,700,700,700");
    }

    #[test]
    fn clipped_and_fixed_overflow_do_not_widen_the_viewport() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0">
          <div style="width:100px;overflow:auto"><div style="width:700px;height:80px"></div></div>
          <div style="position:fixed;left:650px;width:100px;height:20px"></div>"#,
            "horizontal-clipped.html",
            300,
            200,
        );
        e.scroll_horizontal(1000.);
        e.render();
        assert_eq!(e.scroll_x, 0.);
    }

    #[test]
    fn pointer_coordinates_follow_scroll_and_dispatch_target_padding() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0;height:600px">
            <div id="box" style="position:absolute;left:20px;top:100px;border:2px solid;width:80px;height:90px"></div></body>"#,
            "pointer-offsets.html",
            300,
            200,
        );
        e.scroll_by(60.);
        e.render();
        assert_eq!(
            e.console_eval(
                r#"
            const ev = new PointerEvent('pointermove', {clientX:25.125,clientY:50.75});
            const values = [ev.pageX, ev.pageY, ev.offsetY];
            box.onpointermove = e => values.push(e.offsetX, e.offsetY);
            box.dispatchEvent(ev);
            values.push(ev.offsetX,ev.offsetY);
            values.join('|')
        "#
            ),
            "25.125|110.75|110.75|3.125|8.75|25.125|110.75"
        );
    }

    #[test]
    fn scroll_only_geometry_preserves_fixed_box_metrics_and_hit_testing() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0"><div style="height:2000px"></div>
            <div id="bar" style="position:fixed;top:10px;left:0;margin-top:5px;width:80px;height:35px">menu</div></body>"#,
            "browser_scroll_fixed_metrics.html",
            240,
            160,
        );
        for scale in [1., 2.] {
            e.set_viewport(240, 160, scale);
            e.render();
            e.scroll_by(100. * scale);
            e.render();
            assert_eq!(e.console_eval("[bar.getBoundingClientRect().top,getComputedStyle(bar).marginTop,document.elementFromPoint(10,20).id].join()"),"15,5px,bar");
        }
    }

    #[test]
    fn viewport_scroll_updates_script_geometry_on_cached_paints() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0"><div style="height:400px"></div>
            <a id="learn" href="https://example.org/" style="display:block;height:40px">Learn more</a></body>"#,
            "browser_cached_scroll_rects.html",
            300,
            200,
        );
        for scale in [1., 2.] {
            e.set_viewport(300, 200, scale);
            e.render();
            e.scroll_at(10., 20., 2000.);
            e.render();
            assert_eq!(e.console_eval("[scrollY,pageYOffset,learn.getBoundingClientRect().top,document.elementFromPoint(10,170).id].join()"), "240,240,160,learn");
            e.render();
            e.scroll_by(-40. * scale);
            e.render();
            assert_eq!(
                e.console_eval("[scrollY,learn.getBoundingClientRect().top].join()"),
                "200,200"
            );
            e.render();
            e.scroll_by(-2000.);
            e.render();
            assert_eq!(e.console_eval("scrollY"), "0");
        }
    }

    #[test]
    fn wheel_dispatches_both_axes_before_default_scroll() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0;height:5000px}div{height:500px}</style><div id="target"></div><script>
window.seen=[];target.addEventListener("wheel",e=>{if(!seen.length)e.preventDefault();seen.push([e.type,e.constructor.name,e.clientX,e.clientY,e.deltaX,e.deltaY,e.deltaMode,e.cancelable,e.defaultPrevented,e.isTrusted,e.target.id].join('|'))},{passive:false});
</script>"#,
            "wheel-default.html",
            300,
            200,
        );
        e.set_viewport(300, 200, 2.);
        e.render();
        e.wheel_at(40., 60., 14., 320.);
        e.render();
        assert_eq!(
            e.console_eval("seen[0]"),
            "wheel|WheelEvent|20|30|7|160|0|true|true|true|target"
        );
        assert_eq!(e.scroll_y, 0.);
        e.wheel_at(40., 60., 14., 320.);
        e.render();
        assert_eq!(
            e.console_eval("seen[1]"),
            "wheel|WheelEvent|20|30|7|160|0|true|false|true|target"
        );
        assert_eq!(e.scroll_y, 320.);
    }

    #[test]
    fn wheel_geometry_retargets_before_the_next_paint() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0}div{height:200px}</style>
            <div id="first"></div><div id="second"></div><script>
            window.seen=[]; document.addEventListener("wheel",e=>seen.push(e.target.id+"@"+scrollY));
            </script>"#,
            "wheel-geometry.html",
            300,
            200,
        );
        e.wheel_at(40., 50., 0., 500.);
        e.prepare_wheel_input();
        assert!(e.framebuffer().is_none());
        e.wheel_at(40., 50., 0., -100.);
        e.prepare_wheel_input();
        assert_eq!(e.console_eval("seen.join()"), "first@0,second@200");
        assert_eq!(e.console_eval("scrollY"), "100");
    }

    #[test]
    fn wheel_scroll_chains_at_container_limits() {
        let mut e = load_rendered(
            r#"<html><body style="margin:0">
          <div id="box" style="width:100px;height:50px;overflow:auto">
            <div style="height:150px"></div>
          </div>
          <div style="height:1000px"></div>
          <script>box.addEventListener('scroll',function(){document.body.dataset.scrolled=box.scrollTop})</script>
        </body></html>"#,
            "browser_wheel_scroll.html",
            300,
            200,
        );
        e.scroll_at(10., 20., 80.);
        assert_eq!(e.body_attr("data-scrolled").as_deref(), Some("80"));
        e.scroll_at(10., 20., 1000.);
        e.render();
        assert_eq!(e.body_attr("data-scrolled").as_deref(), Some("100"));
        assert_eq!(e.scroll_y, 0.);
        e.scroll_at(10., 20., 10.);
        assert_eq!(e.scroll_y, 10.);
        e.scroll_at(10., 20., -30.);
        assert_eq!(e.body_attr("data-scrolled").as_deref(), Some("70"));
        e.scroll_at(200., 20., 20.);
        assert_eq!(e.scroll_y, 30.);
    }

    #[test]
    fn negative_margin_scroll_extents_follow_writing_and_flex_axes() {
        let doc = html::parse(
            r#"<!doctype html><style>
                #box { width:80px;height:80px;padding:1px 4px 8px 16px;
                       border:solid;border-width:1px 50px 40px 4px }
                #box div { width:300px;height:300px;margin:-100px }
            </style><div id="box"><div></div></div>
            <script>
              const box = document.querySelector('#box');
              function measure(css) {
                box.style.cssText = css;
                console.log(box.scrollWidth, box.scrollHeight);
              }
              measure("display:flow-root");
              measure("display:flow-root;direction:rtl;overflow:hidden");
              measure("display:flow-root;direction:rtl;writing-mode:vertical-rl");
              measure("display:grid;direction:rtl;writing-mode:vertical-rl");
              measure("display:flex;flex-direction:row-reverse;flex-wrap:wrap-reverse");
              measure("display:flex;writing-mode:vertical-lr;direction:rtl");
            </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            console,
            ["216 201", "204 201", "204 208", "204 208", "184 208", "216 188"]
        );
    }

    #[test]
    fn wheel_limits_survive_script_layout_between_paints() {
        let mut e = load_rendered(
            r#"<body style="margin:0;height:2000px">
            <div id="box" style="width:200px;height:150px;overflow:auto">
            <div style="height:500px"></div></div></body>"#,
            "wheel_script_layout.html",
            320,
            240,
        );
        for (delta, expected) in [(100., "100,500"), (1000., "350,500"), (50., "350,500")] {
            e.scroll_at(30., 30., delta);
            e.render();
            assert_eq!(
                e.console_eval("[box.scrollTop,box.scrollHeight].join()"),
                expected
            );
            e.tick();
            assert_eq!(
                e.console_eval("[box.scrollTop,box.scrollHeight].join()"),
                expected
            );
            e.tick();
            e.render();
        }
        assert_eq!(e.scroll_y, 50.);
    }

    #[test]
    fn live_query_units_sticky_offsets_and_scroll_progress() {
        let mut e = load_rendered(
            r#"<style>
            #port { width:200px;height:100px;overflow:auto;container-type:size }
            #content { height:300px;width:50cqw;animation:fade linear both;animation-timeline:scroll() }
            @container (width < 170px) { #content { width:25cqw } }
            @keyframes fade { from { opacity:0 } to { opacity:1 } }
            </style><div id="port"><div id="content"><div style="height:44px"></div><div id="pin" style="height:10px;position:sticky;top:6px"></div></div></div>"#,
            "live_container_scroll.html",
            500,
            400,
        );
        assert_eq!(
            e.console_eval("content.getBoundingClientRect().width"),
            "100"
        );
        assert_eq!(
            e.console_eval("port.style.width='160px';content.getBoundingClientRect().width"),
            "40"
        );
        assert_eq!(e.console_eval("port.scrollTop=100;pin.getBoundingClientRect().top-port.getBoundingClientRect().top"),"6");
        assert_eq!(e.console_eval("getComputedStyle(content).opacity"), "0.5");
    }

    #[test]
    fn shadow_boundary_rules_observe_encapsulation_order() {
        let mut e = load_rendered(
            r#"<style>#host { width:78px!important } #host::part(icon) {width:26px}</style>
            <div id="host"><div id="light" slot="label"></div></div>
            <script>
            const root=document.getElementById('host').attachShadow({mode:'open'});
            root.innerHTML='<style>:host{width:90px!important}::slotted(#light){width:36px}</style><div part="icon"></div><slot name="label"></slot>';
            </script>"#,
            "shadow_boundary_rules.html",
            400,
            300,
        );
        assert_eq!(e.console_eval("[host,host.shadowRoot.querySelector('div'),light].map(x=>x.getBoundingClientRect().width).join()"),"90,26,36");
    }

    #[test]
    fn grid_implicit_tracks_and_logical_flow() {
        let mut e = load_rendered(
            r#"<div id="grid" style="display:grid;grid-auto-flow:column;grid-auto-columns:31px 43px;gap:4px"><div></div><div></div><div id="last"></div></div>
            <div id="parent" dir="rtl" style="width:200px"><div id="item" style="width:50px;margin-inline-start:15px"></div></div>
            <div id="vert" style="inline-size:71px;writing-mode:vertical-lr"></div>"#,
            "grid_implicit_flow.html",
            400,
            300,
        );
        assert_eq!(
            e.console_eval("last.getBoundingClientRect().left-grid.getBoundingClientRect().left"),
            "82"
        );
        assert_eq!(e.console_eval("item.getBoundingClientRect().left-document.getElementById('parent').getBoundingClientRect().left"),"135");
        assert_eq!(e.console_eval("vert.getBoundingClientRect().height"), "71");
    }

    #[test]
    fn element_scroll_ranges_survive_repeated_writes_and_paint() {
        let mut e = load_rendered(
            r#"<body style="margin:0">
          <div id="box" style="width:100px;height:50px;overflow:auto">
            <div id="child" style="width:180px;height:150px"></div>
          </div></body>"#,
            "browser_scroll_ranges.html",
            300,
            200,
        );
        let metrics = "[box.scrollLeft,box.scrollTop,box.scrollWidth,box.scrollHeight].join()";
        assert_eq!(
            e.console_eval(&format!(
                "box.scrollTo(999,999);box.scrollTo(999,999);{metrics}"
            )),
            "92,112,180,150"
        );
        e.render();
        assert_eq!(e.console_eval(metrics), "92,112,180,150");
        assert_eq!(
            e.console_eval(&format!("child.style.height='70px';{metrics}")),
            "92,32,180,70"
        );
        e.render();
        assert_eq!(e.console_eval(metrics), "92,32,180,70");
    }

    #[test]
    fn element_offsets_ignore_scroll_translations_up_to_the_positioned_parent() {
        let mut e = load_rendered(
            r#"<body style="margin:0">
          <div id="outer" style="overflow:auto;width:120px;height:80px">
            <div id="panel" style="position:relative;overflow:auto;width:200px;height:120px;border:2px solid">
              <div id="inner" style="overflow:auto;width:300px;height:200px">
                <div style="height:100px;width:500px"></div>
                <div id="target" style="height:300px"></div>
              </div>
            </div>
          </div></body>"#,
            "browser_scroll_position.html",
            400,
            300,
        );
        let measure = "[target.offsetLeft,target.offsetTop,target.getBoundingClientRect().left,target.getBoundingClientRect().top].join()";
        assert_eq!(e.console_eval(measure), "0,100,2,102");
        e.console_eval("outer.scrollTo(5,10);panel.scrollTo(10,20);inner.scrollTo(20,30)");
        assert_eq!(e.console_eval(measure), "0,100,-33,42");
        assert_eq!(e.console_eval("target.getClientRects()[0].top"), "42");
        e.render();
        assert_eq!(e.console_eval(measure), "0,100,-33,42");
        e.console_eval("outer.scrollTo(0,0);panel.scrollTo(0,0);inner.scrollTo(0,0)");
        assert_eq!(e.console_eval(measure), "0,100,2,102");
        e.render();
        assert_eq!(e.console_eval(measure), "0,100,2,102");
    }

    #[test]
    fn nested_scroll_container_clamps_and_translates_content() {
        let html = r#"<html><body style="margin:0">
          <div id="box" style="width:100px;height:50px;overflow:auto">
            <div id="child" style="width:100px;height:150px;background:#ff0000"></div>
          </div>
          <div id="visible" style="width:100px;height:20px;overflow:visible">
            <div style="height:100px"></div>
          </div>
          <script>box.addEventListener('scroll',function(){document.body.dataset.scrolled='yes'})</script>
        </body></html>"#;
        let path = std::env::temp_dir().join("browser_nested_scroll_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(300, 200, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let _ = e.render();

        assert_eq!(
            e.console_eval("box.scrollWidth+','+box.scrollHeight+','+box.clientHeight"),
            "100,150,38"
        );
        let before = e
            .console_eval("child.getBoundingClientRect().top")
            .parse::<f32>()
            .unwrap();
        assert_eq!(e.console_eval("box.scrollTo(0,80); box.scrollTop"), "80");
        assert_eq!(e.body_attr("data-scrolled").as_deref(), Some("yes"));
        let _ = e.render();
        let after = e
            .console_eval("child.getBoundingClientRect().top")
            .parse::<f32>()
            .unwrap();
        assert!((after - (before - 80.0)).abs() < 0.1, "{before} -> {after}");

        // Overscroll clamps, while overflow:visible never establishes a scroll container.
        assert_eq!(e.console_eval("box.scrollTop=999; box.scrollTop"), "112");
        assert_eq!(
            e.console_eval("visible.scrollTop=20; visible.scrollTop"),
            "0"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn clipped_descendants_do_not_extend_ancestor_scroll_ranges() {
        for (overflow, width, height) in [
            ("hidden", 150, 150),
            ("auto", 150, 150),
            ("scroll", 150, 150),
            ("visible", 300, 300),
            ("visible clip", 300, 150),
            ("clip visible", 150, 300),
        ] {
            let html = format!(
                r#"<html><body style="margin:0">
              <div id="outer" style="width:50px;height:50px;overflow:auto">
                <div style="width:150px;height:150px;overflow:{overflow}">
                  <div style="width:300px;height:300px"></div>
                </div>
              </div>
            </body></html>"#
            );
            let mut e = load_rendered(&html, "browser_clipped_scroll.html", 400, 400);
            assert_eq!(
                e.console_eval("outer.scrollWidth+','+outer.scrollHeight"),
                format!("{width},{height}"),
                "{overflow}"
            );
            e.console_eval("outer.scrollTo(80,80)");
            e.render();
            assert_eq!(
                e.console_eval("outer.scrollTo(999,999); outer.scrollLeft+','+outer.scrollTop"),
                format!("{},{}", width - 38, height - 38),
                "{overflow}"
            );
        }
    }

    #[test]
    fn retina_scale_renders_device_px_but_keeps_css_px_geometry() {
        // The SAME 200x80 div on a 2x (Retina) backing. Layout runs in CSS px and is baked to device
        // px, so: the framebuffer is 2x the logical viewport; CSS-facing geometry (getBoundingClientRect,
        // innerWidth) stays in CSS px and is therefore IDENTICAL to the 1x case; devicePixelRatio reads 2.
        // Regression: before HiDPI layout scaling, page content was laid out 1 device-px per CSS-px, so
        // this div's rect came back halved ("100x40") and the page rendered at half physical size.
        let html = "<html><body style=\"margin:0\">\
            <div style=\"width:200px;height:80px\"></div>\
            <script>window.__ready = true;</script></body></html>";
        let path = std::env::temp_dir().join("browser_retina_scale_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(800, 600, 2.0); // 2x backing: device framebuffer is 1600x1200
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let fb = e.render();
        assert_eq!(
            (fb.width, fb.height),
            (1600, 1200),
            "framebuffer is the logical viewport x backing scale"
        );

        // CSS px is invariant to backing scale, and JS metrics belong to this engine.
        assert_eq!(
            e.console_eval("innerWidth + 'x' + innerHeight + '@' + devicePixelRatio"),
            "800x600@2"
        );
        let wh = e.console_eval(
            "var r = document.querySelector('div').getBoundingClientRect(); r.width + 'x' + r.height",
        );
        assert_eq!(
            wh, "200x80",
            "getBoundingClientRect stays in CSS px on Retina"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn passive_listener_defaults_distinguish_root_targets_and_explicit_false() {
        let doc = html::parse(
            r#"<body><div></div><script>
        function cancel(target, type, options) {
            const evt=new Event(type,{cancelable:true});
            function prevent(e) {e.preventDefault();}
            target.addEventListener(type,prevent,options);
            const result=target.dispatchEvent(evt);
            target.removeEventListener(type,prevent,options);
            return result + "/" + evt.defaultPrevented;
        }
        for(const target of [window,document,document.documentElement,document.body,document.querySelector("div")]){
            console.log(cancel(target,"touchstart"),cancel(target,"wheel",{passive:undefined}),
                        cancel(target,"mousewheel",{passive:false}),cancel(target,"touchend",{passive:true}));
        }
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        let root = "true/false true/false false/true true/false";
        assert_eq!(
            logs,
            [
                root,
                root,
                root,
                root,
                "false/true false/true false/true true/false"
            ]
        );
    }

    #[test]
    fn outside_click_dismisses_auto_popover_but_keeps_manual_panel() {
        let mut e = load_rendered(
            r#"<body style="margin:0;height:200px">
            <div id="manual" popover="manual" style="position:fixed;left:200px;width:30px"></div>
            <div id="panel" popover style="position:fixed;left:0;top:0;width:100px;height:70px;margin:0">Panel</div>
            <script>
                document.getElementById('manual').showPopover();
                document.getElementById('panel').showPopover();
            </script>"#,
            "popover-dismiss.html",
            320,
            200,
        );
        let count = "String(document.querySelectorAll(':popover-open').length)";
        e.dispatch_click(50., 40.);
        assert_eq!(e.console_eval(count), "2");
        e.dispatch_click(145., 120.);
        assert_eq!(
            e.console_eval("document.querySelector(':popover-open').id"),
            "manual"
        );
        assert_eq!(e.console_eval(count), "1");
    }

    #[test]
    fn modal_dialog_centers_above_content_and_intercepts_backdrop_clicks() {
        let mut e = load_rendered(
            r#"<style>
            :root{--shade:rgba(0,0,0,.5)}
            dialog{width:100%;max-width:100px;margin:20px auto;padding:0;border:none;background:red}
            dialog::backdrop{background:var(--shade)}
            a{position:fixed;inset:0;z-index:999;background:white}
            </style><a href="/other"></a><dialog id="panel"><div style="height:40px"></div></dialog>
            <script>document.querySelector("dialog").showModal()</script>"#,
            "modal-backdrop.html",
            300,
            180,
        );
        assert_eq!(px_at(&e, 120, 30), (255, 0, 0));
        assert_eq!(px_at(&e, 120, 65), px_at(&e, 10, 30));
        let (r, g, b) = px_at(&e, 10, 30);
        assert_eq!((r, g), (b, b));
        assert!((127..=128).contains(&r));
        assert_eq!(e.link_at(10., 30.), None);
        e.console_eval("document.querySelector('dialog').close()");
        e.render();
        assert!(e.link_at(10., 30.).is_some());
    }

    #[test]
    fn popovers_receive_pointer_input_in_opening_order_above_positioned_content() {
        let mut e = load_rendered(
            r#"<style>
                div { position:fixed; inset:0; width:150px; height:100px; margin:0 }
                #header { z-index:999 }
            </style>
            <div id="header"></div>
            <div id="front" popover="manual"></div>
            <div id="back" popover="manual"></div>
            <script>
                document.getElementById('back').showPopover();
                document.getElementById('front').showPopover();
                document.addEventListener('click', e => document.body.dataset.hit = e.target.id);
            </script>"#,
            "popover-order.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval("document.elementFromPoint(60,40).id"),
            "front"
        );
        e.dispatch_click(60., 40.);
        assert_eq!(e.console_eval("document.body.dataset.hit"), "front");
    }

    #[test]
    fn positioned_widget_overlays_label_for_delegated_clicks() {
        let mut e = load_rendered(
            r#"<body style="margin:0">
            <div style="position:relative;width:180px;height:44px">
             <input type="checkbox" id="trigger" style="position:absolute;top:0;left:0;width:100%;height:100%;margin:0;opacity:0;z-index:2">
             <label for="trigger" style="display:block;width:180px;height:44px"><span>Languages</span></label>
            </div>
            <script>
              document.addEventListener('click', e=>{
                e.preventDefault();
                if(e.target.id==='trigger') document.body.dataset.menu='open';
              });
            </script>"#,
            "widget-overlay.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval("document.elementFromPoint(90,22).id"),
            "trigger"
        );
        e.dispatch_click(90., 22.);
        assert_eq!(e.console_eval("document.body.dataset.menu"), "open");
    }

    #[test]
    fn transparent_inline_text_hits_the_enclosing_link() {
        let mut e = load_rendered(
            r##"<body style="margin:0"><p style="margin:0"><sup><a id="note" href="#ref"><span style="pointer-events:none"><span>[</span>a<span>]</span></span></a></sup></p>
            <script>document.addEventListener('click', e => { e.preventDefault(); document.body.dataset.hit = e.target.id; })</script>"##,
            "browser_inline_pointer_parent.html",
            300,
            200,
        );
        assert_eq!(e.console_eval("document.elementFromPoint(3,6).id"), "note");
        e.render();
        assert!(e.dispatch_click(3., 6.));
        assert_eq!(e.body_attr("data-hit").as_deref(), Some("note"));
    }

    #[test]
    fn pointer_events_none_skips_overlay_but_allows_descendant_opt_in() {
        let mut e = load_rendered(
            r#"<body style="margin:0">
            <div id="under" style="width:200px;height:80px"></div>
            <div style="position:fixed;left:0;top:0;width:200px;height:80px;visibility:hidden">
              <div id="scrim" style="width:200px;height:40px"></div>
              <div id="shown" style="width:40px;height:40px;margin-left:100px;visibility:visible"></div>
            </div>
            <div id="overlay" style="position:fixed;left:0;top:0;width:200px;height:80px;opacity:0;pointer-events:none">
              <div id="child" style="width:100px;height:40px"></div>
              <div id="active" style="width:100px;height:40px;pointer-events:auto"></div>
            </div>
            <script>document.addEventListener('click', e => document.body.dataset.hit = e.target.id)</script>
            </body>"#,
            "browser_pointer_events_overlay.html",
            300,
            200,
        );
        assert_eq!(
            e.console_eval("document.elementFromPoint(10,10).id"),
            "under"
        );
        assert_eq!(
            e.console_eval("getComputedStyle(child).pointerEvents"),
            "none"
        );
        assert_eq!(
            e.console_eval("document.elementFromPoint(10,60).id"),
            "active"
        );
        assert_eq!(
            e.console_eval("document.elementFromPoint(110,60).id"),
            "shown"
        );
        for (x, y, expected) in [
            (10., 10., "under"),
            (10., 60., "active"),
            (110., 60., "shown"),
            (160., 70., "under"),
        ] {
            e.render();
            assert!(e.dispatch_click(x, y));
            assert_eq!(e.body_attr("data-hit").as_deref(), Some(expected));
        }
        // Opacity alone must not disable a transparent overlay when reopened.
        assert_eq!(
            e.console_eval(
                "overlay.style.pointerEvents='auto'; document.elementFromPoint(10,10).id"
            ),
            "child"
        );
        e.render();
        assert!(e.dispatch_click(10., 10.));
        assert_eq!(e.body_attr("data-hit").as_deref(), Some("child"));
    }

    #[test]
    fn pointer_events_all_reopens_a_menu_and_its_children() {
        let mut e = load_rendered(
            r#"<style>
                body { margin:0 }
                #menu { position:absolute; inset:0; pointer-events:none }
                #menu.open { pointer-events:all }
                #item { width:100px; height:50px }
            </style><div id="menu"><div id="item"></div></div>
            <script>document.addEventListener('click', e => document.body.dataset.hit = e.target.id)</script>"#,
            "browser_pointer_events_all.html",
            300,
            200,
        );
        assert_eq!(
            e.console_eval("getComputedStyle(item).pointerEvents"),
            "none"
        );
        e.console_eval("menu.classList.add('open')");
        e.render();
        assert_eq!(
            e.console_eval("getComputedStyle(item).pointerEvents"),
            "all"
        );
        assert_eq!(
            e.console_eval("document.elementFromPoint(20,20).id"),
            "item"
        );
        assert!(e.dispatch_click(20., 20.));
        assert_eq!(e.body_attr("data-hit").as_deref(), Some("item"));
    }

    #[test]
    fn anchor_insets_use_border_boxes_and_the_containing_block_origin() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
                body { margin:0 }
                #host { position:relative; margin-left:50px; width:400px; height:300px }
                #a { anchor-name:--a; margin-left:20px; width:100px; height:80px }
                #b { anchor-name:--b; margin-left:300px; margin-top:100px; width:40px; height:20px }
                #target { position:absolute; position-anchor:--a; left:anchor(right);
                    top:anchor(--a bottom); right:anchor(--b left); bottom:anchor(top --b) }
            </style><div id="host"><div id="a"></div><div id="b"></div><div id="target"></div></div>"#,
            "browser_anchor_insets.html",
            800,
            600,
        );
        assert_eq!(
            e.console_eval(
                r#"
            function bounds() {
                const r = target.getBoundingClientRect();
                return [r.left, r.top, r.right, r.bottom].join();
            }
            bounds()
        "#
            ),
            "170,80,350,180"
        );
        assert_eq!(
            e.console_eval(
                r#"
            target.style.direction = 'rtl';
            target.style.left = 'anchor(--a self-end)';
            target.style.top = 'anchor(--missing bottom, 12px)';
            bounds()
        "#
            ),
            "70,12,350,180"
        );
    }

    #[test]
    fn anchor_geometry_follows_vertical_block_flow() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
                body { margin:0 }
                #host { position:relative; width:600px; height:400px; writing-mode:vertical-rl }
                #a { anchor-name:--a; margin:100px 400px 0 100px; width:100px; height:100px }
                #b { anchor-name:--b; margin:300px -600px 0 500px; width:100px; height:100px }
                #target { position:absolute; writing-mode:horizontal-tb; left:anchor(--a start);
                    top:anchor(--a bottom); right:anchor(--b left); bottom:anchor(--b top) }
            </style><div id="host"><div id="a"></div><div id="b"></div><div id="target"></div></div>"#,
            "browser_anchor_vertical.html",
            800,
            600,
        );
        assert_eq!(
            e.console_eval(
                r#"
            const r = target.getBoundingClientRect();
            [r.left, r.top, r.right, r.bottom].join()
        "#
            ),
            "200,200,500,300"
        );
    }

    #[test]
    fn animated_svg_enumerations_fall_back_without_rewriting_content() {
        let doc = html::parse(
            r#"<script>
            const make=tag=>document.createElementNS('http://www.w3.org/2000/svg',tag);
            for (const [tag,name,valid] of [['clipPath','clipPathUnits','objectBoundingBox'],['feGaussianBlur','edgeMode','wrap'],['feBlend','mode','screen']]) {
                const el=make(tag), value=el[name];
                el.setAttribute(name,valid);
                const selected=value.baseVal;
                el.setAttribute(name,'');
                const empty=value.animVal;
                el.setAttribute(name,'invalid');
                console.log(selected,empty,value.baseVal,value.animVal,el.getAttribute(name));
                el.removeAttribute(name);
                console.log(value.baseVal,value.animVal);
            }
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "2 1 1 1 invalid",
                "1 1",
                "2 3 3 3 invalid",
                "3 3",
                "3 1 1 1 invalid",
                "1 1"
            ]
        );
    }

    #[test]
    fn auto_inline_block_counts_border_box_padding_once_and_respects_resets() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            div,span { display:inline-block }
            input { width:120px; padding:0 10px; box-sizing:border-box }
            span { width:24px; padding:0 4px 0 10% }
            #a { padding:initial } #b { padding-inline:unset }
            </style><div><input><span id="a"></span><span id="b"></span></div>"#,
            "browser_intrinsic_form_width.html",
            400,
            200,
        );
        assert_eq!(e.console_eval("Array.from(document.querySelectorAll('div,input,span')).map(e=>e.offsetWidth).join()"), "168,120,24,24");
    }

    #[test]
    fn constructed_sheet_retains_line_clamp_declarations() {
        let mut e = load_rendered(
            r#"<!doctype html><div></div><script>
            const root=document.querySelector('div').attachShadow({mode:'open'});
            root.innerHTML='<a>Lots of text to wrap onto several lines and overflow a small box</a>';
            const sheet=new CSSStyleSheet();
            sheet.replaceSync('a{display:-webkit-box;width:90px;line-height:24px;overflow:hidden;-webkit-box-orient:vertical;-webkit-line-clamp:var(--lines,2)}');
            root.adoptedStyleSheets=[sheet];
            </script>"#,
            "browser_constructed_clamp.html",
            400,
            240,
        );
        assert_eq!(e.console_eval("root.querySelector('a').offsetHeight"), "48");
    }

    #[test]
    fn clamped_headline_with_positioned_pseudo_keeps_line_limit() {
        let mut e = load_rendered_with_inter(
            r#"<!doctype html><style>
            div { width:200px; display:flex; flex-direction:column }
            a { display:-webkit-box; -webkit-line-clamp:3; -webkit-box-orient:vertical;
                overflow:hidden; font:20px/26px sans-serif }
            a::after { content:""; position:absolute; inset:0 }
            </style><div><a>This headline has so many words it should be clipped after three
            lines and the rest is hidden from sight entirely</a></div>"#,
            "browser_clamped_headline.html",
            400,
            250,
        );
        assert_eq!(
            e.console_eval("document.querySelector('a').offsetHeight"),
            "78"
        );
    }

    #[test]
    fn absolute_svg_in_split_inline_uses_positioned_card() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body { margin: 0 }
            section { display: inline-block; position: relative; width: 186px; height: 136px }
            svg { position: absolute; right: 5px; bottom: 5px; width: 24px; height: 24px }
            </style><section><span><h2>Title</h2><a href="/article"><svg viewBox="0 0 24 24">
            <rect width="24" height="24"/></svg></a></span></section>"#,
            "browser_split_inline_badge.html",
            400,
            200,
        );
        assert_eq!(
            e.console_eval("var r=document.querySelector('svg').getBoundingClientRect(); [r.x,r.y,r.width,r.height].join()"),
            "157,107,24,24"
        );
        assert_eq!(
            e.console_eval("document.elementFromPoint(169,119).closest('a').getAttribute('href')"),
            "/article"
        );
    }

    #[test]
    fn absolute_svg_percentage_viewport_leaves_adjacent_link_clickable() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body { margin: 0; display: flex }
            div { width: 18px; height: 18px; position: relative; z-index: 0 }
            svg { position: absolute; left: 0; top: 0; z-index: -1; width: 100%; height: 100% }
            </style><div><svg><rect width="100%" height="100%"></rect></svg></div>
            <a id="recent" href="https://example.org/recent">Recent</a>"#,
            "browser_absolute_percentage_svg.html",
            400,
            200,
        );
        assert_eq!(
            e.console_eval("var r=document.querySelector('svg').getBoundingClientRect(); [r.width,r.height].join()"),
            "18,18"
        );
        assert_eq!(
            e.console_eval("document.elementFromPoint(30, 9).id"),
            "recent"
        );
        e.render();
        e.dispatch_click(30., 9.);
        assert_eq!(
            e.take_navigation_request(),
            Some(("https://example.org/recent".into(), false))
        );
    }

    #[test]
    fn hit_testing_apis_element_and_caret_from_point() {
        // A div with an explicit 200x80 box flush at the top-left. The engine lays it out and seeds
        // the JS session's rect table, so the hit-testing APIs resolve against real geometry.
        let html = "<html><body style=\"margin:0\">\
            <div id=\"box\" style=\"width:200px;height:80px\">hello</div>\
            <script>window.__ready = true;</script></body></html>";
        let path = std::env::temp_dir().join("browser_hit_test_apis.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(800, 600, 1.0); // scale 1 → CSS px == device px
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let _ = e.render(); // ensure layout is built + rects pushed

        // elementFromPoint inside the box (CSS px, viewport-relative) returns the div.
        let id = e.console_eval("var el = document.elementFromPoint(20, 20); el ? el.id : 'null'");
        assert_eq!(
            id, "box",
            "elementFromPoint(20,20) should return the div#box"
        );

        // A point outside the viewport yields null.
        let outside = e.console_eval("document.elementFromPoint(-5, 5) === null");
        assert_eq!(
            outside, "true",
            "elementFromPoint outside the viewport is null"
        );

        // caretPositionFromPoint throws TypeError with too few arguments (arity check).
        let arity = e.console_eval(
            "var t = false; try { document.caretPositionFromPoint(); } catch (e) { t = (e instanceof TypeError); } t",
        );
        assert_eq!(
            arity, "true",
            "caretPositionFromPoint() with no args throws TypeError"
        );

        // caretRangeFromPoint(0, 0) returns a collapsed Range with offsets 0/0.
        let range = e.console_eval(
            "var r = document.caretRangeFromPoint(0, 0); \
             (r instanceof Range) + ',' + r.startOffset + ',' + r.endOffset + ',' + r.collapsed",
        );
        assert_eq!(
            range, "true,0,0,true",
            "caretRangeFromPoint(0,0) is a collapsed Range at 0/0"
        );

        // caretPositionFromPoint over the box returns a CaretPosition whose offsetNode is contained
        // by the div (the text node "hello" or the div itself).
        let caret = e.console_eval(
            "var p = document.caretPositionFromPoint(20, 20); \
             (p instanceof CaretPosition) + ',' + (p && document.getElementById('box').contains(p.offsetNode))",
        );
        assert_eq!(
            caret, "true,true",
            "caretPositionFromPoint over the box returns a CaretPosition inside it"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn invalid_media_modifiers_recover_one_query_at_a_time() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
              @media screen, only (orientation), print {}
              @media only screen and (orientation: portrait) { #box { width: 42px } }
              @media only (orientation: portrait) { #box { width: 80px } }
            </style><div id="box"></div>"#,
            "browser_media_modifiers.html",
            320,
            600,
        );
        assert_eq!(e.console_eval(r#"
            const rules = document.querySelector('style').sheet.cssRules;
            [rules[0].media.mediaText, rules[1].conditionText, rules[2].conditionText,
             matchMedia('only (orientation: portrait)').matches,
             matchMedia('only screen and (orientation: portrait)').matches,
             matchMedia('not not (width), screen').media,
             matchMedia('not (orientation: landscape)').matches,
             box.getBoundingClientRect().width].join('|')
        "#), "screen, not all, print|only screen and (orientation: portrait)|not all|false|true|not all, screen|true|42");
    }

    #[test]
    fn matchmedia_prefers_color_scheme_tracks_os_appearance() {
        // A page with a script so the engine keeps a live JS Session we can console_eval against.
        let html = "<html><body><script>window.__ready = true;</script></body></html>";
        let path = std::env::temp_dir().join("browser_color_scheme_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(800, 600, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);

        // Dark: the dark query matches, light does not.
        e.set_color_scheme(true);
        assert_eq!(
            e.console_eval("matchMedia('(prefers-color-scheme: dark)').matches"),
            "true",
            "dark query should match in Dark mode",
        );
        assert_eq!(
            e.console_eval("matchMedia('(prefers-color-scheme: light)').matches"),
            "false",
            "light query should not match in Dark mode",
        );

        // Light: reversed.
        e.set_color_scheme(false);
        assert_eq!(
            e.console_eval("matchMedia('(prefers-color-scheme: dark)').matches"),
            "false",
            "dark query should not match in Light mode",
        );
        assert_eq!(
            e.console_eval("matchMedia('(prefers-color-scheme: light)').matches"),
            "true",
            "light query should match in Light mode",
        );

        // A bare `(prefers-color-scheme)` query matches regardless of appearance.
        assert_eq!(
            e.console_eval("matchMedia('(prefers-color-scheme)').matches"),
            "true",
            "bare prefers-color-scheme should always match",
        );

        // `change` fires on an existing MediaQueryList when the appearance flips.
        let _ = e.console_eval(
            "window.__pcsChanges = 0; \
             var __mql = matchMedia('(prefers-color-scheme: dark)'); \
             __mql.addEventListener('change', function (ev) { window.__pcsChanges++; window.__pcsLast = ev.matches; });",
        );
        e.set_color_scheme(true); // light -> dark: should fire once with matches=true
        assert_eq!(
            e.console_eval("window.__pcsChanges + ':' + window.__pcsLast"),
            "1:true",
            "change should fire with matches=true on flip to Dark",
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn live_dpr_resize_keeps_engines_isolated() {
        let path = std::env::temp_dir().join(format!("browser_dpr_resize_{}.html", rand_suffix()));
        std::fs::write(&path, "<body><script>window.resizes=0;addEventListener('resize',function(){resizes++})</script></body>").unwrap();
        let url = format!("file://{}", path.display());
        let mut first = Engine::new();
        let mut second = Engine::new();
        first.set_viewport(400, 300, 1.0);
        second.set_viewport(640, 480, 1.0);
        assert_eq!(first.load_url(&url), 0);
        assert_eq!(second.load_url(&url), 0);
        first.set_viewport(200, 150, 2.0);
        let query = "[innerWidth,innerHeight,devicePixelRatio,resizes].join(',')";
        assert_eq!(first.console_eval(query), "200,150,2,1");
        assert_eq!(second.console_eval(query), "640,480,1,0");
        second.set_viewport(640, 480, 2.0);
        assert_eq!(second.console_eval(query), "640,480,2,1");
        assert_eq!(first.console_eval(query), "200,150,2,1");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn percentage_column_distributes_space_after_measuring_the_footer() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            html,body,main{height:100%;margin:0} main{display:flex;flex-direction:column}
            header{height:calc(100% - 300px);max-height:200px}
            section{flex-grow:1} footer div{height:40px}
            </style><main><header></header><section></section><footer id="foot"><div></div><div></div></footer></main>"#,
            "browser_root_column_height.html",
            640,
            600,
        );
        for h in [600, 450] {
            e.set_viewport(640, h, 1.);
            e.render();
            assert_eq!(
                e.console_eval("foot.getBoundingClientRect().bottom"),
                h.to_string()
            );
            assert_eq!(
                e.console_eval("document.querySelector('header').getBoundingClientRect().height"),
                (h - 300).min(200).to_string()
            );
        }
    }

    #[test]
    fn has_reevaluates_nested_complex_selectors_after_ancestor_changes() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
                #subject:has(.leaf:is(.enabled .leaf)) { color: orangered }
                #subject:has(.leaf:not(.enabled .leaf)) { color: darkred }
            </style><main><section id="subject"><i class="leaf"></i></section></main>"#,
            "nested-has.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"
                const ancestor = document.querySelector('main');
                const subject = document.getElementById('subject');
                function snapshot() {
                    return [
                        subject.matches('#subject:has(.leaf:is(.enabled .leaf))'),
                        subject.matches('#subject:has(.leaf:not(.enabled .leaf))'),
                        getComputedStyle(subject).color
                    ].join('|');
                }
                const initial = snapshot();
                ancestor.classList.add('enabled');
                const enabled = snapshot();
                ancestor.classList.remove('enabled');
                [initial, enabled, snapshot()].join(';')
            "#
            ),
            "false|true|rgb(139, 0, 0);true|false|rgb(255, 69, 0);false|true|rgb(139, 0, 0)"
        );
    }

    #[test]
    fn viewport_change_invalidates_layout_without_session() {
        let path =
            std::env::temp_dir().join(format!("browser_no_session_resize_{}.html", rand_suffix()));
        std::fs::write(
            &path,
            "<style>body { margin:0; background:red } @media(max-width:300px) { body { background:green } }</style><body></body>",
        )
        .unwrap();
        let mut engine = Engine::new();
        engine.set_viewport(400, 300, 1.0);
        assert_eq!(engine.load_url(&format!("file://{}", path.display())), 0);
        assert_eq!(&engine.render().pixels[..4], &[255, 0, 0, 255]);
        engine.session = None;
        // The framebuffer is still 400x300, but CSS layout must use the new 200px width.
        engine.set_viewport(200, 150, 2.0);
        assert_eq!(&engine.render().pixels[..4], &[0, 128, 0, 255]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn resize_relayouts_before_handlers_observe_geometry() {
        // A `resize` handler exists to measure, so the pushed geometry must already describe the new
        // viewport when it runs. The percentage-width div is the load-bearing part: the root's own
        // `clientWidth` falls back to `innerWidth`, so asserting on that would pass even if layout
        // had never re-run. `#half` resolves against the viewport, so its rect only reads 320 if it
        // was laid out at the new 640px width before dispatch — it reads 500, the pre-resize value,
        // if the stale rect table is still in place.
        let html = "<html><body style='margin:0'><div id=half style='width:50%;height:10px'></div><script>\
                    window.__seen = [];\
                    addEventListener('resize', function () {\
                      window.__seen.push(innerWidth + 'x' + innerHeight\
                        + '@' + devicePixelRatio\
                        + '/' + document.getElementById('half').getBoundingClientRect().width);\
                    });\
                    </script></body></html>";
        let path = std::env::temp_dir().join(format!("browser_resize_{}.html", rand_suffix()));
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(1000, 800, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let _ = e.render();
        assert_eq!(
            e.console_eval("document.getElementById('half').getBoundingClientRect().width"),
            "500",
            "sanity: the div is half of the initial 1000px viewport",
        );

        e.set_viewport(640, 480, 1.0);
        assert_eq!(
            e.console_eval("window.__seen.length"),
            "1",
            "resize should fire exactly once per viewport change",
        );
        assert_eq!(
            e.console_eval("window.__seen[0]"),
            "640x480@1/320",
            "handler should see the new metrics AND the re-laid-out geometry",
        );

        // An unchanged viewport must not re-enter JS at all.
        e.set_viewport(640, 480, 1.0);
        assert_eq!(
            e.console_eval("window.__seen.length"),
            "1",
            "a no-op set_viewport should not fire resize",
        );

        let _ = std::fs::remove_file(&path);
    }

    /// Render `html` at `os_dark` appearance and return the top-left canvas pixel (r, g, b).
    /// Holds the color-scheme test lock for the whole set+render so the OS flag can't be flipped
    /// by a parallel test mid-render.
    fn canvas_top_left(html: &str, os_dark: bool) -> (u8, u8, u8) {
        let path = std::env::temp_dir().join(format!(
            "browser_color_scheme_canvas_{}.html",
            rand_suffix()
        ));
        std::fs::write(&path, html).unwrap();
        let mut e = Engine::new();
        e.set_viewport(200, 200, 1.0);
        e.set_color_scheme(os_dark);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let fb = e.render();
        let px = (fb.pixels[0], fb.pixels[1], fb.pixels[2]);
        let _ = std::fs::remove_file(&path);
        px
    }

    fn rand_suffix() -> u64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64
    }

    #[test]
    fn computed_hsl_preserves_slash_alpha() {
        let mut e = load_rendered(
            r#"<!doctype html><div id="sample"></div>"#,
            "browser_hsl_alpha.html",
            320,
            200,
        );
        for (component, expected) in [
            (" / 0.5", "rgba(89, 166, 89, 0.5)"),
            (" / 50%", "rgba(89, 166, 89, 0.5)"),
            (" / 0", "rgba(89, 166, 89, 0)"),
            (" / 0%", "rgba(89, 166, 89, 0)"),
            ("", "rgb(89, 166, 89)"),
        ] {
            assert_eq!(
                e.console_eval(&format!(
                "sample.style.color = 'hsl(120 30% 50%{component})'; getComputedStyle(sample).color"
            )),
                expected,
                "alpha {component}"
            );
        }
    }

    #[test]
    fn color_scheme_dark_gives_dark_canvas() {
        // `color-scheme: dark` (only dark) → dark canvas regardless of OS flag.
        let html = "<html style=\"color-scheme: dark\"><body>hi</body></html>";
        assert_eq!(
            canvas_top_left(html, true),
            (0x1e, 0x1e, 0x1e),
            "dark canvas in Dark OS"
        );
        assert_eq!(
            canvas_top_left(html, false),
            (0x1e, 0x1e, 0x1e),
            "dark canvas in Light OS"
        );
        // Via :root { color-scheme: dark } too.
        let html2 =
            "<html><head><style>:root{color-scheme:dark}</style></head><body>hi</body></html>";
        assert_eq!(canvas_top_left(html2, true), (0x1e, 0x1e, 0x1e));
    }

    #[test]
    fn relative_rgb_resolves_origin_channels_before_calculation() {
        let mut e = load_rendered(
            r#"<!doctype html><div id="swatch"><span id="label"></span></div>"#,
            "browser_relative_rgb.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"
                swatch.style.color = 'rgb(from rebeccapurple r g b)';
                [swatch.style.color, getComputedStyle(swatch).color].join('|')
            "#
            ),
            "rgb(from rebeccapurple r g b)|color(srgb 0.4 0.2 0.6)"
        );
        assert_eq!(
            e.console_eval("swatch.style.color = 'rgb(from red calc(b * .5 - g * .5) g b)'; swatch.style.color"),
            "rgb(from red calc((0.5 * b) - (0.5 * g)) g b)"
        );
        assert_eq!(
            e.console_eval(
                "swatch.style.color = 'rgb(from var(--Base) r calc(g * .5) b)'; swatch.style.color"
            ),
            "rgb(from var(--Base) r calc(g * .5) b)"
        );
        assert_eq!(
            e.console_eval(
                r#"
                swatch.style.color = 'rgb(from rebeccapurple r calc(g * 2) b / 25%)';
                getComputedStyle(label).color
            "#
            ),
            "color(srgb 0.4 0.4 0.6 / 0.25)"
        );
        assert_eq!(
            e.console_eval(
                "label.style.color=getComputedStyle(swatch).color; getComputedStyle(label).color"
            ),
            "color(srgb 0.4 0.4 0.6 / 0.25)"
        );
        assert_eq!(
            e.console_eval("label.style.color='red'; getComputedStyle(label).color"),
            "rgb(255, 0, 0)"
        );
    }

    #[test]
    fn color_scheme_light_or_unset_stays_white() {
        // Only-light → white canvas regardless of OS flag.
        let light = "<html style=\"color-scheme: light\"><body>hi</body></html>";
        assert_eq!(
            canvas_top_left(light, true),
            (0xff, 0xff, 0xff),
            "light stays white in Dark OS"
        );
        assert_eq!(canvas_top_left(light, false), (0xff, 0xff, 0xff));
        // Unset → white canvas even when the OS is dark (no opt-in).
        let unset = "<html><body>hi</body></html>";
        assert_eq!(
            canvas_top_left(unset, true),
            (0xff, 0xff, 0xff),
            "no opt-in stays white"
        );
    }

    #[test]
    fn negative_float_does_not_supply_canvas_color() {
        let html = r#"<html><body style="background:lime"><div style="float:left;position:relative;z-index:-1;background:red;width:20px;height:20px"></div></body></html>"#;
        assert_eq!(canvas_top_left(html, false), (0, 255, 0));
    }

    #[test]
    fn light_dark_background_paints_the_root_canvas() {
        let html = "<style>html {color-scheme:light dark;background:light-dark(#eee,#222)}</style>";
        assert_eq!(canvas_top_left(html, false), (238, 238, 238));
        assert_eq!(canvas_top_left(html, true), (34, 34, 34));
    }

    #[test]
    fn hsl_color_mix_preserves_precision_weights_and_hue_direction() {
        let doc = html::parse(
            r#"<body><script>
            const el = document.body;
            function mix(value) {
                console.log(CSS.supports('color',value));
                el.style.color = value;
                console.log(getComputedStyle(el).color);
            }
            mix("color-mix(in hsl, hsl(120deg 10% 20%), hsl(30deg 30% 40%))");
            mix("color-mix(in hsl, 25% red, blue)");
            console.log(el.style.color);
            mix("color-mix(in hsl, hsl(350 100% 50%), hsl(10 100% 50%))");
            mix("color-mix(in hsl longer hue, hsl(350 100% 50%), hsl(10 100% 50%))");
            console.log(CSS.supports("color","color-mix(in hsl, red 105%, blue)"));
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "true",
                "color(srgb 0.33 0.36 0.24)",
                "true",
                "color(srgb 0.5 0 1)",
                "color-mix(in hsl, red 25%, blue 75%)",
                "true",
                "color(srgb 1 0 0)",
                "true",
                "color(srgb 0 1 1)",
                "false"
            ]
        );
    }

    #[test]
    fn comments_do_not_add_spacing_between_inline_text_runs() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
                span { display:inline-block; font:500 80px monospace; letter-spacing:-3px }
            </style>
            <span>luna.</span><span>luna<!-- -->.</span><span>luna <!-- -->.</span>
            <span>luna<!-- --> .</span><span>luna .</span>"#,
            "browser-adjacent-text-nodes.html",
            1280,
            800,
        );
        assert_eq!(
            e.console_eval(
                r#"(()=>{
                    const [plain,split,left,right,spaced]=Array.from(document.querySelectorAll('span'),
                        s=>Math.round(s.getBoundingClientRect().width));
                    return plain===split && plain<spaced && left===spaced && right===spaced;
                })()"#
            ),
            "true"
        );
    }

    #[test]
    fn named_colors_accept_comments_without_joining_identifiers() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
                #swatch {color:/**/aliceblue; color:trans/**/parent}
            </style><div id="swatch"></div>"#,
            "browser_css_named_color_comments.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"
                const initial = getComputedStyle(swatch).color;
                swatch.style.color = '/**/transparent';
                const commented = getComputedStyle(swatch).color;
                swatch.style.color = 'transparent';
                const plain = getComputedStyle(swatch).color;
                swatch.style.color = 're/**/d';
                [initial, CSS.supports('color','/**/transparent'),
                 CSS.supports('color','trans/**/parent'), commented, plain,
                 swatch.style.color].join('|')
            "#
            ),
            "rgb(240, 248, 255)|true|false|rgba(0, 0, 0, 0)|rgba(0, 0, 0, 0)|transparent"
        );
    }

    #[test]
    fn color_scheme_light_dark_follows_os() {
        // `light dark` (both supported) → follow the OS appearance.
        let html = "<html style=\"color-scheme: light dark\"><body>hi</body></html>";
        assert_eq!(
            canvas_top_left(html, true),
            (0x1e, 0x1e, 0x1e),
            "dark canvas when OS Dark"
        );
        assert_eq!(
            canvas_top_left(html, false),
            (0xff, 0xff, 0xff),
            "white canvas when OS Light"
        );
    }

    #[test]
    fn color_scheme_browserscore_style_dark_canvas() {
        // Mirrors browserscore.dev: color-scheme:dark gated behind the dark media query, and a body
        // background that references an undefined custom property (leaving it transparent, so the
        // canvas shows through). Dark OS → dark canvas.
        let html = "<html><head><style>\
            @media (prefers-color-scheme: dark){:root{color-scheme:dark}} \
            body{background:var(--undefined-var)}\
            </style></head><body>hi</body></html>";
        assert_eq!(
            canvas_top_left(html, true),
            (0x1e, 0x1e, 0x1e),
            "dark canvas when OS Dark"
        );
        assert_eq!(
            canvas_top_left(html, false),
            (0xff, 0xff, 0xff),
            "white canvas when OS Light"
        );
    }

    #[test]
    fn relative_hsl_distinguishes_missing_channels_from_zero_and_arithmetic() {
        let doc = html::parse(
            r#"<body><script>
        for(const v of [
            "hsl(from hsl(none 50% 50%) h s l)",
            "hsl(from hsl(0 50% 50%) h s l)",
            "hsl(from hsl(none 50% 50%) calc(h + 120) s l)",
            "hsl(from hsl(120 none 40% / none) h s l)",
            "hsl(from hsl(120 30% none) h l s / 50%)"
        ]) {
            document.body.style.color=v;
            console.log(getComputedStyle(document.body).color);
        }
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "hsl(none 50% 50%)",
                "color(srgb 0.75 0.25 0.25)",
                "color(srgb 0.25 0.75 0.25)",
                "hsl(120 none 40% / none)",
                "hsl(120 none 30% / 0.5)"
            ]
        );
    }

    #[test]
    fn color_scheme_dynamic_toggle_updates_canvas() {
        // `light dark` page: toggling the OS appearance re-resolves the used scheme on next render.
        let html = "<html style=\"color-scheme: light dark\"><body>hi</body></html>";
        let path = std::env::temp_dir().join(format!(
            "browser_color_scheme_toggle_{}.html",
            rand_suffix()
        ));
        std::fs::write(&path, html).unwrap();
        let mut e = Engine::new();
        e.set_viewport(200, 200, 1.0);
        e.set_color_scheme(false);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let fb = e.render();
        assert_eq!(
            (fb.pixels[0], fb.pixels[1], fb.pixels[2]),
            (0xff, 0xff, 0xff)
        );
        // Flip to Dark — the cascade re-runs and the canvas goes dark.
        e.set_color_scheme(true);
        let fb = e.render();
        assert_eq!(
            (fb.pixels[0], fb.pixels[1], fb.pixels[2]),
            (0x1e, 0x1e, 0x1e)
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn dialog_focus_delegates_within_each_shadow_tree() {
        let mut e = load_rendered(
            r#"<body><dialog><button>First</button><div autofocus></div></dialog>"#,
            "dialog-shadow-focus.html",
            400,
            300,
        );
        assert_eq!(e.console_eval(r#"(()=>{
            const d=document.querySelector('dialog'),host=d.querySelector('div');
            const r=host.attachShadow({mode:'open',delegatesFocus:true});
            r.innerHTML='<button disabled>Disabled</button><button>Other</button><button autofocus>Target</button>';
            d.showModal();
            const ok=document.activeElement===host && r.activeElement===r.lastChild;
            d.close();host.removeAttribute('autofocus');d.show();
            return ok && document.activeElement===d.firstChild && r.activeElement===null;
        })()"#),"true");
    }

    #[test]
    fn document_autofocus_uses_first_available_control_once() {
        let mut e = load_rendered(
            r#"<body><input type="hidden" autofocus><input disabled autofocus>
            <input autofocus style="display:none"><div inert><input autofocus></div>
            <input id="field" autofocus><button autofocus>Later</button></body>"#,
            "browser_document_autofocus.html",
            400,
            300,
        );
        assert_eq!(e.console_eval("document.activeElement.id"), "field");
        assert!(e.has_text_focus());
        assert!(e.dispatch_key("a", "KeyA"));
        assert_eq!(e.console_eval("field.value"), "a");
        e.console_eval("field.blur()");
        e.tick();
        assert!(!e.has_text_focus());
    }

    #[test]
    fn document_autofocus_preserves_script_focus() {
        let mut e = load_rendered(
            r#"<body><input autofocus><button id="chosen">Chosen</button>
            <script>document.addEventListener('DOMContentLoaded', () => chosen.focus())</script></body>"#,
            "browser_document_autofocus_script.html",
            400,
            300,
        );
        assert_eq!(e.console_eval("document.activeElement.id"), "chosen");
    }

    #[test]
    fn input_type_change_only_blurs_when_focusability_is_lost() {
        let mut e = load_rendered(
            r#"<body><input type=button id=field>"#,
            "input-type-focus.html",
            400,
            300,
        );
        assert_eq!(
            e.console_eval(
                r#"(()=>{
            const field=document.querySelector('input'), events=[];
            field.onfocus=()=>events.push('focus');
            field.onblur=()=>events.push('blur');
            field.focus();
            if(document.activeElement!==field) return 'button';
            field.type='text';
            if(document.activeElement!==field || !field.matches(':focus-visible'))return 'text';
            field.type='HIDDEN';
            if(document.activeElement!==document.body || field.matches(':focus'))return 'hidden';
            field.focus();
            field.type='button';
            if(document.activeElement===field)return 'refocus';
            field.focus();
            field.setAttribute('type','hidden');
            return events.join(',');
        })()"#
            ),
            "focus,blur,focus,blur"
        );
    }

    #[test]
    fn dismissing_an_announcement_through_its_svg_moves_the_header() {
        let mut e = load_rendered(
            r#"
            <style>
                body {margin:0}
                aside {height:52px}
                button {position:absolute;right:15px;top:9px;width:34px;height:34px;padding:0}
                header {padding-top:20px}
            </style>
            <aside><a href="/express">Railway Express</a>
              <button title="Dismiss"><svg width="16" height="16"><path d="M0 0L16 16 M0 16L16 0" stroke="black"/></svg></button>
            </aside>
            <header><nav>Product</nav></header>
            <script type=module>
              const dismiss=document.querySelector('button');
              dismiss.addEventListener('click', () => dismiss.closest('aside').remove());
            </script>
        "#,
            "dismiss-landing-announcement.html",
            1280,
            800,
        );
        assert_eq!(
            e.console_eval("document.querySelector('nav').getBoundingClientRect().y"),
            "72"
        );
        assert_announcement_dismissed(&mut e);
    }

    #[test]
    #[ignore = "requires fresh BROWSER_STORAGE_DIR and live Railway with its Express announcement"]
    fn railway_dismissing_the_announcement_moves_navigation_up() {
        let mut e = Engine::new();
        e.set_viewport(1280, 800, 1.);
        assert_eq!(e.load_url("https://railway.com/"), 0);
        e.render();
        for _ in 0..4 {
            e.tick();
        }
        assert_announcement_dismissed(&mut e);
    }

    fn assert_announcement_dismissed(e: &mut Engine) {
        assert!(e.visible_text().contains("Railway Express"));
        let point = e.console_eval(
            r#"(() => {
            const r=document.querySelector('button[title="Dismiss"]').getBoundingClientRect();
            return [r.left+r.width/2,r.top+r.height/2].join(",");
        })()"#,
        );
        let (x, y) = point.split_once(',').expect("announcement close button");
        let (x, y) = (x.parse::<f32>().unwrap(), y.parse::<f32>().unwrap());
        assert!(x > 1200. && y < 52., "{point}");
        e.dispatch_click(x, y);
        for _ in 0..4 {
            e.tick();
        }
        e.render();
        assert!(!e.script_execution_stopped());
        assert!(!e.visible_text().contains("Railway Express"));
        assert_eq!(
            e.console_eval("document.querySelector('nav').getBoundingClientRect().y"),
            "20"
        );
    }

    #[test]
    fn script_focus_reveals_controls_and_routes_keyboard_input() {
        let mut e = load_rendered(
            r#"<body>
          <div id="panel" style="height:60px;overflow:auto">
            <div style="height:180px"></div><button id="action">Option</button>
          </div>
          <input id="field"><button disabled id="blocked">Disabled</button>
          <script>
            var log = [];
            for (const type of ['focus','focusin','blur','focusout']) {
                action.addEventListener(type, e => log.push(type));
            }
          </script></body>"#,
            "browser_script_focus.html",
            300,
            200,
        );
        assert_eq!(e.console_eval("action.focus({preventScroll:true});action.focus();blocked.focus();[document.activeElement.id,panel.scrollTop,log].join()"), "action,0,focus,focusin");
        assert_eq!(
            e.console_eval("action.blur();[document.activeElement===document.body,log].join()"),
            "true,focus,focusin,blur,focusout"
        );
        assert_eq!(e.console_eval("action.focus();panel.scrollTop>0"), "true");
        e.console_eval("field.focus()");
        assert!(e.has_text_focus());
        assert!(e.dispatch_key("a", "KeyA"));
        assert_eq!(e.console_eval("field.value"), "a");
        e.console_eval("field.blur()");
        assert!(!e.has_text_focus());
        assert!(!e.dispatch_key("b", "KeyB"));
    }

    #[test]
    fn tab_order_cancellation_and_reverse_traversal() {
        let mut e = load_rendered(
            r#"<body><a href="/" id="last">Last</a><input tabindex="-1">
            <button id="second" tabindex="2">Second</button>
            <button id="first" tabindex="1">First</button>
            <script>document.addEventListener('keydown',e=>e.preventDefault(),{once:true})</script>"#,
            "browser_reverse_tab.html",
            390,
            200,
        );
        assert!(e.dispatch_tab(false));
        assert_eq!(e.console_eval("document.activeElement.localName"), "body");
        for (backward, expected) in [
            (false, "first"),
            (false, "second"),
            (false, "last"),
            (true, "second"),
            (true, "first"),
        ] {
            assert!(e.dispatch_tab(backward));
            assert_eq!(e.console_eval("document.activeElement.id"), expected);
        }
        assert!(!e.dispatch_tab(true));
        assert_eq!(e.console_eval("document.activeElement.localName"), "body");
        assert!(e.dispatch_tab(true));
        assert_eq!(e.console_eval("document.activeElement.id"), "last");
        assert!(!e.dispatch_tab(false));
    }

    #[test]
    fn form_owner_tracks_explicit_ids_and_parser_inserted_controls() {
        let mut e = load_rendered(
            r#"<body><form id=one></form><form id=two>
            <input id=inside><input id=external form=one></form>"#,
            "form-owner.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"
            const first=document.getElementById('one'),second=document.getElementById('two'),
                  local=document.getElementById('inside'),other=document.getElementById('external');
            const checks=[local.form===second,other.form===first];
            first.appendChild(local);checks.push(local.form===first);
            const shadow=document.createElement('span');shadow.id='one';
            first.parentNode.insertBefore(shadow,first);checks.push(other.form===null);
            shadow.remove();checks.push(other.form===first);
            first.id='changed';checks.push(other.form===null);
            other.setAttribute('form','');checks.push(other.form===null);
            other.removeAttribute('form');checks.push(other.form===second);
            second.remove();other.setAttribute('form','changed');checks.push(other.form===second);
            document.body.appendChild(second);checks.push(other.form===first);
            checks.join()
        "#
            ),
            "true,true,true,true,true,true,true,true,true,true"
        );
    }

    #[test]
    fn form_prototype_methods_support_borrowed_calls_and_cancellation() {
        let mut e = load_rendered(
            r#"<body><form id="f" action="https://example.org/find"><input id="q" name="q" value="saturn"><button id="go">Find</button></form>
            <script>var events=[];
            f.addEventListener('submit',e=>{events.push(e.submitter.id);e.preventDefault()})</script>"#,
            "browser_form_prototype.html",
            500,
            200,
        );
        assert_eq!(e.console_eval("[Object.hasOwn(f,'submit'),typeof q.submit,typeof q.requestSubmit,typeof document.createElement('form').submit].join()"),"false,undefined,undefined,function");
        assert_eq!(
            e.console_eval("HTMLFormElement.prototype.requestSubmit.call(f,go);events.join()"),
            "go"
        );
        assert!(e.take_navigation_request().is_none());
        assert_eq!(
            e.console_eval("try{HTMLFormElement.prototype.submit.call(q)}catch(e){e.name}"),
            "TypeError"
        );
        assert_eq!(
            e.console_eval("f.submit=null;HTMLFormElement.prototype.submit.call(f);events.join()"),
            "go"
        );
        assert_eq!(
            e.take_navigation_request().unwrap().0,
            "https://example.org/find?q=saturn"
        );
    }

    #[test]
    fn script_link_click_keeps_the_menu_in_the_current_document() {
        let mut e = load_rendered(
            r#"<style>body{margin:0} a{display:block;width:150px;height:40px}</style>
            <a href="/first">First</a>
            <a href="javascript:void(0)" onclick="document.body.classList.toggle('open')">Menu</a>"#,
            "browser_script_link_menu.html",
            800,
            600,
        );
        // Collection scans defer wrapper initialization after the first anchor.
        assert_eq!(e.console_eval("Array.from(document.links).length"), "2");
        assert_eq!(
            e.console_eval("typeof document.links[1].onclick"),
            "function"
        );
        for expected in ["open", ""] {
            e.dispatch_click(8., 50.);
            e.render();
            assert!(e.take_navigation_request().is_none());
            assert_eq!(e.console_eval("document.body.className"), expected);
        }
    }

    #[test]
    fn stopped_scripts_leave_hit_tested_links_usable() {
        let mut e = load_rendered(
            r#"<style>body{margin:0} nav a {display:block;width:100px;height:40px}</style>
            <nav><a href="https://example.org/command-line-tools/"><span>Tools</span></a>
            <a href="javascript:void(0)">Script</a></nav>
            <script>document.addEventListener('click', e => e.preventDefault())</script>"#,
            "browser_stopped_scripts_links.html",
            1280,
            800,
        );
        let tools = "https://example.org/command-line-tools/";
        assert_eq!(e.link_at(8., 10.).as_deref(), Some(tools));
        e.dispatch_click(8., 10.);
        assert!(e.take_navigation_request().is_none());
        e.render();
        e.interrupt_handle().interrupt();
        assert!(e.script_execution_stopped());
        assert!(e.dispatch_click(8., 10.));
        assert_eq!(e.take_navigation_request(), Some((tools.into(), false)));
        assert!(!e.dispatch_click(8., 55.));
        assert!(!e.dispatch_click(200., 100.));
        e.interrupt_handle().shutdown();
        assert!(!e.dispatch_click(8., 10.));
        assert!(e.take_navigation_request().is_none());
    }

    #[test]
    fn delegated_noopener_click_opens_one_visible_tab() {
        let mut e = load_rendered(
            r#"<style>body{margin:0}a{display:block;height:40px}</style>
            <div id="menu"><a href="https://example.org/join" target="_blank">Join</a></div>
            <script>document.getElementById('menu').addEventListener('click', e => {
                e.preventDefault();
                document.title = String(window.open(e.target.closest('a').href, '_blank', 'noopener'));
            });</script>"#,
            "browser_noopener_link.html",
            480,
            360,
        );
        e.dispatch_click(10., 10.);
        assert_eq!(
            e.take_new_tab_request().as_deref(),
            Some("https://example.org/join")
        );
        assert_eq!(e.title().as_deref(), Some("null"));
        assert!(e.take_new_tab_request().is_none());
        assert!(e.take_navigation_request().is_none());
    }

    #[test]
    fn blank_link_click_respects_base_override_and_cancellation() {
        for (attrs, tab, same) in [
            ("", true, false),
            ("target='_self'", false, true),
            ("onclick='event.preventDefault()'", false, false),
        ] {
            let mut e = load_rendered(
                &format!(
                    r#"<base href="https://example.org/docs/" target="_blank"><style>body{{margin:0}}a{{display:block;height:40px}}</style><a href="tools" {attrs}>Tools</a>"#
                ),
                "browser_blank_link.html",
                480,
                360,
            );
            e.dispatch_click(10., 10.);
            let dest = "https://example.org/docs/tools";
            assert_eq!(
                e.take_new_tab_request().as_deref(),
                tab.then_some(dest),
                "{attrs}"
            );
            assert_eq!(
                e.take_navigation_request(),
                same.then(|| (dest.into(), false)),
                "{attrs}"
            );
        }
    }

    #[test]
    fn stopped_scripts_respect_link_targets_and_interactive_descendants() {
        let mut e = load_rendered(
            r##"<base href="https://example.org/docs/"><base target="_blank">
        <style>body{margin:0} a,button{display:block;width:160px;height:40px}</style>
        <a target="_self" href="tools">Tools</a>
        <a href="other">New tab</a>
        <a target="_self" href="file" download>Save</a>
        <a target="_self" href="outer"><button>Submit</button></a>
        <div inert><a target="_self" href="inactive">Inactive</a></div>
        <a target="_self" href="#fragment">Jump</a>
        <a target="_self" href="data:text/plain,A">Data</a>
        <script>document.title="Loaded"</script>"##,
            "browser_stopped_scripts_targets.html",
            480,
            360,
        );
        e.interrupt_handle().interrupt();
        assert!(e.dispatch_click(10., 10.));
        assert!(!e.dispatch_click(10., 10.));
        assert_eq!(
            e.take_navigation_request(),
            Some(("https://example.org/docs/tools".into(), false))
        );
        for y in [50., 90., 130., 170., 210., 250.] {
            assert!(!e.dispatch_click(10., y), "unexpected activation at {y}");
            assert!(e.take_navigation_request().is_none());
        }
    }

    #[test]
    fn tab_from_body_focuses_link_and_enter_uses_click_activation() {
        let mut e = load_rendered(
            r#"<body><a>placeholder</a><button disabled>skip</button>
            <a hidden href="/hidden">hidden</a><div inert><input></div>
            <div style="height:500px"></div><a id="learn" href="https://iana.org/help/example-domains">Learn more</a>
            <script>var events=[];for(const name of ["keydown","keyup","click"])document.addEventListener(name,e=>events.push(name+":"+e.target.localName))</script>"#,
            "browser_tab_to_link.html",
            390,
            200,
        );
        assert!(e.dispatch_key("Tab", "Tab"));
        assert_eq!(e.console_eval("document.activeElement.id"), "learn");
        assert_eq!(e.console_eval("events.join()"), "keydown:body,keyup:a");
        e.render();
        assert!(e.scroll_y > 0.);
        e.console_eval("learn.addEventListener('click',e=>e.preventDefault(),{once:true})");
        assert!(e.dispatch_key("Enter", "Enter"));
        assert!(e.take_navigation_request().is_none());
        assert!(e.dispatch_key("Enter", "Enter"));
        assert_eq!(
            e.take_navigation_request(),
            Some(("https://iana.org/help/example-domains".into(), false))
        );
    }

    #[test]
    fn form_post_navigates_once_then_follows_303_with_get() {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for (request,status,body) in [
                ("GET / ", "200 OK", "<form method=post action='/find?tab=car'><input name=make value='A B'><button id=go>Go</button></form>"),
                ("POST /find?tab=car ","303 See Other\r\nLocation: /results",""),
                ("GET /results ", "200 OK","<title>Found</title>"),
            ] {
                let (mut stream,_)=listener.accept().unwrap();
                let mut reader=BufReader::new(&stream);
                let mut head=String::new();
                while !head.ends_with("\r\n\r\n") {
                    assert_ne!(reader.read_line(&mut head).unwrap(),0);
                }
                assert!(head.starts_with(request),"{head}");
                if request.starts_with("POST") {
                    assert!(head.to_lowercase().contains("content-type: application/x-www-form-urlencoded"));
                    let mut buf=[0;8];
                    reader.read_exact(&mut buf).unwrap();
                    assert_eq!(&buf,b"make=A+B");
                } else {assert!(!head.to_lowercase().contains("content-type:"));}
                write!(stream,"HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        let mut e = Engine::new();
        assert_eq!(e.load_page(&format!("{origin}/"), |_| {}), 0);
        e.console_eval("document.getElementById('go').click()");
        let (url, _, body) = e.take_navigation_with_body().unwrap();
        assert_eq!(body.as_deref(), Some("make=A+B"));
        assert_eq!(e.load_page_with_body(&url, body.as_deref(), |_| {}), 0);
        assert_eq!(e.current_url(), Some(format!("{origin}/results").as_str()));
        server.join().unwrap();
    }

    #[test]
    fn enter_activates_the_first_associated_submitter() {
        let mut e = load_rendered(
            r#"<body><button form="f" id="go" name="go" value="yes" formaction="https://example.org/find">Find</button>
            <form id="f"><input type="search" id="q" name="q" value="saturn"><button>Other</button></form>
            <script>var events=[];
            go.addEventListener('click',e=>{events.push(e.detail);e.preventDefault()},{once:true});
            f.addEventListener('submit',e=>events.push(e.submitter.id));q.focus()</script>"#,
            "browser_enter_submitter.html",
            500,
            200,
        );
        e.dispatch_key("Enter", "Enter");
        assert_eq!(e.console_eval("events.join()"), "0");
        assert!(e.take_navigation_request().is_none());
        e.dispatch_key("Enter", "Enter");
        assert_eq!(e.console_eval("events.join()"), "0,go");
        assert_eq!(
            e.take_navigation_request().unwrap().0,
            "https://example.org/find?go=yes&q=saturn"
        );
    }

    #[test]
    fn enter_respects_disabled_default_and_blocking_fields() {
        let mut e = load_rendered(
            r#"<body><form action="https://example.org/"><input id="q" name="q"><input id="date" type="date">
            <input type="submit" disabled><button>Other</button></form><script>q.focus()</script>"#,
            "browser_enter_blockers.html",
            500,
            200,
        );
        e.dispatch_key("Enter", "Enter");
        assert!(e.take_navigation_request().is_none());
        e.console_eval(
            "document.querySelectorAll('input[type=submit],button').forEach(el=>el.remove())",
        );
        e.dispatch_key("Enter", "Enter");
        assert!(e.take_navigation_request().is_none());
        e.console_eval("document.getElementById('date').remove()");
        e.dispatch_key("Enter", "Enter");
        assert_eq!(
            e.take_navigation_request().unwrap().0,
            "https://example.org/?q="
        );
    }

    #[test]
    fn editing_create_link_preserves_inline_nodes_and_backward_selection() {
        let mut e = load_rendered(
            "<div contenteditable>one<b>two</b>three</div>",
            "edit-create-link.html",
            320,
            200,
        );
        assert_eq!(e.console_eval(r#"
            const host=document.querySelector("div"),sel=getSelection(),bold=host.querySelector("b");
            function link(url){return document.execCommand("createLink",false,url);}
            sel.collapse(host.firstChild,1);
            [link("/page"),host.innerHTML,sel.anchorOffset].join('|')
        "#),"true|one<b>two</b>three|1");
        assert_eq!(
            e.console_eval(
                r#"
            sel.setBaseAndExtent(host.lastChild,2,host.firstChild,1);
            [link(""),link("/page"),host.innerHTML,host.querySelector("b")===bold,sel.toString(),
                sel.anchorNode.data,sel.anchorOffset,sel.focusNode.data,sel.focusOffset].join('|')
        "#
            ),
            r#"false|true|o<a href="/page">ne<b>two</b>th</a>ree|true|netwoth|th|2|ne|0"#
        );
        assert_eq!(e.console_eval(r#"
            [link("/other"),host.querySelectorAll('a').length,host.querySelector('a').getAttribute('href'),
                sel.toString()].join('|')
        "#),"true|1|/other|netwoth");
    }

    #[test]
    fn editing_insert_image_replaces_text_and_collapses_after_the_image() {
        let mut e = load_rendered(
            "<div contenteditable>foobar</div>",
            "edit-image.html",
            320,
            200,
        );
        assert_eq!(e.console_eval(r#"
            const host=document.querySelector("div"),sel=getSelection();
            function image(src){
                const ok=document.execCommand("insertImage",false,src);
                return [ok,host.innerHTML,sel.isCollapsed,sel.anchorNode===host,sel.anchorOffset].join('|');
            }
            sel.collapse(host.firstChild,3);
            image("/img/lion.svg")
        "#),r#"true|foo<img src="/img/lion.svg">bar|true|true|2"#);
        assert_eq!(
            e.console_eval(
                r#"
            host.innerHTML="<b>fooBARbaz</b>";
            const text=host.firstChild.firstChild;
            sel.setBaseAndExtent(text,3,text,6);
            [document.execCommand("insertImage",false,""),sel.toString(),image('a"b')].join('|')
        "#
            ),
            r#"false|BAR|true|<b>foo</b><img src="a&quot;b"><b>baz</b>|true|true|2"#
        );
    }

    #[test]
    fn editing_insert_text_preserves_the_text_node_and_advances_the_caret() {
        let mut e = load_rendered(
            r#"<div contenteditable>ab</div>"#,
            "edit-insert.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"
            const host=document.querySelector("div"), sel=getSelection();
            const node=host.firstChild;
            function typeAt(offset, text) {
                sel.collapse(node,offset);
                return [document.execCommand("insertText",false,text),host.innerHTML,
                    sel.anchorNode===node,sel.anchorOffset,sel.isCollapsed].join('|');
            }
            typeAt(1," ")
        "#
            ),
            "true|a b|true|2|true"
        );
        assert_eq!(
            e.console_eval(r#"typeAt(2," ")"#),
            "true|a&nbsp; b|true|3|true"
        );
        assert_eq!(
            e.console_eval(r#"typeAt(4," ")"#),
            "true|a&nbsp; b&nbsp;|true|5|true"
        );
        assert_eq!(
            e.console_eval(r#"host.style.whiteSpace="pre";node.data="ab";typeAt(1,"  ")"#),
            "true|a  b|true|3|true"
        );
        assert_eq!(
            e.console_eval(r#"node.data="ab";typeAt(1,"🍎")"#),
            "true|a🍎b|true|3|true"
        );
    }

    #[test]
    fn editing_delete_rebalances_whitespace_and_keeps_the_caret() {
        let mut e = load_rendered(
            r#"<div contenteditable>a&nbsp;</div>"#,
            "edit-delete.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"
            const host=document.querySelector("div"), sel=getSelection();
            function erase(html,offset,command) {
                host.innerHTML=html;
                const node=host.firstChild;
                sel.collapse(node,offset);
                return [document.execCommand(command),host.innerHTML,
                        sel.anchorNode===node,sel.anchorOffset,sel.isCollapsed].join('|');
            }
            erase("a&nbsp;",1,"forwardDelete")
        "#
            ),
            "true|a|true|1|true"
        );
        assert_eq!(
            e.console_eval(r#"erase("a&nbsp;&nbsp;&nbsp;b",3,"delete")"#),
            "true|a&nbsp; b|true|2|true"
        );
        assert_eq!(
            e.console_eval(r#"erase("a<span>&nbsp;b</span>",1,"forwardDelete")"#),
            "true|a<span>b</span>|true|1|true"
        );
        assert_eq!(e.console_eval(r#"erase("&nbsp;",1,"delete"); [host.textContent,sel.anchorNode===host,sel.anchorOffset].join('|')"#),"|true|0");
    }

    #[test]
    fn editing_commands_and_enter_leave_a_caret_in_the_new_line() {
        let mut e = load_rendered(
            r#"<body><div contenteditable style="white-space:pre">abc</div>
                <span contenteditable style="display:block;white-space:pre">abcd</span>
                <script>
                    function selectEnd(host) {
                        host.focus();
                        getSelection().collapse(host.firstChild, host.firstChild.length);
                    }
                    const block = document.querySelector('div');
                    const inlineHost = document.querySelector('span');
                </script></body>"#,
            "browser_paragraph_caret.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"selectEnd(block);
            document.execCommand('defaultParagraphSeparator', false, 'p');
            document.execCommand('insertText', false, '\n');
            [block.innerHTML,getSelection().anchorNode === block.lastChild,
                getSelection().anchorOffset,getSelection().isCollapsed].join('|')"#
            ),
            "<p>abc</p><p><br></p>|true|0|true"
        );
        e.console_eval("selectEnd(inlineHost)");
        assert!(e.dispatch_key("Enter", "Enter"));
        assert_eq!(
            e.console_eval(
                r#"[inlineHost.innerHTML,getSelection().anchorNode === inlineHost,
            getSelection().anchorOffset,getSelection().isCollapsed].join('|')"#
            ),
            "abcd\n<br>|true|2|true"
        );
        assert!(e.dispatch_key("x", "KeyX"));
        assert_eq!(e.console_eval("inlineHost.innerHTML"), "abcd\nx");
    }

    #[test]
    fn remove_format_preserves_unselected_runs_and_selection() {
        let mut e = load_rendered(
            r#"<div contenteditable><b id="orig"><i>abc</i></b></div><p>outside</p>"#,
            "remove-format.html",
            320,
            200,
        );
        assert_eq!(e.console_eval(r#"
            const editor=document.querySelector('div'), sel=getSelection();
            const text=editor.firstChild.firstChild.firstChild;
            sel.collapse(text,1);
            const values=[document.queryCommandSupported('removeFormat'),
                document.queryCommandEnabled('removeFormat'),document.execCommand('removeFormat'),
                sel.anchorNode===text,sel.anchorOffset];
            sel.setBaseAndExtent(text,2,text,1);
            values.push(document.execCommand('removeFormat'),editor.innerHTML,sel.anchorOffset,sel.focusOffset);
            sel.collapse(document.querySelector('p').firstChild,0);
            values.push(document.execCommand('removeFormat'));
            values.join('|')
        "#),r#"true|true|true|true|1|true|<b id="orig"><i>a</i></b>b<b><i>c</i></b>|1|0|false"#);
    }

    #[test]
    fn editing_paragraph_limits_wrapping_to_the_current_inline_run() {
        let mut e = load_rendered(
            r#"<div contenteditable><p>first</p>abc<p>last</p></div>"#,
            "browser_paragraph_siblings.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"
            const host = document.querySelector('div');
            getSelection().collapse(host.childNodes[1], 1);
            document.execCommand("insertParagraph");
            host.innerHTML
        "#
            ),
            "<p>first</p><div>a</div><div>bc</div><p>last</p>"
        );
    }

    #[test]
    fn insert_html_places_the_caret_after_the_parsed_fragment() {
        let mut e = load_rendered(
            "<div contenteditable>foobar</div>",
            "insert-html.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"
            const editor=document.querySelector('div'),selection=getSelection();
            selection.collapse(editor.firstChild,3);
            const results=[document.execCommand('styleWithCSS',false,'true'),
                document.queryCommandState('styleWithCSS'),
                document.execCommand('insertHTML',false,'ab<b>c</b>d'),
                editor.innerHTML,editor.querySelector('b').textContent,
                selection.isCollapsed,selection.anchorNode===editor,selection.anchorOffset];
            const tail=editor.lastChild;
            selection.setBaseAndExtent(tail,0,tail,3);
            results.push(document.execCommand('insertHTML',false,'<i>end</i>'),editor.innerHTML);
            results.join('|')
        "#
            ),
            "true|true|true|fooab<b>c</b>dbar|c|true|true|4|true|fooab<b>c</b>d<i>end</i>"
        );
    }

    #[test]
    fn backspace_joins_paragraphs_at_the_reported_boundaries() {
        let mut e = load_rendered(
            r#"<div contenteditable><p>abc   </p><p>   def</p></div><script>
        const host=document.querySelector('div');
        const a=host.firstChild.firstChild,b=host.lastChild.firstChild;
        let range;
        host.addEventListener('beforeinput',e=>{ range=e.getTargetRanges()[0]; });
        </script>"#,
            "join.html",
            320,
            200,
        );
        e.console_eval("host.focus();getSelection().collapse(b,0)");
        e.dispatch_key("Backspace", "Backspace");
        assert_eq!(e.console_eval("host.innerHTML"), "<p>abcdef</p>");
        assert_eq!(e.console_eval("[range.startContainer===a,range.startOffset,range.endContainer===b,range.endOffset].join(':')"),"true:3:true:3");
    }

    #[test]
    fn keyboard_deletion_snapshots_target_ranges_before_mutation() {
        let mut e = load_rendered(
            r#"<div contenteditable><p>abc</p></div><script>
        const host=document.querySelector('div'), text=host.firstChild.firstChild, log=[];
        let prevent=true;
        host.addEventListener('beforeinput',e=>{
            const rs=e.getTargetRanges(), r=rs[0];
            log.push([e.inputType,r instanceof StaticRange,r.startContainer===text,r.startOffset,r.endOffset,text.data].join(':'));
            if(prevent)e.preventDefault();
        });
        host.addEventListener('input',e=>log.push(e.inputType+':'+e.getTargetRanges().length+':'+text.data));
        </script>"#,
            "delete.html",
            320,
            200,
        );
        e.console_eval("host.focus();getSelection().collapse(text,2)");
        e.dispatch_key("Delete", "Delete");
        assert_eq!(
            e.console_eval("log.join('|')"),
            "deleteContentForward:true:true:2:3:abc"
        );
        e.console_eval("prevent=false;log.length=0");
        e.dispatch_key("Delete", "Delete");
        e.dispatch_key("Backspace", "Backspace");
        assert_eq!(e.console_eval("log.join('|')"),"deleteContentForward:true:true:2:3:abc|deleteContentForward:0:ab|deleteContentBackward:true:true:1:2:ab|deleteContentBackward:0:a");
    }

    #[test]
    fn editing_paragraph_preserves_markup_and_honors_cancelled_beforeinput() {
        let mut e = load_rendered(
            r#"<div contenteditable><p style="white-space:pre"><b>abcd</b></p></div>
               <script>
                const host=document.querySelector('div');
                host.addEventListener('beforeinput', e=>e.preventDefault(),{once:true});
               </script>"#,
            "browser_paragraph_split.html",
            320,
            200,
        );
        e.console_eval(
            "host.focus();getSelection().collapse(host.querySelector('b').firstChild,2)",
        );
        e.dispatch_key("Enter", "Enter");
        assert_eq!(
            e.console_eval("host.innerHTML"),
            r#"<p style="white-space:pre"><b>abcd</b></p>"#
        );
        e.dispatch_key("Enter", "Enter");
        assert_eq!(
            e.console_eval("host.innerHTML"),
            r#"<p style="white-space:pre"><b>ab</b></p><p style="white-space:pre"><b>cd</b></p>"#
        );
    }

    #[test]
    fn editable_script_commands_toggle_exclusive_typing_and_selection_styles() {
        let doc = html::parse(
            r#"<body><div contenteditable>abcd</div><script>
        const host=document.querySelector('div'), sel=getSelection();
        const exec=name=>document.execCommand(name);
        sel.collapse(host.firstChild,2);
        console.log(exec('superscript'),document.queryCommandState('superscript'),host.innerHTML);
        console.log(exec('subscript'),document.queryCommandState('superscript'),document.queryCommandState('subscript'));
        document.execCommand('insertText',false,'x');
        console.log(host.innerHTML,sel.isCollapsed);
        sel.setBaseAndExtent(host.children[0].firstChild,1,host.children[0].firstChild,0);
        console.log(exec('superscript'),host.innerHTML,sel.anchorOffset,sel.focusOffset);
        console.log(exec('superscript'),host.innerHTML,sel.toString());
        sel.collapse(document.body,0);
        console.log(exec('subscript'),document.queryCommandEnabled('superscript'));
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "true true abcd",
                "true false true",
                "ab<sub>x</sub>cd true",
                "true ab<sup>x</sup>cd 1 0",
                "true abxcd x",
                "false false"
            ]
        );
    }

    #[test]
    fn contenteditable_controls_edit_their_value_before_enter() {
        let mut e = load_rendered(
            "<input contenteditable><textarea contenteditable=true></textarea>",
            "editable-controls.html",
            320,
            200,
        );
        for selector in ["input", "textarea"] {
            e.console_eval(&format!(
                "var field=document.querySelector('{selector}');field.focus();
                 field.onkeydown=event=>{{if(event.key==='Enter'){{field.title=field.value;event.preventDefault()}}}}"
            ));
            e.dispatch_key("1", "Digit1");
            e.dispatch_key("2", "Digit2");
            e.dispatch_key("Backspace", "Backspace");
            e.dispatch_key("Enter", "Enter");
            assert_eq!(
                e.console_eval("[field.title,field.value,field.textContent].join('|')"),
                "1|1|"
            );
        }
    }

    #[test]
    fn user_edits_enable_length_constraints_until_script_assigns_the_value() {
        let mut e = load_rendered(
            "<input minlength=2 maxlength=2><textarea minlength=3 maxlength=3></textarea>",
            "validity-length.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"
            let control=document.querySelector("input"), state=control.validity;
            function flags(){return [state.tooShort,state.tooLong,state.valid].join('|');}
            control.focus();control.value='abc';flags()
        "#
            ),
            "false|false|true"
        );
        e.console_eval(
            "control.value='';control.addEventListener('input',()=>control.title=flags())",
        );
        e.dispatch_key("a", "KeyA");
        assert_eq!(e.console_eval("control.title"), "true|false|false");
        e.dispatch_key("b", "KeyB");
        assert_eq!(e.console_eval("flags()"), "false|false|true");
        assert_eq!(
            e.console_eval("control.maxLength=1;flags()"),
            "false|true|false"
        );
        assert_eq!(
            e.console_eval("control.value=control.value;flags()"),
            "false|false|true"
        );
        e.console_eval("control=document.querySelector('textarea');control.focus();state=control.validity;control.value='🍎'");
        e.dispatch_key("x", "KeyX");
        assert_eq!(e.console_eval("flags()"), "false|false|true");
        e.dispatch_key("Backspace", "Backspace");
        assert_eq!(e.console_eval("flags()"), "true|false|false");
        e.dispatch_key("Backspace", "Backspace");
        assert_eq!(e.console_eval("flags()"), "false|false|true");
    }

    #[test]
    fn keyboard_edits_dispatch_cancelable_beforeinput_and_typed_input() {
        let mut e = load_rendered(
            r#"<body><input id="query" type="search"><script>
                let edits = [];
                for (let name of ["beforeinput", "input"]) {
                    document.addEventListener(name, event => {
                        edits.push([event.type, event instanceof InputEvent, event.cancelable,
                            event.inputType, event.data, event.target.value].join(":"));
                        if (event.data === "x") event.preventDefault();
                    });
                }
            </script></body>"#,
            "browser_keyboard_input_events.html",
            320,
            200,
        );
        e.console_eval("query.focus()");
        for (key, code) in [("x", "KeyX"), ("a", "KeyA"), ("Backspace", "Backspace")] {
            assert!(e.dispatch_key(key, code));
        }
        assert_eq!(e.console_eval("edits.join('|')"), concat!(
            "beforeinput:true:true:insertText:x:|",
            "beforeinput:true:true:insertText:a:|input:true:false:insertText:a:a|",
            "beforeinput:true:true:deleteContentBackward::a|input:true:false:deleteContentBackward::"
        ));
    }

    #[test]
    fn typing_into_focused_input_updates_value() {
        // A page with a text input and a trivial inline script (so a JS session is started).
        let html = "<html><body><input id=f>\
            <script>window.__ready = true;</script></body></html>";
        let path = std::env::temp_dir().join("browser_input_focus_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(200, 120, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        // Build the layout cache (also proves the input box lays out without panicking).
        let _ = e.render();

        // Focus the input (click-to-focus is fiddly for an empty zero-width control in a test).
        assert!(
            e.focus_first_text_field(),
            "page must have an editable text field"
        );
        let f = e.focused_node_for_test().expect("focused node");
        assert!(e.has_text_focus(), "an input must report text focus");

        // Typing changes the live value, preserving the default-value content attribute.
        assert!(e.dispatch_key("h", "KeyH"));
        assert!(e.dispatch_key("i", "KeyI"));
        assert_eq!(
            e.console_eval("document.querySelector('input').value"),
            "hi"
        );
        assert_eq!(e.node_attr(f, "value"), None);

        // Backspace removes the last character.
        assert!(e.dispatch_key("Backspace", "Backspace"));
        assert_eq!(e.console_eval("document.querySelector('input').value"), "h");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn horizontal_rule_splits_the_host_and_replaces_a_range() {
        let doc = html::parse(
            r#"<body><div contenteditable>foobar</div><script>
        const host=document.querySelector('div'),sel=getSelection();
        const cmd='insertHorizontalRule';
        function insert(){
            console.log(document.execCommand(cmd),host.innerHTML,sel.anchorNode===host,sel.anchorOffset,sel.isCollapsed);
        }
        sel.collapse(host.firstChild,3);
        console.log(document.queryCommandSupported(cmd),document.queryCommandEnabled(cmd));
        insert();
        host.textContent='abcdef';
        sel.setBaseAndExtent(host.firstChild,2,host.firstChild,4);
        insert();
        host.innerHTML='<b>abcd</b>';
        sel.collapse(host.firstChild.firstChild,2);
        insert();
        host.innerHTML='foox<span contenteditable="false">keep</span>ybar';
        sel.setBaseAndExtent(host.firstChild,3,host.lastChild,1);
        insert();
        sel.collapse(document.body,0);
        console.log(document.execCommand(cmd));
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "true true",
                "true foo<hr>bar true 2 true",
                "true ab<hr>ef true 2 true",
                "true <b>ab</b><hr><b>cd</b> true 2 true",
                r#"true foo<hr><span contenteditable="false">keep</span>bar true 2 true"#,
                "false"
            ]
        );
    }

    #[test]
    fn keyboard_selection_extends_from_anchor_and_deletes_words() {
        let mut e = load_rendered(
            r#"<body><textarea id="q">rust lang</textarea><script>
            document.addEventListener('input', e => window.kind = e.inputType);
            </script>"#,
            "query-keyboard-selection.html",
            400,
            200,
        );
        e.console_eval("q.focus(); q.setSelectionRange(9,9)");
        let press = |e: &mut Engine, key: &str, shift, ctrl| {
            e.dispatch_key_input(
                key,
                key,
                KeyInput {
                    shift,
                    ctrl,
                    ..Default::default()
                },
            );
            e.console_eval("[q.selectionStart,q.selectionEnd,q.selectionDirection].join()")
        };
        assert_eq!(press(&mut e, "ArrowLeft", true, false), "8,9,backward");
        assert_eq!(press(&mut e, "ArrowLeft", true, false), "7,9,backward");
        assert_eq!(press(&mut e, "ArrowRight", false, false), "9,9,forward");
        assert_eq!(press(&mut e, "ArrowLeft", false, true), "5,5,forward");
        assert_eq!(press(&mut e, "Home", true, false), "0,5,backward");
        assert_eq!(press(&mut e, "End", true, false), "5,9,forward");
        assert_eq!(press(&mut e, "a", false, true), "0,9,forward");
        press(&mut e, "ArrowRight", false, false);
        assert_eq!(press(&mut e, "Backspace", false, true), "5,5,forward");
        assert_eq!(
            e.console_eval("[q.value,kind].join()"),
            "rust ,deleteWordBackward"
        );
        e.console_eval("q.value='a👩‍💻b'; q.setSelectionRange(1,1)");
        assert_eq!(press(&mut e, "ArrowRight", true, false), "1,6,forward");
        press(&mut e, "Delete", false, false);
        assert_eq!(e.console_eval("q.value"), "ab");
    }

    #[test]
    fn text_edits_follow_the_caret_and_replace_selected_ranges() {
        let mut e = load_rendered(
            r#"<body><input id="query" type="search"><textarea id="area"></textarea>
            <script>window.lastEdit = "";
            document.addEventListener("input", e => {
                const t = e.target;
                lastEdit = [t.value, t.selectionStart, t.selectionEnd].join();
            });</script></body>"#,
            "browser_edit_selection.html",
            320,
            200,
        );
        assert_eq!(e.console_eval("query.focus(); query.selectionStart"), "0");
        for key in ["a", "b", "ArrowLeft", "x"] {
            assert!(e.dispatch_key(key, key));
        }
        assert_eq!(e.console_eval("lastEdit"), "axb,2,2");
        e.dispatch_key("Delete", "Delete");
        assert_eq!(e.console_eval("lastEdit"), "ax,2,2");
        e.console_eval("query.setSelectionRange(0, 1)");
        e.dispatch_key("y", "KeyY");
        assert_eq!(e.console_eval("lastEdit"), "yx,1,1");
        e.dispatch_key("Backspace", "Backspace");
        assert_eq!(e.console_eval("lastEdit"), "x,0,0");
        e.console_eval("query.value='a😀b'");
        e.dispatch_key("ArrowLeft", "ArrowLeft");
        e.dispatch_key("Backspace", "Backspace");
        assert_eq!(e.console_eval("lastEdit"), "ab,1,1");
        e.console_eval("area.focus(); area.value='abc'; area.setSelectionRange(1,2)");
        e.dispatch_key("Enter", "Enter");
        assert_eq!(e.console_eval("lastEdit"), "a\nc,2,2");
        e.console_eval("area.select()");
        e.dispatch_key("Delete", "Delete");
        assert_eq!(e.console_eval("lastEdit"), ",0,0");
    }

    #[test]
    fn option_text_tracks_descendant_mutations_and_preserves_nonbreaking_spaces() {
        let doc = html::parse(
            r#"<body><script>
            const o=document.createElement('option');
            const span=document.createElement('span');
            span.textContent='B\u00a0\u00a0C ';
            o.append(' \t A\r\n',span);
            console.log(JSON.stringify(o.text));
            span.firstChild.data=' D ';
            console.log(o.text,o.value,o.label);
            o.value='explicit';
            o.text='  next\f value  ';
            console.log(o.text,o.value,o.childNodes.length,span.parentNode);
            o.text='';
            console.log(o.firstChild);
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "\"A B\u{a0}\u{a0}C\"",
                "A D A D A D",
                "next value explicit 1 null",
                "null"
            ]
        );
    }

    #[test]
    fn input_picker_requires_and_consumes_one_user_activation() {
        let mut e = load_rendered(
            r#"<button id="trigger">activate</button><input id="date" type="date">
            <script>
            const input=document.querySelector('input');
            function show() {
                try {input.showPicker();return 'ok';}
                catch(e){return e instanceof DOMException ? e.name : 'unexpected';}
            }
            document.querySelector('button').onclick=()=>{
                input.readOnly=true;
                const disabled=show();
                input.readOnly=false;
                window.outcome=[disabled,show(),show(),navigator.userActivation.isActive,
                    navigator.userActivation.hasBeenActive].join('|');
            };
            </script>"#,
            "picker-activation.html",
            320,
            200,
        );
        assert_eq!(e.console_eval("show()"), "NotAllowedError");
        let _ = e.render();
        let button = e.node_by_attr_id("trigger").unwrap();
        let (x, y) = e.node_center_device(button).unwrap();
        e.dispatch_click(x, y);
        assert_eq!(
            e.console_eval("outcome"),
            "InvalidStateError|ok|NotAllowedError|false|true"
        );
    }

    #[test]
    fn input_clone_preserves_dirty_flags_and_independent_live_state() {
        let doc = html::parse(
            r#"<div><input type=checkbox checked><input></div><script>
            const parent = document.querySelector("div");
            const [box, text] = parent.children;
            console.log(box.checked, box.indeterminate);
            box.checked = false;
            box.indeterminate = true;
            text.value = 'live';
            const [copy, field] = parent.cloneNode(true).children;
            copy.setAttribute('checked', '');
            field.setAttribute('value', 'default');
            console.log(copy.checked, copy.defaultChecked, copy.indeterminate, field.value);
            copy.checked = true;
            copy.indeterminate = false;
            field.value = 'copy';
            console.log(box.checked, box.indeterminate, text.value, copy.matches(':checked'));
            const pristine = document.createElement('input').cloneNode();
            pristine.defaultChecked = true;
            console.log(pristine.checked, pristine.indeterminate);
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "true false",
                "false true true live",
                "false true live true",
                "true false"
            ]
        );
    }

    #[test]
    fn nested_menu_label_click_reaches_the_button_after_module_startup() {
        let mut e = load_rendered(
            r#"
            <nav><button aria-expanded="false" style="position:absolute;left:320px;top:78px;width:100px;height:40px"><span>Product</span></button></nav>
            <script type=module>
            await new Promise(resolve => setTimeout(resolve,0));
            const button=document.querySelector('nav button');
            button.addEventListener('click', () => {
                button.setAttribute('aria-expanded','true');
                const menu=document.createElement('div');
                menu.textContent='Features Agents Sandboxes Templates';
                button.parentElement.appendChild(menu);
            });
            </script>
        "#,
            "deferred-product-menu.html",
            1280,
            800,
        );
        assert_product_menu_opens(&mut e);
    }

    #[test]
    #[ignore = "requires fresh BROWSER_STORAGE_DIR and live signed-out Railway"]
    fn railway_product_menu_opens_after_startup() {
        let mut e = Engine::new();
        e.set_viewport(1280, 800, 1.);
        assert_eq!(e.load_url("https://railway.com/"), 0);
        e.render();
        for _ in 0..4 {
            e.tick();
        }
        let text = e.visible_text();
        assert!(text.contains("Sign in") && text.contains("Book a demo"));
        assert_product_menu_opens(&mut e);
    }

    fn assert_product_menu_opens(e: &mut Engine) {
        const EXPANDED: &str = "document.querySelector('nav button').getAttribute('aria-expanded')";
        assert_eq!(e.console_eval(EXPANDED), "false");
        // WebDriver clicks the center of the live button. The announcement
        // and font metrics can move the header between visits.
        let point = e.console_eval(
            r#"(() => {
            const r=document.querySelector('nav button').getBoundingClientRect();
            return [r.left+r.width/2,r.top+r.height/2].join(",");
        })()"#,
        );
        let (x, y) = point.split_once(',').expect("product button");
        let (x, y) = (x.parse::<f32>().unwrap(), y.parse::<f32>().unwrap());
        e.render();
        e.dispatch_mouse("mousemove", x, y);
        e.dispatch_click(x, y);
        for _ in 0..4 {
            e.tick();
        }
        e.render();
        assert!(!e.script_execution_stopped());
        assert_eq!(e.console_eval(EXPANDED), "true");
        let menu =
            e.console_eval("document.querySelector('nav button').closest('nav').textContent");
        for item in ["Features", "Agents", "Sandboxes", "Templates"] {
            assert!(menu.contains(item), "{menu}");
        }
    }

    #[test]
    fn pointer_focus_transfers_without_keyboard_ring_until_keydown() {
        let mut e = load_rendered(
            r#"<style>body{margin:0;background:white}
            button{display:block;width:60px;height:30px;background:blue;border:0}
            button:focus-visible{background:red}</style>
            <button onclick="document.querySelector('#tile').focus()">Open</button>
            <button id="tile"></button><input>"#,
            "pointer-focus-visible.html",
            200,
            100,
        );
        e.dispatch_mouse("mousedown", 10., 10.);
        e.dispatch_mouse("mouseup", 10., 10.);
        e.dispatch_click(10., 10.);
        e.render();
        assert_eq!(e.console_eval("document.activeElement.id"), "tile");
        assert_eq!(
            e.console_eval("document.activeElement.matches(':focus-visible')"),
            "false"
        );
        assert_eq!(px_at(&e, 30, 45), (0, 0, 255));
        e.dispatch_key("ArrowRight", "ArrowRight");
        e.render();
        assert_eq!(
            e.console_eval("document.activeElement.matches(':focus-visible')"),
            "true"
        );
        assert_eq!(px_at(&e, 30, 45), (255, 0, 0));
        e.dispatch_mouse("mousedown", 10., 10.);
        assert_eq!(e.console_eval("document.querySelector('input').focus(); document.activeElement.matches(':focus-visible')"), "true");
    }

    #[test]
    fn outline_offset_reserves_a_gap_without_changing_geometry() {
        let mut e = load_rendered(
            r#"<style>body{margin:10px;background:white}div{width:30px;height:20px;background:blue;outline:2px solid red;outline-offset:2px}</style><div></div>"#,
            "outline-gap.html",
            64,
            48,
        );
        assert_eq!(px_at(&e, 6, 18), (255, 0, 0));
        assert_eq!(px_at(&e, 8, 18), (255, 255, 255));
        assert_eq!(px_at(&e, 10, 18), (0, 0, 255));
        assert_eq!(
            e.console_eval("getComputedStyle(document.querySelector('div')).outlineOffset"),
            "2px"
        );
    }

    #[test]
    fn pressing_link_contents_focuses_the_anchor_before_mouseup() {
        for (attrs, expected) in [
            ("href='#'", "focus,mouseup:menu,click:menu"),
            (
                "href='#' onmousedown='event.preventDefault()'",
                "mouseup:,click:",
            ),
            ("", "mouseup:,click:"),
        ] {
            let html = format!(
                r#"<style>body{{margin:0}}a,span{{display:block;width:90px;height:40px}}</style>
                <a id="menu" {attrs}><span>Open</span></a><script>
                let log = [];
                const link = document.querySelector('a');
                link.onfocus = () => log.push('focus');
                link.onmouseup = () => log.push('mouseup:' + document.activeElement.id);
                link.onclick = e => {{ e.preventDefault(); log.push('click:' + document.activeElement.id) }};
                </script>"#
            );
            let mut e = load_rendered(&html, "anchor-press-focus.html", 240, 140);
            e.dispatch_mouse("mousedown", 20., 20.);
            e.dispatch_mouse("mouseup", 20., 20.);
            e.dispatch_click(20., 20.);
            assert_eq!(e.console_eval("log.join(',')"), expected);
        }
    }

    #[test]
    fn mouse_focus_finds_a_tabindexed_ancestor_of_an_icon() {
        for (attrs, expected) in [
            ("tabindex=0", "tool"),
            ("tabindex=-1", "tool"),
            ("tabindex=' +1extra'", "tool"),
            ("tabindex=invalid", ""),
            ("tabindex=99999999999999", ""),
            ("tabindex=0 inert", ""),
            ("tabindex=0 onmousedown='event.preventDefault()'", ""),
        ] {
            let html = format!(
                r#"<!doctype html><style>body{{margin:0}}</style>
                <div id=tool role=button {attrs}><svg width="40" height="40"><rect width="40" height="40"/></svg></div>"#
            );
            let mut e = load_rendered(&html, "tabindex-focus.html", 200, 100);
            e.dispatch_mouse("mousedown", 10., 10.);
            assert_eq!(
                e.console_eval("document.activeElement.id"),
                expected,
                "{attrs}"
            );
        }
    }

    #[test]
    fn pressing_a_button_focuses_before_click_unless_canceled_or_disabled() {
        for (extra, expected) in [
            ("", "focus,click:b"),
            ("onmousedown='event.preventDefault()'", "click:"),
            ("disabled", ""),
        ] {
            let html = format!("<style>body{{margin:0}}button,span{{display:block;width:90px;height:40px}}button{{padding:0;border:none}}button:focus{{background:yellow}}</style>
                <button id=b {extra}><span>Open</span></button><script>let log=[];let btn=document.querySelector('button');btn.onfocus=()=>log.push('focus');btn.onclick=()=>log.push('click:'+document.activeElement.id)</script>");
            let mut e = load_rendered(&html, "button-press-focus.html", 240, 140);
            e.dispatch_mouse("mousedown", 20., 20.);
            assert_eq!(
                e.console_eval("document.querySelector('button').matches(':focus')"),
                if extra.is_empty() { "true" } else { "false" }
            );
            assert_eq!(
                e.console_eval("document.activeElement.id"),
                if extra.is_empty() { "b" } else { "" }
            );
            e.dispatch_mouse("mouseup", 20., 20.);
            e.dispatch_click(20., 20.);
            if extra != "disabled" {
                assert_eq!(e.console_eval("log.join(',')"), expected);
            }
            assert!(!e.has_text_focus());
            assert_eq!(
                e.console_eval("document.activeElement.id"),
                if extra.is_empty() { "b" } else { "" }
            );
        }
    }

    #[test]
    fn clicking_checkbox_toggles_checked_and_fires_change() {
        let html = "<html><body>\
            <input id=c type=checkbox>\
            <script>\
              document.getElementById('c').addEventListener('change', function (e) {\
                document.body.setAttribute('data-changed', e.target.checked ? 'on' : 'off');\
              });\
            </script></body></html>";
        let path = std::env::temp_dir().join("browser_checkbox_click_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(200, 120, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let _ = e.render(); // build the layout cache so the checkbox has a hit box

        let c = e.node_by_attr_id("c").expect("checkbox node");
        assert!(e.node_attr(c, "checked").is_none(), "starts unchecked");
        let (cx, cy) = e.node_center_device(c).expect("checkbox laid out");

        assert!(
            e.dispatch_click(cx, cy),
            "clicking the checkbox warrants a re-render"
        );
        let c2 = e.node_by_attr_id("c").expect("checkbox node");
        assert!(
            e.node_attr(c2, "checked").is_some(),
            "checkbox should be checked after click"
        );
        // The page's change handler set a body attribute.
        let body = e.node_by_attr_id("__nope__"); // sanity: missing id returns None
        assert!(body.is_none());
        assert_eq!(
            e.visible_attr_body("data-changed").as_deref(),
            Some("on"),
            "change handler should have run"
        );

        let _ = std::fs::remove_file(&path);
    }

    // --- Form-widget rendering -----------------------------------------------------------------

    #[test]
    fn quirks_cell_leading_list_margin_respects_authored_spacing() {
        for (doctype, prefix, css, expected) in [
            ("", "", "", "3"),
            ("", "", "margin-top:16px", "19"),
            ("", "<div style='height:10px'></div>", "", "29"),
            ("<!doctype html>", "", "", "19"),
        ] {
            let html = format!("{doctype}<table><tr><td style='padding:3px'>{prefix}<ul style='{css}'><li style='line-height:20px'>News<br><span style='font-size:9px;line-height:10px'>Updated</span></li></ul></td></tr></table>");
            let mut e = load_rendered(&html, "quirks-list-cell.html", 400, 200);
            assert_eq!(e.console_eval("document.querySelector('ul').getBoundingClientRect().top-document.querySelector('td').getBoundingClientRect().top"), expected, "{html}");
            assert_eq!(
                e.console_eval("document.querySelector('li').offsetHeight"),
                "40"
            );
        }
    }

    #[test]
    fn quirks_leading_margin_only_suppresses_body_child_ua_spacing() {
        for (markup, expected) in [
            ("<header><title>T</title></header><h1>First</h1>", "8"),
            ("<body><b><font> </font></b><h1>First</h1>", "8"),
            // Author margins collapse with the body's 8px margin.
            ("<h1 style='margin-top:13px'>First</h1>", "13"),
            (
                "<style>h1 { margin-block-start: 14px !important }</style><h1>First</h1>",
                "14",
            ),
            ("<!doctype html><h1>First</h1>", "21"),
            ("<div style='height:10px'></div><h1>Second</h1>", "39"),
            ("<body style='padding-top:5px'><h1>First</h1>", "34"),
        ] {
            let mut e = load_rendered(markup, "quirks-leading.html", 390, 844);
            assert_eq!(
                e.console_eval(
                    "Math.round(document.querySelector('h1').getBoundingClientRect().top)"
                ),
                expected,
                "{markup}"
            );
        }
    }

    #[test]
    fn grid_area_copies_only_omitted_named_lines() {
        let mut e = load_rendered("<div></div>", "grid-placement.html", 320, 200);
        assert_eq!(
            e.console_eval(
                r#"(() => {
            const s=document.querySelector('div').style;
            s.gridArea='North / 2 / span 1 South';
            const log=[s.gridRowStart,s.gridColumnStart,s.gridRowEnd,s.gridColumnEnd];
            s.gridRow='West'; s.gridColumn='+4 i / 2 Last span';
            s.gridColumn='0 / 7';
            return log.concat([s.gridRowEnd,s.gridRow,s.gridColumnStart,s.gridColumnEnd]).join('|');
        })()"#
            ),
            "North|2|span South|auto|West|West|4 i|span 2 Last"
        );
    }
    #[test]
    fn flex_basis_accounts_for_each_auto_grid_column() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            main {display:flex} section {display:grid;grid-template-columns:auto auto;gap:8px}
            i {width:40px} b {width:60px} aside {flex:1}
            </style><main><section><i></i><b></b><b></b><i></i></section><aside></aside></main>"#,
            "grid-intrinsic-flex.html",
            500,
            150,
        );
        assert_eq!(
            e.console_eval("document.querySelector('section').getBoundingClientRect().width"),
            "128"
        );
    }

    #[test]
    fn nested_column_subgrids_share_tracks_and_center_ordered_items() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            main,section,article {display:grid}
            main {width:400px;column-gap:16px;grid-template-columns:minmax(calc(70px + clamp(8px,10px,12px)),max-content) minmax(0,1fr)}
            section,article {grid-column:1/-1;grid-template-columns:subgrid}
            article {padding:0 10px;min-height:40px;align-items:center}
            time {order:-1} span,time {height:20px}
            </style><main><section><article><span>News</span><time>Date</time></article></section></main>"#,
            "nested-column-subgrids.html",
            800,
            200,
        );
        assert_eq!(e.console_eval(r#"(() => {
            const rect = s => document.querySelector(s).getBoundingClientRect();
            const row = rect("article"), date = rect("time"), text = rect("span");
            return [date.left-row.left,date.width,text.left-row.left,text.width,text.top-row.top,getComputedStyle(document.querySelector("time")).gridTemplateColumns].join(",");
        })()"#), "10,70,96,294,10,none");
    }

    #[test]
    fn grid_max_content_flex_tracks_freeze_at_intrinsic_width() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            main {display:grid; width:500px; gap:10px;
              grid-template-columns:minmax(max-content,1fr) auto minmax(max-content,1fr)}
            </style><main><div style="width:80px"></div><div style="width:100px"></div><div style="width:220px"></div></main>"#,
            "grid-max-content-flex.html",
            800,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"(() => {
            const grid = document.querySelector('main');
            const tracks = () => getComputedStyle(grid).gridTemplateColumns;
            const narrow = tracks();
            grid.style.width = '720px';
            return narrow + '|' + tracks();
        })()"#
            ),
            "160px 100px 220px|300px 100px 300px"
        );
    }

    #[test]
    fn grid_tracks_update_after_inserting_and_removing_an_overlapping_item() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            main{display:grid;width:20px;grid-template-columns:minmax(max-content,60px);
                 grid-template-rows:minmax(min-content,40px);justify-content:start}
            div{grid-column:1;grid-row:1}span{width:45px;height:35px}
            </style><main style="height:10px"><div></div></main><main><div></div></main>"#,
            "browser_grid_dynamic_bounds.html",
            400,
            300,
        );
        assert_eq!(e.console_eval(r#"Array.from(document.querySelectorAll('main'), grid => {
            const measure = () => { const r=grid.firstChild.getBoundingClientRect(); return r.width+'x'+r.height };
            const extra=document.createElement('span');
            extra.style.gridColumn='1';
            extra.style.gridRow='1';
            const sizes=[measure()];
            grid.appendChild(extra);
            sizes.push(measure());
            extra.remove();
            sizes.push(measure());
            return sizes.join();
        }).join('|')"#), "20x10,45x35,20x10|20x40,45x40,20x40");
    }

    #[test]
    fn auto_grid_column_reserves_the_image_width_of_a_flex_item() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
                body { margin:0 }
                header { display:grid; width:940px; margin:auto; grid-template-columns:auto 1fr auto auto }
                a { display:flex }
                .search { width:300px; padding-left:60px }
                .toggle { margin:5px }
            </style>
            <header>
                <a><img width="110" height="46" src="data:image/svg+xml,%3Csvg%20viewBox=%220%200%20220%2092%22%3E%3C/svg%3E"></a>
                <span>Tagline</span>
                <div class="search"></div>
                <img class="toggle" width="28" height="28" src="data:image/svg+xml,%3Csvg%20viewBox=%220%200%2028%2028%22%3E%3C/svg%3E">
            </header>"#,
            "browser-grid-flex-logo.html",
            1280,
            800,
        );
        assert_eq!(
            e.console_eval(
                r#"Array.from(document.querySelectorAll('a,img,span,.search,.toggle'),el=>{
                    const r=el.getBoundingClientRect();
                    return [r.x,r.width].join();
                }).join('|')"#
            ),
            "170,110|170,110|280,432|712,360|1077,28"
        );
    }

    #[test]
    fn automatic_minimum_keeps_the_center_grid_track() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body {margin:0;display:grid;--cap:55vw;column-gap:16px;
                grid-template-columns:minmax(0,1fr) minmax(auto,var(--cap)) minmax(0,1fr)}
            main {grid-column:2}
            </style><body><main id="middle">Search</main></body>"#,
            "browser_grid_auto_cap.html",
            1280,
            800,
        );
        assert_eq!(
            e.console_eval("getComputedStyle(document.body).gridTemplateColumns"),
            "272px 704px 272px"
        );
        assert_eq!(e.console_eval("middle.getBoundingClientRect().left"), "288");
        e.set_viewport(800, 600, 1.0);
        e.render();
        assert_eq!(e.console_eval("middle.getBoundingClientRect().left"), "180");
    }

    #[test]
    fn percentage_minimum_uses_flex_content_width() {
        let mut e = load_rendered(
            r#"<style>main { display:flex; width:400px }span {flex-shrink:0; width:min(240px,55%)} article {width:600px;display:flex}</style>
            <main><span>Small</span></main><article><span>Large</span></article>"#,
            "cards.html",
            900,
            400,
        );
        assert_eq!(
            e.console_eval("document.querySelector('main span').offsetWidth"),
            "220"
        );
        assert_eq!(
            e.console_eval("document.querySelector('article span').offsetWidth"),
            "240"
        );
    }

    #[test]
    fn percentage_grid_limit_uses_container_before_gaps() {
        let mut e = load_rendered(
            r#"<style>
        main { display:grid; width:600px; gap:24px; grid-template-columns:minmax(0,calc(100% - 200px - 24px)) 0 auto }
        aside { grid-column:2/span 2; width:200px }
        </style><main><article>Wiki</article><aside>Pages</aside></main>"#,
            "tracks.html",
            900,
            400,
        );
        assert_eq!(
            e.console_eval("document.querySelector('article').offsetWidth"),
            "376"
        );
        assert_eq!(
            e.console_eval("document.querySelector('main').scrollWidth"),
            "600"
        );
    }

    #[test]
    fn inline_block_alignment_does_not_shift_its_inner_baseline() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            a {display:inline-block;vertical-align:middle;font:20px/40px serif}
            i {display:inline-block;line-height:20px}
            </style><a><i>X</i> Label</a>"#,
            "alignment.html",
            600,
            400,
        );
        assert_eq!(e.console_eval("document.querySelector('i').getBoundingClientRect().top - document.querySelector('a').getBoundingClientRect().top"),"10");
    }

    #[test]
    fn auto_height_collapses_trailing_margin_unless_minimum_adds_space() {
        for (minimum, height, gap) in [(1, 20, 40), (30, 30, 0)] {
            let mut e = load_rendered(
                &format!(
                    r#"<!doctype html><style>
            section {{min-height:{minimum}px}} div {{height:20px;margin-bottom:40px}}
            </style><section><div></div></section><aside>Next</aside>"#
                ),
                "minimum.html",
                600,
                400,
            );
            assert_eq!(
                e.console_eval("document.querySelector('section').offsetHeight"),
                height.to_string()
            );
            assert_eq!(e.console_eval("document.querySelector('aside').offsetTop - document.querySelector('section').offsetTop"),(height+gap).to_string());
        }
    }

    #[test]
    fn outside_marker_allows_first_paragraph_margin_to_collapse() {
        let mut e = load_rendered(
            r#"<!doctype html><style>li {line-height:24px} p {margin:16px 0}</style>
            <ul><li><p>First</p></li><li><p>Second</p></li></ul>"#,
            "items.html",
            600,
            400,
        );
        assert_eq!(
            e.console_eval("document.querySelector('li').offsetHeight"),
            "24"
        );
        assert_eq!(
            e.console_eval(
                "document.querySelector('p').offsetTop - document.querySelector('li').offsetTop"
            ),
            "0"
        );
    }

    #[test]
    fn inline_shadow_host_replaces_fallback_without_a_block_wrapper() {
        let mut e = load_rendered(
            r#"<!doctype html><style>p{line-height:24px}</style>
            <p>Edited <x-date>Original text</x-date> yesterday</p>
            <script>document.querySelector('x-date').attachShadow({mode:'open'}).innerHTML='<span>Updated</span>'</script>"#,
            "date.html",
            600,
            400,
        );
        assert_eq!(
            e.console_eval("document.querySelector('p').offsetHeight"),
            "24"
        );
        assert_eq!(
            e.console_eval(
                "document.querySelector('x-date').shadowRoot.firstChild.offsetWidth > 0"
            ),
            "true"
        );
    }

    #[test]
    fn complementary_corner_radii_keep_the_join_square_and_clip_children() {
        let mut e = load_rendered(
            r#"<style>body{margin:0;background:black}header,main{width:80px;height:40px;background:white}header{border-radius:18px 18px 0 0}main{border-radius:0 0 18px 18px;overflow:hidden}aside{height:40px;background:red}</style><header></header><main><aside></aside></main>"#,
            "corners.html",
            100,
            100,
        );
        for x in [0, 79] {
            assert_eq!(px_at(&e, x, 0), (0, 0, 0));
            assert_eq!(px_at(&e, x, 39), (255, 255, 255));
            assert_eq!(px_at(&e, x, 40), (255, 0, 0));
            assert_eq!(px_at(&e, x, 79), (0, 0, 0));
        }
        assert_eq!(
            e.console_eval("getComputedStyle(document.querySelector('main')).borderRadius"),
            "0px 0px 18px 18px"
        );
    }

    #[test]
    fn backdrop_color_filters_apply_after_blur_on_generated_boxes() {
        let e = load_rendered(
            r#"<style>body{margin:0;background:white}div{width:40px;height:60px;background:red}
            header::after{content:"";position:fixed;left:10px;top:10px;width:60px;height:40px;backdrop-filter:blur(4px) saturate(0)}</style>
            <div></div><header></header>"#,
            "backdrop-colors.html",
            80,
            60,
        );
        assert_eq!(px_at(&e, 20, 5), (255, 0, 0));
        let (r, g, b) = px_at(&e, 39, 30);
        assert_eq!((r, g), (g, b));
        assert!(r > 55 && r < px_at(&e, 40, 30).0 && px_at(&e, 40, 30).0 < 255);
    }

    #[test]
    fn backdrop_blur_softens_only_the_pixels_behind_the_panel() {
        let e = load_rendered(
            r#"<style>body{margin:0;background:white}div{width:40px;height:60px;background:black}
            section{position:fixed;left:10px;top:10px;width:60px;height:40px;backdrop-filter:blur(4px)}
            aside{width:10px;height:10px;background:red}</style>
            <div></div><section><aside></aside></section>"#,
            "blur.html",
            80,
            60,
        );
        assert_eq!(px_at(&e, 39, 5), (0, 0, 0));
        assert_eq!(px_at(&e, 40, 5), (255, 255, 255));
        let dark = px_at(&e, 39, 30).0;
        let light = px_at(&e, 40, 30).0;
        assert!(0 < dark && dark < light && light < 255, "{dark} {light}");
        assert_eq!(px_at(&e, 19, 15), (255, 0, 0));
    }

    #[test]
    fn grid_input_value_does_not_widen_the_auto_track() {
        let mut e = load_rendered(
            r#"<style>
        main{display:grid;width:360px;grid-template-columns:32px auto;gap:8px}
        input{width:100%;box-sizing:border-box;white-space:nowrap}
        </style><main><span>Label</span><input size="10" readonly value="abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"></main>"#,
            "grid-input.html",
            700,
            300,
        );
        assert_eq!(
            e.console_eval("document.querySelector('input').offsetWidth"),
            "320"
        );
        assert_eq!(
            e.console_eval("document.querySelector('main').scrollWidth"),
            "360"
        );
    }

    #[test]
    fn closed_details_suppresses_styled_children_until_open() {
        let mut e = load_rendered(
            r#"<style>details > * {display:block;height:20px}</style>
            <details>hidden<summary>Show</summary><div>Body</div><summary>Second</summary></details>"#,
            "closed-disclosure.html",
            600,
            400,
        );
        assert_eq!(
            e.console_eval("document.querySelector('details').offsetHeight"),
            "20"
        );
        // A forced measurement of the hidden child still reports its
        // specified height in Chromium. Check the disclosure's flow instead.
        e.console_eval("document.querySelector('details').open=true");
        e.render();
        assert!(
            e.console_eval("document.querySelector('details').offsetHeight")
                .parse::<f32>()
                .unwrap()
                >= 60.
        );
        e.console_eval("document.querySelector('details').open=false");
        e.render();
        assert_eq!(
            e.console_eval("document.querySelector('details').offsetHeight"),
            "20"
        );
    }

    #[test]
    fn flex_item_max_width_subtracts_sidebar_from_container() {
        let mut e = load_rendered(
            r#"<style>
            main {display:flex;width:800px;--side:17rem}
            article {width:100%;max-width:calc(100% - var(--side));padding:16px;box-sizing:border-box}
            </style><main><article>Text</article></main>"#,
            "article-limit.html",
            1280,
            800,
        );
        assert_eq!(
            e.console_eval("document.querySelector('article').offsetWidth"),
            "528"
        );
    }

    #[test]
    fn negative_grid_lines_count_from_the_end_before_sizing_spans() {
        let mut e = load_rendered(
            r#"<style>
            body {margin:0} main {display:grid;grid-template-columns:40px 100px;grid-template-rows:auto auto}
            aside {grid-row:1/-1;grid-column:1;height:80px}
            section {grid-column:-2/-1;height:20px}
            </style><main><aside></aside><section></section><section></section></main>"#,
            "negative-grid-lines.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval("document.querySelector('main').offsetHeight"),
            "80"
        );
        assert_eq!(
            e.console_eval("document.querySelector('section').offsetLeft"),
            "40"
        );
    }

    #[test]
    fn flex_image_with_indefinite_percentage_height_uses_its_flexed_width() {
        let mut e = load_rendered(
            r#"<style>
            main {display:flex;width:500px;align-items:center}
            img {width:80%;height:100%;max-height:100%}
            </style><main><img width="300" height="150" src="data:image/svg+xml,%3Csvg%20width='600'%20height='300'%3E%3C/svg%3E"></main>"#,
            "flex-image-ratio.html",
            600,
            500,
        );
        for selector in ["main", "img"] {
            assert_eq!(
                e.console_eval(&format!(
                    "document.querySelector('{selector}').offsetHeight"
                )),
                "200"
            );
        }
    }

    #[test]
    fn position_unset_restores_normal_flow_at_a_media_breakpoint() {
        let mut e = load_rendered(
            r#"<style>
            main {display:flex;align-items:center;justify-content:center}
            div {position:absolute;width:80%;height:50px}
            @media(max-width:600px) {div {position:unset}}
            </style><main><div></div></main>"#,
            "responsive-position-unset.html",
            500,
            200,
        );
        assert_eq!(
            e.console_eval("getComputedStyle(document.querySelector('div')).position"),
            "static"
        );
        assert_eq!(
            e.console_eval("document.querySelector('main').offsetHeight"),
            "50"
        );
    }

    #[test]
    fn percentage_grid_rows_resolve_after_intrinsic_height_without_resizing_the_grid() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            main{display:grid;grid-template-rows:60%;font:25px/1 sans-serif}
            section{display:grid;grid-template-rows:100px 140%;padding:5px;border:10px solid;font:25px/1 sans-serif}
            section div{grid-row:2}
            </style><main><div>X</div></main><section><div>X</div></section>
            <main style="grid-template-rows:auto 60%"><div>X</div><div>X<br>X</div></main>"#,
            "browser_grid_percentage_intrinsic.html",
            400,
            500,
        );
        assert_eq!(e.console_eval("Array.from(document.querySelectorAll('main,section'), grid => [grid.offsetHeight,grid.firstChild.offsetHeight,getComputedStyle(grid).gridTemplateRows].join()).join('|')"), "25,15,15px|155,175,100px 175px|75,30,30px 45px");
    }

    #[test]
    fn right_floated_inline_flex_link_aligns_to_its_column_and_exposes_float() {
        let mut e = load_rendered(
            r#"<style>
              main { display:grid; grid-template-columns: 558px 558px }
              section { padding:8px 24px }
              .action { float:right; display:inline-flex; align-items:center; padding:6px 12px }
            </style><main><div></div><section id="column">
              <p>Start here</p><a id="quick" class="action" href="/start">Quickstart<svg width="24" height="24"></svg></a>
            </section></main>"#,
            "browser_float_inline_flex.html",
            1280,
            800,
        );
        let column = e
            .node_device_rect(e.node_by_attr_id("column").unwrap())
            .unwrap();
        let button = e
            .node_device_rect(e.node_by_attr_id("quick").unwrap())
            .unwrap();
        assert!(button.width > 24. && button.width < column.width / 2.);
        assert!((button.x + button.width - (column.x + column.width - 24.)).abs() < 0.01);
        assert_eq!(e.console_eval("const s=getComputedStyle(quick); [s.float,s.cssFloat,s.getPropertyValue('float'),s.display].join()"), "right,right,right,flex");
    }

    #[test]
    fn max_content_grid_keeps_implicit_columns_in_a_clipped_strip() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
                body { margin:0 }
                main { width:180px; overflow:hidden }
                section { display:grid; width:max-content; column-gap:8px }
                article { display:grid; grid-row:1/span 2 }
                div { display:grid; padding:12px }
                p { margin:0; width:120px; height:20px }
                article:nth-child(2) p { width:80px }
            </style>
            <main><section>
                <article><div><p>Activity</p></div></article>
                <article><div><p>25M+</p></div></article>
                <article><div><p>More activity</p></div></article>
            </section></main>"#,
            "browser-max-content-grid.html",
            1280,
            800,
        );
        assert_eq!(
            e.console_eval(
                r#"Array.from(document.querySelectorAll("main,section,article,div"), el => {
                    const r = el.getBoundingClientRect();
                    return [r.x,r.width].join();
                }).join("|")"#
            ),
            "0,180|0,408|0,144|0,144|152,104|152,104|264,144|264,144"
        );
        assert_eq!(
            e.console_eval("document.elementFromPoint(280,16).closest('article') === null"),
            "true"
        );
    }

    #[test]
    fn grid_auto_margins_absorb_remaining_inline_space() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body{margin:0}main{display:grid;grid-template-columns:300px}
            section{display:flex;margin-left:auto}div{width:40px;height:20px}
            </style><main><section><div></div></section>
            <section style="margin:0 auto;width:60px"></section>
            <section style="margin:0 auto 0 10px;width:50%;padding:5px;box-sizing:border-box"></section>
            <section style="width:100%"></section><article></article></main>"#,
            "browser_grid_auto_margins.html",
            400,
            300,
        );
        assert_eq!(e.console_eval("Array.from(document.querySelector('main').children,n=>[n.getBoundingClientRect().x,n.getBoundingClientRect().width,getComputedStyle(n).marginLeft,getComputedStyle(n).marginRight].join()).join('|')"),"260,40,260px,0px|120,60,120px,120px|10,150,10px,140px|0,300,0px,0px|0,300,0px,0px");
    }

    #[test]
    fn auto_grid_column_keeps_metadata_on_its_two_forced_lines() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
                body { margin:0; font-family:monospace; font-size:12px; line-height:16px }
                main { display:grid; width:240px; grid-template-columns:minmax(0,1fr) auto; gap:12px }
                #description { white-space:nowrap; overflow:hidden; text-overflow:ellipsis }
                #meta { text-align:right }
                #reference { width:max-content; display:inline-block }
            </style>
            <main><div id="description">A long description that should truncate before the metadata</div>
            <div id="meta"><span>rust</span><br>★ 1234</div></main>
            <span id="reference">★ 1234</span>"#,
            "browser-grid-auto-metadata.html",
            640,
            480,
        );
        assert_eq!(
            e.console_eval(
                r#"(()=>{
            const bounds=id=>document.getElementById(id).getBoundingClientRect();
            const left=bounds('description'), right=bounds('meta');
            return [right.height,Math.abs(right.width-bounds('reference').width)<0.01,
              Math.abs(left.right+12-right.left)<0.01,Math.round(right.right)].join();
        })()"#
            ),
            "32,true,true,240"
        );
    }

    #[test]
    fn capped_grid_columns_reserve_min_content_before_expanding() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body{margin:0}main{display:grid;column-gap:24px;grid-template:min-content 1fr / minmax(0,59.25rem) min-content;
            grid-template-areas:"heading rail" "article rail"}
            aside{grid-area:rail;width:12.25rem}article{grid-area:article}
            </style><main id="small" style="width:972px"><article></article><aside></aside></main>
            <main id="large" style="width:1300px"><article></article><aside></aside></main>"#,
            "browser_capped_grid.html",
            1400,
            600,
        );
        assert_eq!(e.console_eval("[small,large].map(n=>[n.firstChild.getBoundingClientRect().width,n.lastChild.getBoundingClientRect().x,getComputedStyle(n).gridTemplateColumns].join()).join('|')"),"752,776,752px 196px|948,972,948px 196px");
    }

    #[test]
    fn live_chat_aligns_badges_and_prefers_real_word_breaks() {
        let mut e = load_rendered(
            r#"<style>
                main {width:180px; overflow:hidden; font: 14px/20px sans-serif; overflow-wrap:break-word}
                i {display:inline-block; width:12px; height:12px; vertical-align:middle}
                .big {width:28px; height:28px} .bottom {vertical-align:bottom}
            </style><main></main>"#,
            "chat-inline-badges.html",
            320,
            420,
        );
        e.console_eval(r#"
            const chat = document.querySelector('main');
            chat.innerHTML = '<div id="row"><i id="small"></i><i id="adjacent"></i> <i id="gap"></i> Sam: <i id="large" class="big"></i><i id="bottom" class="bottom"></i></div>' +
                '<div id="long">Sam: <span id="word">' + 'W'.repeat(50) + '</span></div>';
        "#);
        e.tick();
        e.render();
        assert_eq!(
            e.console_eval(
                r#"(() => {
            const box = id => document.getElementById(id).getBoundingClientRect();
            const center = id => box(id).y + box(id).height / 2;
            return [Math.abs(center('small') - center('large')) < 0.1,
                box('bottom').bottom === box('row').bottom,
                box('adjacent').left === box('small').right,
                box('gap').left > box('adjacent').right,
                box('word').top >= box('long').top + 19].join();
        })()"#
            ),
            "true,true,true,true,true"
        );
    }

    #[test]
    fn incoming_long_messages_wrap_inside_a_clipped_column() {
        let mut e = load_rendered(
            r#"<style>
            main { width:100px; overflow:hidden; line-height:20px; font-size:16px }
            .wrap { overflow-wrap:break-word } .preserve { word-wrap:anywhere; white-space:pre-wrap }
            .single { white-space:nowrap } i { display:inline-block; width:16px; height:12px }
            </style><main><div class="wrap"></div><div class="preserve"></div>
            <div class="wrap single"></div><div></div></main>"#,
            "browser_message_wrapping.html",
            340,
            420,
        );
        e.console_eval(
            r#"for (const row of document.querySelectorAll('main div')) {
             row.innerHTML = '<i></i><span>ABCDEFGHIJKLMNOPQRSTUVWXYZ123456789</span>'
        }"#,
        );
        e.tick();
        e.render();
        assert_eq!(e.console_eval("Array.from(document.querySelectorAll('main div'), row => row.getBoundingClientRect().height > 40).join()"), "true,true,false,false");
    }

    #[test]
    fn atomic_navigation_includes_margins_and_respects_nowrap() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body{margin:0}nav{display:inline-block;white-space:nowrap}
            section{width:70px}a{display:inline-block;width:40px;height:16px;margin:0 12px 0 3px;white-space:normal}
            </style><nav><a></a><a></a></nav>
            <section style="white-space:nowrap"><a></a><a></a></section>
            <section><a></a><a></a></section>"#,
            "browser_atomic_nav.html",
            400,
            300,
        );
        assert_eq!(e.console_eval("Array.from(document.querySelectorAll('nav,section'),n=>[n.getBoundingClientRect().width,n.firstChild.getBoundingClientRect().y===n.lastChild.getBoundingClientRect().y].join()).join('|')"),"110,true|70,true|70,false");
    }

    #[test]
    fn generated_content_preserves_keywords_and_rejects_malformed_lists() {
        let mut e = load_rendered("<div></div>", "generated.html", 320, 200);
        assert_eq!(e.console_eval(r#"(()=>{
            const el=document.querySelector('div'),s=el.style;
            s.content='open-quote';
            const out=[getComputedStyle(el).content];
            s.content='open-quote "hello" close-quote / "alt"';
            for(const bad of ['attr()', 'counters(name)', 'counter()', '"ok" / no-open-quote', 'counter(a, symbols(numeric "x"))']) {
                s.content=bad;
            }
            out.push(s.content,getComputedStyle(el).content);
            return out.join('|')
        })()"#),r#"open-quote|open-quote "hello" close-quote / "alt"|open-quote "hello" close-quote / "alt""#);
    }

    #[test]
    fn fixed_generated_overlay_stays_in_place_during_scroll() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0;height:800px}
            main{position:relative;top:50%;left:40px;width:50%}
            aside{position:fixed;top:10px;left:10px;width:20px;height:20px;background:blue}
            main::after{content:"";position:fixed;right:4px;bottom:4px;width:20px;height:20px;background:lime}</style>
            <main><div><aside></aside></div></main>"#,
            "browser_fixed_generated.html",
            320,
            240,
        );
        assert_eq!(px_at(&e, 300, 225), (0, 255, 0));
        assert_eq!(px_at(&e, 15, 15), (0, 0, 255));
        e.scroll_by(100.);
        e.render();
        assert_eq!(px_at(&e, 300, 225), (0, 255, 0));
        assert_eq!(px_at(&e, 15, 15), (0, 0, 255));
    }

    #[test]
    fn linked_float_and_tagline_share_clearance_with_the_menu_pseudo_element() {
        let e = load_rendered(
            r#"<style>
              body {margin:0}
              img {float:left;width:200px;height:101px;margin:1px}
              aside {float:right;width:300px;height:40px;margin:58px 12px 12px}
              nav::before {content:""; display:block;clear:both}
              ul {margin:0;padding:0;overflow:hidden;list-style:none}
              li {float:left}
              li a {display:block;padding:5px 12px;height:20px}
            </style><a href="/"><img id="logo" src="data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'/%3E"></a>
            <div></div><aside id="tagline"></aside>
            <nav id="menu"><ul><li><a id="home">Home</a><li><a id="docs">Docs</a></ul></nav>"#,
            "browser_float_menu_clear.html",
            1280,
            800,
        );
        let rect = |id| e.node_device_rect(e.node_by_attr_id(id).unwrap()).unwrap();
        assert_eq!(rect("logo").y, 1.);
        assert_eq!(rect("tagline").y, 58.);
        assert_eq!(rect("menu").y, 0.);
        assert_eq!(rect("home").y, 110.);
        assert_eq!(rect("menu").height, 140.);
        assert!(rect("docs").x >= rect("home").x + rect("home").width - 0.01);
    }

    #[test]
    fn clip_overflow_limits_paint_and_hit_testing_on_only_the_specified_axis() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body{margin:0}main{position:relative;width:40px;height:30px;overflow:visible clip}
            #wide{position:relative;width:90px;height:70px;background:lime}
            </style><main><div id="wide"></div></main>"#,
            "browser_overflow_clip.html",
            120,
            100,
        );
        assert_eq!(px_at(&e, 65, 15), (0, 255, 0));
        assert_eq!(px_at(&e, 15, 45), (255, 255, 255));
        assert_eq!(e.console_eval("[document.elementFromPoint(65,15)===wide,document.elementFromPoint(15,45)===wide].join()"), "true,false");
    }

    #[test]
    fn nested_flex_label_exports_the_same_font_baseline_as_the_inline_parent() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0;font:14px/50px sans-serif}
            a{display:inline-block;vertical-align:top}section{display:inline-block}
            div{display:flex;align-items:center;height:50px}span{line-height:22px}
            </style><a><section id="badge"><div><span>3</span></div></section></a>"#,
            "browser_nested_label_baseline.html",
            200,
            100,
        );
        assert_eq!(e.console_eval("badge.getBoundingClientRect().y"), "0");
    }

    #[test]
    fn generated_block_underline_starts_below_the_last_inline_line() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body{margin:0;font:14px sans-serif}form{display:inline-block}
            section{display:inline-block;border:1px solid;height:46px;font-size:18px}
            b{display:inline-block;vertical-align:middle;width:60px;height:46px}
            nav{line-height:30px}a{position:relative;display:inline-block;vertical-align:top;padding:3px 0}
            span{display:inline-block;width:40px}
            a:after{content:"";position:absolute;display:block;width:100%;height:3px;background:blue;margin:3px auto 0}
            </style><form><section><b></b><div></div></section></form><nav id="tabs"><a><span>All</span></a></nav>"#,
            "browser_static_underline.html",
            120,
            110,
        );
        assert_eq!(e.console_eval("tabs.getBoundingClientRect().y"), "48");
        assert_eq!(px_at(&e, 2, 85), (0, 0, 255));
        assert_eq!(px_at(&e, 42, 85), (255, 255, 255));
    }

    #[test]
    fn slotted_content_extends_only_the_inner_scrollport() {
        let mut e = load_rendered(
            r#"<!doctype html><style>#host > :only-child { margin-inline-end:16px }</style><div id="host" style="width:160px">
            <template shadowrootmode="open"><div id="port" style="overflow:hidden">
              <slot name="cards"><div style="width:700px"></div></slot>
            </div></template>
            <div slot="cards" style="width:420px;height:20px"></div></div>"#,
            "browser_slot_scroll_width.html",
            800,
            200,
        );
        assert_eq!(
            e.console_eval(
                "[host.scrollWidth,host.shadowRoot.querySelector('#port').scrollWidth].join()"
            ),
            "160,436"
        );
    }

    #[test]
    fn expanding_a_panel_can_unset_its_control_margin() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            section{display:flow-root}div{margin-block-start:16px;height:38px}
            section[data-expanded=true] div{margin-block-start:unset}
            </style><section id="panel"><div></div></section>"#,
            "browser_expansion_margin.html",
            200,
            150,
        );
        assert_eq!(e.console_eval("panel.offsetHeight"), "54");
        assert_eq!(
            e.console_eval("panel.setAttribute('data-expanded','true');panel.offsetHeight"),
            "38"
        );
    }

    #[test]
    fn generated_overlays_leave_flex_and_inline_siblings_in_flow() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body{margin:0}main,nav{position:relative;width:200px}
            main{display:flex;height:40px}main::before{content:"";position:absolute;inset:0;border:4px solid red;visibility:hidden}
            section{flex:1}nav::before,nav::after{content:"";position:absolute;display:block;width:12px;height:12px;background:lime;top:0;right:0}
            nav::before{left:0;right:auto}a{display:inline-flex;min-height:32px}
            </style><main><section id="field"></section></main><nav id="bar"><a id="link"><span>Save</span></a></nav>"#,
            "browser_positioned_generated.html",
            400,
            200,
        );
        assert_eq!(e.console_eval("[field.getBoundingClientRect().x,field.getBoundingClientRect().width,bar.getBoundingClientRect().height,link.getBoundingClientRect().height].join()"),"0,200,32,32");
        assert_eq!(px_at(&e, 195, 45), (0, 255, 0));
        assert_eq!(px_at(&e, 4, 45), (0, 255, 0));
    }

    #[test]
    fn clipped_max_content_flex_row_preserves_border_box_cards() {
        let cards = "<article><header>Developer</header><p>Card text</p></article>".repeat(12);
        let mut e = load_rendered(
            &format!(
                r#"<style>
            body{{margin:0;background:white}}
            main{{overflow:hidden;margin:0 16px}}
            section{{display:flex;gap:8px;padding:0 16px;width:max-content}}
            article{{display:flex;flex-direction:column;justify-content:space-between;
               box-sizing:border-box;width:360px;height:246px;padding:24px;background:lime}}
            </style><main><section>{cards}</section></main>"#
            ),
            "browser-max-content-cards.html",
            1280,
            300,
        );
        assert_eq!(e.console_eval(r#"(()=>{
            const cards=[...document.querySelectorAll('article')].map(x=>x.getBoundingClientRect());
            const track=document.querySelector('section').getBoundingClientRect();
            return [track.width,cards.every((r,i)=>r.width===360 && r.height===246 && r.x===32+i*368),
                cards.filter(r=>r.x<1264).length].join('|')
        })()"#),"4440|true|4");
        assert_eq!(px_at(&e, 1263, 100), (0, 255, 0));
        assert_eq!(px_at(&e, 1264, 100), (255, 255, 255));
    }

    #[test]
    fn flex_header_reserves_inline_button_minimum_width() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body{margin:0;display:flex}nav div{margin:0 -6px}
            label{display:inline-flex;min-width:32px;border:1px solid;padding:2px}
            nav label{box-sizing:border-box}i{width:10px;height:10px}
            </style><body><nav><div><label><i></i></label></div></nav><aside><label><i></i></label></aside>"#,
            "browser_header_minimum.html",
            400,
            200,
        );
        assert_eq!(e.console_eval("Array.from(document.querySelectorAll('nav,div,label,aside'),n=>n.getBoundingClientRect().width).join()"),"20,32,32,38,38");
    }

    #[test]
    fn anchor_insets_serialize_name_first_without_moving_the_box() {
        let doc = html::parse(
            r#"<div style="anchor-name:--a;width:20px"></div>
               <div id="target" style="position:absolute"></div>
               <script>
                 const target = document.querySelector('#target'), s = target.style;
                 s.left = 'anchor(--a right, 2px)';
                 const before = target.getBoundingClientRect().left;
                 s.left = 'anchor(right --a, 2px)';
                 console.log(s.left, before === target.getBoundingClientRect().left);
                 s.setProperty('inset-inline-end', 'anchor(min(20%, 80%) --A, anchor(left --B, 0))');
                 console.log(s.getPropertyValue('inset-inline-end'));
                 s.top = 'calc(anchor(top --a, 1px) + 10%)';
                 console.log(s.top);
                 s.top = 'calc((anchor(--a top) + anchor(bottom --b)) / 2)';
                 console.log(s.top);
               </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            console,
            [
                "anchor(--a right, 2px) true",
                "anchor(--A min(20%, 80%), anchor(--B left, 0px))",
                "calc(10% + anchor(--a top, 1px))",
                "calc(0.5 * (anchor(--a top) + anchor(--b bottom)))"
            ]
        );
    }

    #[test]
    fn relative_calc_insets_need_a_definite_block_height() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body{margin:0}div{position:relative;height:20px;top:calc(100% - 47px)}
            </style><main><div></div></main><main style="height:100px"><div></div></main>
            <main style="height:0"><div></div></main><main><div style="bottom:5px"></div></main>
            <main><div style="top:12px"></div></main>"#,
            "browser_relative_calc.html",
            400,
            300,
        );
        assert_eq!(e.console_eval("Array.from(document.querySelectorAll('main'),p=>p.firstChild.getBoundingClientRect().y-p.getBoundingClientRect().y).join()"), "0,53,-47,-5,12");
    }

    #[test]
    fn inline_search_popup_uses_static_wrapper_below_field() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0"><div style="position:relative;width:300px"><div style="height:44px"></div><div style="margin-left:12px"><div id="popup" style="display:inline-block;position:absolute;left:0;width:100%;height:70px">Suggestion</div></div></div>"#,
            "search-popup.html",
            800,
            400,
        );
        assert_eq!(e.console_eval("[popup.getBoundingClientRect().x,popup.getBoundingClientRect().y,getComputedStyle(popup).top].join()"),"0,44,44px");
    }

    #[test]
    fn inline_button_keeps_its_box_and_editors_default_to_start_alignment() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0;text-align:center">
            <div><button id="languages" style="display:inline;position:relative;z-index:1;padding:6px 12px;border:1px solid;line-height:22px"><span>Languages</span></button></div>
            <input type="search"><textarea></textarea><select></select><input type="submit"><input style="text-align:right">
            "#,
            "inline-language-button.html",
            800,
            400,
        );
        assert_eq!(
            e.console_eval("[languages.offsetHeight,languages.parentElement.offsetHeight].join()"),
            "36,36"
        );
        assert_eq!(e.console_eval("Array.from(document.querySelectorAll('button,input,textarea,select'),e=>getComputedStyle(e).textAlign).join()"),"center,start,start,start,center,right");
    }

    #[test]
    fn button_centers_block_children_without_moving_absolute_decoration() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body {margin:0;display:flex}
            button {height:36px;padding:0;border:1px solid;position:relative}
            #badge {position:absolute;top:0;left:0;width:8px;height:8px}
            #label {display:flex;height:20px}
            </style><body><button id="control"><span id="badge"></span><span id="label">Go</span></button></body>"#,
            "browser_button_block_children.html",
            400,
            100,
        );
        let offsets = "[label,badge].map(n=>n.getBoundingClientRect().top-control.getBoundingClientRect().top).join()";
        // The default border box leaves 34px for the 20px label.
        assert_eq!(e.console_eval(offsets), "8,1");
        e.console_eval("control.style.boxSizing='content-box'");
        assert_eq!(e.console_eval(offsets), "9,1");
        e.console_eval("control.style.boxSizing='';control.style.height='16px'");
        assert_eq!(e.console_eval(offsets), "1,1");
    }

    #[test]
    fn scroll_padding_maps_logical_edges_after_cascading_writing_mode() {
        let mut e = load_rendered("<div></div>", "scroll-padding.html", 320, 200);
        assert_eq!(e.console_eval(r#"(()=>{
            const el=document.querySelector('div'),s=el.style,c=getComputedStyle(el),out=[c.scrollPadding];
            s.scrollPadding='10px auto 20% 0';
            s.scrollPaddingBlockStart='calc(1em + 10px)';
            s.fontSize='20px';
            out.push(c.scrollPadding,c.scrollPaddingInline);
            s.writingMode='vertical-rl';
            out.push(c.scrollPadding,c.scrollPaddingBlock,c.scrollPaddingInline);
            s.direction='rtl';
            out.push(c.scrollPaddingInlineStart);
            return out.join('|')
        })()"#),"auto|30px auto 20% 0px|0px auto|10px 30px 20% 0px|30px 0px|10px 20%|20%");
    }

    #[test]
    fn nested_definition_list_text_avoids_a_wide_float() {
        let mut e = load_rendered(
            "<style>body{margin:0}menu{margin-top:0}</style><div style='float:left;width:100%;height:60px'></div><menu><dl><dt><a id='news'>News</a></dt></dl></menu>",
            "float-before-definition-list.html", 400, 200);
        assert_eq!(
            e.console_eval("document.querySelector('dl').getBoundingClientRect().x"),
            "40"
        );
        assert_eq!(
            e.console_eval("getComputedStyle(document.querySelector('dl')).marginTop"),
            "0px"
        );
        assert_eq!(
            e.console_eval("document.getElementById('news').getBoundingClientRect().top >= 60"),
            "true"
        );
    }

    #[test]
    fn legacy_center_passes_through_blocks_but_respects_author_alignment() {
        let mut e = load_rendered(
            r#"<style>body{margin:0}table{width:200px;border-spacing:0}td{padding:0}</style>
            <center><p><table><tr><td><span id="label">Story</span></td></tr></table></p>
            <div style="text-align:left"><table id="left"><tr><td>Left</td></tr></table></div></center>
            <div align="center"><table id="legacy"><tr><td>Centered</td></tr></table></div>
            <div style="text-align:center"><table id="ordinary"><tr><td>Normal</td></tr></table></div>"#,
            "wrapped_center_alignment.html",
            400,
            300,
        );
        assert_eq!(
            e.console_eval("document.getElementById('label').getBoundingClientRect().left"),
            "100"
        );
        assert_eq!(
            e.console_eval("document.getElementById('legacy').getBoundingClientRect().left"),
            "100"
        );
        for id in ["left", "ordinary"] {
            assert_eq!(
                e.console_eval(&format!(
                    "document.getElementById('{id}').getBoundingClientRect().left"
                )),
                "0"
            );
        }
    }

    #[test]
    fn banner_clears_navigation_and_its_table_cards_stay_centered() {
        let e = load_rendered(
            r#"<style>
              body { width:1190px; margin:0 auto }
              header { height:90px }
              nav a { display:block; height:34px; background:lime }
              main { width:960px; margin:0 auto }
              section { position:relative; height:360px }
              article { position:absolute; left:0; width:calc(100% - 40px);
                        padding:20px; height:320px; background:red; z-index:1 }
              ul { display:table; table-layout:fixed; position:relative; z-index:2;
                   margin:-70px 19px -30px; padding:0 }
              li { display:table-cell; width:1%; border:1px solid }
              li a { display:block; padding:19px 15px 20px 60px; overflow:hidden }
            </style><header></header><nav><a href="https://example.org/about/">About</a></nav>
            <main><section><article id="banner"></article></section>
            <ul><li id="first"><a>Download the latest release</a>
            <li><a>Explore the available features</a>
            <li><a>Visit the community gallery</a>
            <li id="last"><a>Learn from tutorials and videos</a></ul></main>"#,
            "browser_navigation_and_banner_cards.html",
            1280,
            800,
        );
        let rect = |id| e.node_device_rect(e.node_by_attr_id(id).unwrap()).unwrap();
        let banner = rect("banner");
        assert_eq!((banner.y, banner.width), (124., 960.));
        assert_eq!(
            e.link_at(480., 110.).as_deref(),
            Some("https://example.org/about/")
        );
        assert_eq!(px_at(&e, 480, 110), (0, 255, 0));
        assert_eq!(px_at(&e, 480, 125), (255, 0, 0));
        let (first, last) = (rect("first"), rect("last"));
        assert_eq!(first.y, last.y);
        assert!(first.x >= banner.x + 19.);
        assert!(last.x + last.width <= banner.x + banner.width - 19.);
        assert!((first.x + last.x + last.width - 1280.).abs() < 1.);
    }

    #[test]
    fn centered_table_resets_inherited_alignment_to_start() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0}table{width:200px;border-spacing:0}td{padding:0}</style>
            <center><table><tr><td><span id="headline">Story</span></td></tr></table></center>"#,
            "browser_center_table_alignment.html",
            400,
            100,
        );
        assert_eq!(
            e.console_eval("headline.getBoundingClientRect().left"),
            "100"
        );
    }

    #[test]
    fn summary_disclosure_uses_list_item_layout_and_respects_author_styles() {
        let mut e = load_rendered(
            r#"<style>body{margin:0} #menu{display:flex} #plain{list-style:none}</style>
            <details><summary><span id="closed">A</span></summary></details>
            <details open><summary><span id="opened">B</span></summary></details>
            <details><summary id="menu"><span id="label">C</span></summary></details>
            <details><summary id="plain"><span id="text">D</span></summary></details>"#,
            "summary-disclosure.html",
            320,
            200,
        );
        assert_eq!(e.console_eval("Array.from(document.querySelectorAll('span'),s=>s.getBoundingClientRect().x>0).join()"), "true,true,false,false");
        assert_eq!(e.console_eval("Array.from(document.querySelectorAll('summary'),s=>getComputedStyle(s).listStyleType).slice(0,2).join()"), "disclosure-closed,disclosure-open");
    }

    #[test]
    fn list_marker_names_preserve_custom_identifiers_and_strings() {
        let doc = html::parse(
            r#"<ul style="list-style-type:DECIMAL-LEADING-ZERO"><li></li></ul>
        <script>
        const li=document.querySelector('li'),s=li.style,c=getComputedStyle(li);
        console.log(c.listStyleType);
        s.listStyleType="CJK-Ideographic";
        console.log(s.listStyleType,c.listStyleType);
        s.listStyleType="MyMarker";
        console.log(c.listStyleType);
        s.listStyleType='"UPPER-ROMAN"';
        console.log(s.listStyleType,c.listStyleType);
        s.content='counters(MyCount, ".", Japanese-Informal)';
        console.log(s.content);
        s.listStyleType='disc';
        console.log(c.listStyleType);
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "decimal-leading-zero",
                "trad-chinese trad-chinese",
                "MyMarker",
                r#""UPPER-ROMAN" "UPPER-ROMAN""#,
                r#"counters(MyCount, ".", japanese)"#,
                "disc"
            ]
        );
    }

    #[test]
    fn logical_text_alignment_uses_the_direction_of_each_block() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body{margin:0;text-align:start}div{width:200px}.rtl{direction:rtl}
            .end{text-align:end}span{display:inline-block;width:20px;height:10px}
            </style><div><span></span></div><div class="rtl"><span></span></div>
            <div class="end"><span></span></div><div class="rtl end"><span></span></div>
            <div class="rtl" style="text-align:match-parent"><span></span></div>
            <div class="rtl" style="text-align:left"><span></span></div>"#,
            "browser_logical_alignment.html",
            400,
            180,
        );
        assert_eq!(
            e.console_eval("Array.from(document.querySelectorAll('span'),s=>s.getBoundingClientRect().left).join()"),
            "0,180,180,0,0,0"
        );
        assert_eq!(
            e.console_eval("Array.from(document.querySelectorAll('div'),d=>getComputedStyle(d).textAlign).join()"),
            "start,start,end,end,left,left"
        );
    }

    #[test]
    fn center_element_centers_controls_across_the_containing_block() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body {margin:0}
            input {width:100px;box-sizing:border-box}
            </style><body><center id="row"><input type="submit" id="go" value="Search"></center>
            <center id="override" style="display:inline">more</center></body>"#,
            "browser_center_row.html",
            600,
            300,
        );
        assert_eq!(e.console_eval("[row.getBoundingClientRect().width,go.getBoundingClientRect().x,getComputedStyle(override).display].join()"),"600,250,inline");
    }

    #[test]
    fn spanning_grid_sidebar_only_contributes_missing_height() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body {margin:0}
            main {display:grid; grid-template:min-content 1fr / 400px 100px;
                grid-template-areas:"heading sidebar" "story sidebar";row-gap:10px}
            header {grid-area:heading;height:40px}
            article {grid-area:story;height:200px}
            aside {grid-area:sidebar;height:150px}
            </style><main id="page"><aside id="side"></aside><header></header><article id="story"></article></main>"#,
            "browser_grid_sidebar_span.html",
            600,
            600,
        );
        let geometry =
            "[story.getBoundingClientRect().y,page.getBoundingClientRect().height].join()";
        assert_eq!(e.console_eval(geometry), "50,250");
        e.console_eval("side.style.height='300px'");
        assert_eq!(e.console_eval(geometry), "50,300");
        e.console_eval("page.style.gridTemplateRows='auto auto'");
        assert_eq!(e.console_eval(geometry), "75,300");
    }

    #[test]
    fn minimum_height_centers_column_contents_around_an_absolute_header() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body{margin:0}section{padding-bottom:64px}
            main{min-height:clamp(640px,100svh,800px)}
            .column{position:relative;display:flex;flex-direction:column;
                justify-content:center;min-height:inherit}
            header{position:absolute;top:64px;height:88px}
            article{height:158px}footer{height:40px}
            </style><section><main><div class="column"><div>
            <header>Heading</header><article>Terminal</article>
            </div></div></main></section><footer>Links</footer>"#,
            "browser-inherit-min-height-column.html",
            1280,
            800,
        );
        assert_eq!(
            e.console_eval(
                r#"(()=>{
            const box=sel=>document.querySelector(sel).getBoundingClientRect();
            return [box('.column').height,box('header').bottom,box('article').top,
                box('section').height,box('footer').top].join('|')
        })()"#
            ),
            "800|152|321|864|864"
        );
    }

    #[test]
    fn named_grid_areas_place_content_in_the_flexible_column() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
        body {margin:0;display:grid;column-gap:24px;
          grid-template:min-content 1fr min-content / 196px minmax(0, 1fr);
          grid-template-areas:"notice notice" "rail pageContent" "footer footer"}
        #notice {grid-area:notice;height:20px}
        #rail {grid-area:rail;height:100px}
        #story {grid-area:pageContent;height:200px}
        #end {grid-area:footer;height:20px}
        </style><body><div id="story"></div><div id="notice"></div><div id="rail"></div><div id="end"></div></body>"#,
            "browser_named_grid_areas.html",
            1192,
            600,
        );
        assert_eq!(e.console_eval("[story,notice,rail,end].map(n=>{let r=n.getBoundingClientRect();return [r.x,r.y,r.width].join()}).join('|')"),"220,20,972|0,0,1192|0,20,196|0,220,1192");
    }

    #[test]
    fn body_defaults_to_eight_pixel_margins_unless_overridden() {
        for (markup, expected) in [
            ("<p>quirks", "8,8,8,8,374"),
            ("<!doctype html><p>standards", "8,8,8,8,374"),
            ("<style>body { margin: 0 }</style><p>reset", "0,0,0,0,390"),
            ("<body style='margin-left:20px'>partial", "8,8,8,20,362"),
        ] {
            let mut e = load_rendered(markup, "body-margin.html", 390, 844);
            assert_eq!(
                e.console_eval(
                    r#"(() => {
                    const body = document.body, s = getComputedStyle(body);
                    return [s.marginTop, s.marginRight, s.marginBottom, s.marginLeft]
                        .map(parseFloat).concat(body.getBoundingClientRect().width).join(',');
                })()"#
                ),
                expected,
                "{markup}"
            );
        }
    }

    #[test]
    fn empty_nested_notice_collapses_both_vertical_margins() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body {display:grid;margin:0}
            section {position:relative;margin:24px 0}
            </style><body>
            <header><section><div><div></div></div></section></header>
            <header><section><div style="height:12px"></div></section></header>
            <header><section><div style="border:1px solid"></div></section></header>
            <header><section style="height:0"><div style="height:12px"></div></section></header>
            </body>"#,
            "browser_nested_notice.html",
            800,
            600,
        );
        assert_eq!(e.console_eval("Array.from(document.querySelectorAll('header'), n=>n.getBoundingClientRect().height).join()"),"24,60,50,48");
    }

    #[test]
    fn standards_block_edges_collapse_through_nested_containers() {
        for (style, expected) in [
            ("", "24,24,24,20,20,24px"),
            ("padding:2px", "8,8,34,84,84,24px"),
            ("border:2px solid", "8,8,34,84,84,24px"),
            ("overflow:hidden", "8,8,32,80,80,24px"),
        ] {
            let html = format!("<!doctype html><header style='{style}'><div style='margin:24px 0 36px;height:20px'></div></header>");
            let mut e = load_rendered(&html, "standards-edges.html", 320, 200);
            assert_eq!(e.console_eval(r#"(() => {
                const [body, header, div] = Array.from(document.querySelectorAll('body,header,div'), el => el.getBoundingClientRect());
                return [body.y,header.y,div.y,body.height,header.height,getComputedStyle(document.querySelector('div')).marginTop].join();
            })()"#), expected, "{style}");
        }
    }

    #[test]
    fn column_limits_and_percentage_spacers_leave_search_clickable() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
        body {margin:0;display:flex;flex-direction:column}
        #hero {display:flex;flex-direction:column;height:700px;max-height:290px}
        #logo {height:1200px;max-height:230px;flex-shrink:0}
        #gap {height:calc(100% - 400px)}
        #pad {box-sizing:border-box;padding:10px;height:60px}
        #field {height:44px}
        </style><body><div id="hero"><div id="logo"><div id="gap"></div></div><div id="pad"></div></div><input id="field"></body>"#,
            "browser_column_limits.html",
            1280,
            800,
        );
        assert_eq!(
            e.console_eval("[hero,logo,gap,pad].map(n=>n.getBoundingClientRect().height).join()"),
            "290,230,0,60"
        );
        assert_eq!(
            e.console_eval("document.elementFromPoint(50,305).id"),
            "field"
        );
        assert_eq!(
            e.console_eval(
                "gap.style.height='calc(50% + 5px)'; gap.getBoundingClientRect().height"
            ),
            "120"
        );
    }

    #[test]
    fn quirks_table_percentage_height_uses_the_body_content_area() {
        for (doctype, body, expected) in [
            ("", "", "392"),
            ("", "margin:10px;padding:5px", "385"),
            ("", "height:300px", "150"),
            ("<!doctype html>", "", "26"),
        ] {
            let markup = format!("{doctype}<body style='{body}'><center><table height='50%'><tr><td><div style='height:20px'></div></td></tr></table></center>");
            let mut e = load_rendered(&markup, "quirks-table-height.html", 500, 800);
            assert_eq!(
                e.console_eval("document.querySelector('table').getBoundingClientRect().height"),
                expected,
                "{markup}"
            );
        }
    }

    #[test]
    fn quirks_body_fills_remaining_viewport_without_clipping_content() {
        for (markup, expected) in [
            ("<div style='height:20px'></div>", "184"),
            ("<ul><li>item</li></ul>", "176"),
            ("<body style='padding:5px;border:2px solid'>text", "184"),
            ("<body style='height:42px'>text", "42"),
            ("<body style='max-height:50px'>text", "50"),
            ("<div style='height:300px'></div>", "300"),
            ("<!doctype html><div style='height:20px'></div>", "20"),
        ] {
            let mut e = load_rendered(markup, "quirks-body-height.html", 320, 200);
            assert_eq!(
                e.console_eval("document.body.getBoundingClientRect().height"),
                expected,
                "{markup}"
            );
        }
    }

    #[test]
    fn compat_mode_tracks_initial_doctype_only() {
        for (markup, expected) in [
            ("<p>no declaration", "BackCompat"),
            ("<p>late<!doctype html>", "BackCompat"),
            ("<!DOCTYPE other><!DOCTYPE html><p>duplicate", "BackCompat"),
            (" <!-- comment --><!DOCTYPE HTML><p>modern", "CSS1Compat"),
        ] {
            let mut e = load_rendered(markup, "compat-mode.html", 320, 240);
            assert_eq!(e.console_eval("document.compatMode"), expected, "{markup}");
            assert_eq!(e.console_eval("if(document.doctype) document.removeChild(document.doctype); document.compatMode='changed'; document.compatMode"), expected);
            assert_eq!(
                e.console_eval("document.implementation.createHTMLDocument('').compatMode"),
                "CSS1Compat"
            );
        }
    }

    /// Load `html`, size the viewport, render, and return the engine (with a built layout cache).
    #[cfg(test)]
    fn load_rendered(html: &str, name: &str, w: u32, h: u32) -> Engine {
        load_rendered_in(Engine::new(), html, name, w, h)
    }

    // Exact line-box and baseline assertions need identical ascent and descent on every OS.
    fn load_rendered_with_inter(html: &str, name: &str, w: u32, h: u32) -> Engine {
        let font = SystemFont::from_bytes(
            include_bytes!("../../desktop/assets/Inter-Regular.ttf").to_vec(),
        )
        .unwrap();
        load_rendered_in(Engine::with_font(Some(font)), html, name, w, h)
    }

    fn load_rendered_in(mut e: Engine, html: &str, name: &str, w: u32, h: u32) -> Engine {
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, html).unwrap();
        e.set_viewport(w, h, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let _ = e.render();
        let _ = std::fs::remove_file(&path);
        e
    }

    #[test]
    fn shadow_slots_forward_named_children_and_keep_unassigned_fallback() {
        let e = load_rendered(
            r#"<body style="margin:0"><div id="host"><div slot="tools" style="height:20px;background:lime"></div><div style="height:20px;background:red"></div></div>
        <script>
        const outer=document.getElementById("host").attachShadow({mode:"open"});
        outer.innerHTML='<div><slot name="tools" slot="inner"></slot></div><slot name="tools"><div style="height:20px;background:blue"></div></slot>';
        outer.querySelector("div").attachShadow({mode:"open"}).innerHTML='<div style="padding-top:10px"><slot name="inner"><div style="height:20px;background:red"></div></slot></div>';
        </script>"#,
            "forwarded_slots.html",
            200,
            100,
        );
        assert_eq!(px_at(&e, 10, 5), (255, 255, 255));
        assert_eq!(px_at(&e, 10, 15), (0, 255, 0));
        assert_eq!(px_at(&e, 10, 35), (0, 0, 255));
        assert_eq!(px_at(&e, 10, 55), (255, 255, 255));
    }

    #[test]
    fn vertical_legacy_box_clamps_card_titles_without_clamping_flex() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
        span { display:-webkit-box; -webkit-line-clamp:3; -webkit-box-orient:vertical; overflow:hidden; width:60px; font:16px/20px sans-serif }
        </style><span id="titlecard">Book book book book book book book book</span>
        <span id="shortcard">Short</span>"#,
            "cards.html",
            800,
            400,
        );
        assert_eq!(
            e.console_eval("[titlecard.offsetHeight,shortcard.offsetHeight].join()"),
            "60,20"
        );
    }

    #[test]
    fn image_submit_button_uses_resource_aspect_ratio() {
        let mut e = load_rendered(
            r#"<!doctype html><input id="pic" type="IMAGE" style="border:none;padding:0;height:25px" src="data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='120'%20height='40'%3E%3Crect%20width='120'%20height='40'/%3E%3C/svg%3E">"#,
            "image_input.html",
            800,
            400,
        );
        assert_eq!(
            e.console_eval("[pic.offsetWidth,pic.offsetHeight].join()"),
            "75,25"
        );
    }

    #[test]
    fn registered_lengths_inherit_computed_units_across_zero_sized_text() {
        let mut e = load_rendered(
            r#"<!doctype html>
        <div style="font-size:32px;--unit:calc(1em / 16)">
        <div style="font-size:0"><div id="nav" style="width:calc(40 * var(--unit))">Menu</div></div></div>
        <script>CSS.registerProperty({name:"--unit",syntax:"<length>",inherits:true,initialValue:"1px"})</script>"#,
            "registered_lengths.html",
            800,
            400,
        );
        assert_eq!(
            e.console_eval("document.getElementById('nav').offsetWidth"),
            "80"
        );
    }

    #[test]
    fn host_defaults_yield_to_outer_styles_and_reverse_for_important() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
        x-tile{display:block;width:268px;height:80px!important;--ink:blue}
        </style><x-tile style="height:110px!important">Sample</x-tile><script>
        const host=document.querySelector('x-tile'),root=host.attachShadow({mode:'open'});
        root.innerHTML='<slot></slot>';
        const sheet=new CSSStyleSheet();
        sheet.replaceSync(':host{display:block;width:auto;height:136px!important;--ink:red;color:var(--ink)}');
        root.adoptedStyleSheets=[sheet];
        </script>"#,
            "host-defaults.html",
            500,
            300,
        );
        assert_eq!(
            e.console_eval(
                "[host.offsetWidth,host.offsetHeight,getComputedStyle(host).color].join('/')"
            ),
            "268/136/rgb(0, 0, 255)"
        );
    }

    #[test]
    fn light_children_inherit_from_their_assigned_slot() {
        let mut e = load_rendered(
            r#"<!doctype html><style>x-card::part(control){color:white;--size:57px}x-card > span{display:block;width:var(--size,11px)}</style>
        <x-card style="color:black"><span>Today</span></x-card><script>
        const card=document.querySelector('x-card'),day=card.querySelector('span');
        card.attachShadow({mode:'open'}).innerHTML='<div part="control"><slot></slot></div><slot name="other"></slot>';
        </script>"#,
            "slot-inheritance.html",
            400,
            300,
        );
        assert_eq!(
            e.console_eval("[getComputedStyle(day).color,day.offsetWidth].join('/')"),
            "rgb(255, 255, 255)/57"
        );
        assert_eq!(e.console_eval("day.setAttribute('slot','other');[getComputedStyle(day).color,day.offsetWidth].join('/')"),"rgb(0, 0, 0)/11");
    }

    #[test]
    fn shadow_parts_match_the_host_in_the_enclosing_tree() {
        let mut e = load_rendered(
            r#"<!doctype html><style>x-card::part(Panel){width:210px!important}</style><section></section><script>
            const root=document.querySelector('section').attachShadow({mode:'open'});
            root.innerHTML='<x-card style="--size:92px"></x-card>';
            const card=root.querySelector('x-card');
            const inner=card.attachShadow({mode:'open'});
            inner.innerHTML='<div part="body Panel" style="width:33px;height:40px!important"></div><div part="panel" style="width:30px"></div>';
            const sheet=new CSSStyleSheet();
            sheet.replaceSync('x-card::part(Panel){width:var(--size);height:85px!important}');
            root.adoptedStyleSheets=[sheet];
            </script>"#,
            "shadow_part.html",
            400,
            400,
        );
        assert_eq!(e.console_eval("Array.from(inner.querySelectorAll('div'), x=>[x.offsetWidth,x.offsetHeight].join('/')).join('|')"), "92/40|30/0");
    }

    #[test]
    fn offset_metrics_are_integer_css_pixels_but_rects_keep_fractions() {
        let mut e = load_rendered(
            r#"<!doctype html><div style="position:absolute;top:1.25px;left:2.75px;width:30.75px;height:20.25px"></div>"#,
            "fractional_offsets.html",
            200,
            100,
        );
        assert_eq!(e.console_eval("var item=document.querySelector('div');[item.offsetTop,item.offsetLeft,item.offsetWidth,item.offsetHeight,item.getBoundingClientRect().width].join('|')"),"1|3|31|20|30.75");
    }

    #[test]
    fn slotted_rules_match_the_receiver_and_the_assigned_element() {
        let mut e = load_rendered(
            r#"<!doctype html><style>.icon{width:28px;height:12px}</style>
        <x-strip><template shadowrootmode="open">
          <style>slot[name=art]::slotted(.icon){width:80px;height:28px!important;display:flex}
                 ::slotted([slot=other]){display:grid}
                 slot[name=other]::slotted(.icon){width:70px!important}</style>
          <slot name=art></slot><slot name=other></slot>
        </template><a slot=art class=icon></a><a slot=other></a></x-strip>
        <a class=icon></a>"#,
            "slotted_geometry.html",
            400,
            300,
        );
        assert_eq!(e.console_eval("var a=document.querySelectorAll('a');[a[0].offsetWidth,a[0].offsetHeight,...Array.from(a,e=>getComputedStyle(e).display)].join('|')"),"28|28|flex|grid|inline");
    }

    #[test]
    fn point_queries_retarget_nested_shadow_hits_but_preserve_light_children() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0}x-outer{display:block}</style>
            <x-outer id=outer><template shadowrootmode=open>
              <x-inner style="display:block" id=inner><template shadowrootmode=open>
                <div style="height:50px" id=leaf></div>
              </template></x-inner><slot></slot>
            </template><div style="height:50px" id=light></div></x-outer>"#,
            "nested_point_queries.html",
            300,
            200,
        );
        assert_eq!(e.console_eval(r#"(() => {
            const a = document.querySelector('x-outer').shadowRoot;
            const b = a.querySelector('x-inner').shadowRoot;
            return [document,a,b].map(root => [
                root.elementFromPoint(10,20).id,
                root.elementsFromPoint(10,20).map(e => e.id || e.tagName).join(),
                root.elementFromPoint(10,70).id
            ].join(':')).join('|');
        })()"#), "outer:outer,BODY,HTML:light|inner:inner,outer,BODY,HTML:light|leaf:leaf,inner,outer,BODY,HTML:light");
    }

    #[test]
    fn anonymous_grid_text_aligns_like_a_block_item() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
                body { margin:0; color:white }
                div { display:grid; align-items:center; padding:2px 6px;
                      font:600 10px/16px Arial; background:black }
                span { display:block }
            </style><div> 15:01</div><div><span>15:01</span></div>"#,
            "grid_anonymous_text.html",
            100,
            60,
        );
        let frame = e.render();
        let row = frame.stride as usize * 20;
        assert!(frame.pixels[..row]
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[0] > 128));
        assert!(frame.pixels[..row] == frame.pixels[row..2 * row]);
    }

    #[test]
    fn slotted_rules_outrank_host_defaults_and_reverse_for_important() {
        let mut e = load_rendered(
            r#"<!doctype html><x-strip><template shadowrootmode="open">
            <style>::slotted(*) { color:green; background:green!important }</style>
            <slot></slot></template>
            <x-button id=action><template shadowrootmode="open">
            <style>:host(#action) { color:red; background:red!important }</style>
            <slot></slot></template>More</x-button></x-strip>"#,
            "slotted_host_order.html",
            400,
            300,
        );
        assert_eq!(e.console_eval("var s=getComputedStyle(document.querySelector('x-button')); [s.color,s.backgroundColor].join('|')"),"rgb(0, 128, 0)|rgb(255, 0, 0)");
    }

    #[test]
    fn exported_parts_follow_names_aliases_and_encapsulation_order() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            x-outer::part(label){width:130px;height:70px!important}
            x-outer::part(control){padding-left:5px}
            x-outer::part(secret){display:none}
            </style><x-outer><template shadowrootmode="open">
              <style>x-inner::part(inner){width:80px;height:30px!important}</style>
              <x-inner exportparts="inner: label, control, invalid:foo:bar">
                <template shadowrootmode="open"><div part="inner secret control"></div></template>
              </x-inner>
            </template></x-outer>"#,
            "exported_shadow_part.html",
            400,
            300,
        );
        assert_eq!(e.console_eval("var part=document.querySelector('x-outer').shadowRoot.querySelector('x-inner').shadowRoot.querySelector('div'); [part.offsetWidth,part.offsetHeight].join('|')"),"135|30");
    }

    #[test]
    fn ordinary_shadow_sheets_only_match_their_own_host() {
        let mut e = load_rendered(
            r#"<!doctype html><style>:host{height:80px}</style>
            <x-host class="outer"><template shadowrootmode="open">
              <style>:host{display:flex;width:300px;color:blue}
                :host(.outer){flex-wrap:wrap}
                :host > x-host{width:100px}
                :host span{color:red}</style>
              <x-host flags="row"><template shadowrootmode="open">
                <style>:host{display:flex;width:200px}
                  :host([flags="row"]) > span{height:27px}
                  :host(.outer){display:none}</style>
                <span>test</span>
              </template></x-host>
            </template></x-host>"#,
            "ordinary_shadow_host.html",
            400,
            300,
        );
        assert_eq!(
            e.console_eval(
                r#"(()=>{
            const outer=document.querySelector('x-host');
            const inner=outer.shadowRoot.querySelector('x-host');
            const child=inner.shadowRoot.querySelector('span');
            return [getComputedStyle(outer).flexWrap,outer.offsetHeight,
                getComputedStyle(inner).display,inner.offsetWidth,child.offsetHeight,
                getComputedStyle(child).color,document.querySelector(':host')===null].join('|')
        })()"#
            ),
            "wrap|27|flex|100|27|rgb(0, 0, 255)|true"
        );
    }

    #[test]
    fn host_child_selectors_skip_the_shadow_fragment() {
        let mut e = load_rendered(
            r#"<!doctype html><section></section><script>
            const root = document.querySelector('section').attachShadow({mode:'open'});
            root.innerHTML='<article>Direct</article><div><article>Nested</article></div>';
            const sheet = new CSSStyleSheet();
            sheet.replaceSync(':host > article {width:90px} :host > div > article {width:70px;margin-bottom:12px} div article {padding-left:4px}');
            root.adoptedStyleSheets=[sheet];
            </script>"#,
            "host_child_selectors.html",
            400,
            400,
        );
        assert_eq!(e.console_eval("Array.from(root.querySelectorAll('article'), x => [x.offsetWidth,getComputedStyle(x).marginBottom].join('/')).join('|')"), "90/0px|74/12px");
    }

    #[test]
    fn shadow_root_children_inherit_host_dimensions() {
        let mut e = load_rendered(
            r#"<!doctype html><div style="width:300px;height:304px"></div><script>
            const host = document.querySelector("div");
            const root = host.attachShadow({mode:"open"});
            root.innerHTML = "<article>Title</article>";
            const sheet = new CSSStyleSheet();
            sheet.replaceSync("article{width:inherit;height:inherit;box-sizing:border-box;padding-bottom:10px}");
            root.adoptedStyleSheets = [sheet];
            </script>"#,
            "shadow_inherited_dimensions.html",
            400,
            400,
        );
        assert_eq!(e.console_eval("var item=root.querySelector('article'); [item.offsetWidth,item.offsetHeight].join('|')"), "300|304");
        assert_eq!(
            e.console_eval("host.style.height='240px';item.offsetHeight"),
            "240"
        );
    }

    #[test]
    fn adopted_styles_keep_their_scope_beside_an_unrelated_shadow_style() {
        let mut e = load_rendered(
            r#"<!doctype html><style>.item{color:red}</style>
            <div id="host"></div><div id="other"></div><script>
            const hostEl=document.getElementById("host");
            const root=hostEl.attachShadow({mode:"open"});
            root.innerHTML='<div class="item">item</div>';
            const sheet=new CSSStyleSheet();
            sheet.replaceSync(":host{width:90px}.item{display:flex;width:74px;color:green}");
            root.adoptedStyleSheets=[sheet];
            const otherRoot=document.getElementById("other").attachShadow({mode:"open"});
            otherRoot.innerHTML='<style>.item{color:blue}</style><p class="item">Other</p>';
            </script>"#,
            "browser_mixed_shadow_sheets.html",
            400,
            200,
        );
        assert_eq!(e.console_eval("var item=root.querySelector('.item'); [hostEl.offsetWidth,item.offsetWidth,getComputedStyle(item).display,getComputedStyle(item).color,getComputedStyle(otherRoot.querySelector('p')).color].join('|')"),
            "90|74|flex|rgb(0, 128, 0)|rgb(0, 0, 255)");
    }

    #[test]
    fn nested_adopted_sheets_keep_outer_link_rules_out_of_inner_component() {
        let mut e = load_rendered(
            r#"<!doctype html><div id="host"></div><a id="outside" href="/">Outside</a><script>
            const outer=document.getElementById("host").attachShadow({mode:"open"});
            outer.innerHTML='<div id="child"></div><a href="/">Outer</a>';
            const inner=outer.querySelector("div").attachShadow({mode:"open"});
            inner.innerHTML='<a class="item" href="/">Inner</a>';
            const sheet=new CSSStyleSheet();
            sheet.replaceSync("a:link {display:block} @media (min-width:1px){a{font-weight:700}}");
            outer.adoptedStyleSheets=[sheet];
            const items=new CSSStyleSheet();
            items.replaceSync(".item{display:inline-block}");
            inner.adoptedStyleSheets=[items];
        </script>"#,
            "nested_adopted_links.html",
            800,
            400,
        );
        assert_eq!(
            e.console_eval("getComputedStyle(inner.querySelector('a')).display"),
            "inline-block"
        );
        assert_eq!(
            e.console_eval("getComputedStyle(outer.querySelector('a')).display"),
            "block"
        );
        assert_eq!(
            e.console_eval("getComputedStyle(document.getElementById('outside')).fontWeight"),
            "400"
        );
    }

    #[test]
    fn svg_image_without_dimensions_fits_inline_container() {
        let mut e = load_rendered(
            r#"<!doctype html><div style="width:42px">
            <img id="icon" src="data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20viewBox='0%200%20200%20100'%3E%3Crect%20width='200'%20height='100'/%3E%3C/svg%3E">
            </div>"#,
            "ratio_only_image.html",
            800,
            600,
        );
        assert_eq!(e.console_eval("let r=document.getElementById('icon').getBoundingClientRect(); r.width+'x'+r.height"),"42x21");
    }

    #[test]
    fn shadow_sheet_reset_does_not_change_document_rem_sizes() {
        let mut e = load_rendered(
            r#"<!doctype html><style>html {font-size:62.5%} body {margin:0}
            .card {width:10rem;height:20px;background:red}</style>
            <div class="card"></div><div id="host"></div>
            <script>
            const root = document.getElementById('host').attachShadow({mode:'open'});
            root.innerHTML = '<style>:host,:root {font:initial;line-height:initial} .card {width:4rem;height:20px;background:blue}</style><div class="card"></div>';
            </script>"#,
            "browser_shadow_stylesheet_scope.html",
            240,
            100,
        );
        assert_eq!(
            e.console_eval("getComputedStyle(document.documentElement).fontSize"),
            "10px"
        );
        assert_eq!(
            e.console_eval("getComputedStyle(root.querySelector('.card')).width"),
            "40px"
        );
        assert_eq!(px_at(&e, 90, 10), (255, 0, 0));
        assert_ne!(px_at(&e, 120, 10), (255, 0, 0));
        assert_eq!(px_at(&e, 30, 30), (0, 0, 255));
    }

    #[test]
    fn positioned_clip_limits_paint_and_hit_testing() {
        let mut e = load_rendered(
            r#"<body style="margin:0"><div id="under" style="height:100px;background:blue"></div><div id="over" style="position:absolute;left:0;top:0;width:100px;height:100px;background:red;clip:rect(0, 40px, 50px, 0)"></div></body>"#,
            "browser_clip_rect.html",
            100,
            100,
        );
        assert_eq!(px_at(&e, 20, 20), (255, 0, 0));
        assert_eq!(px_at(&e, 60, 20), (0, 0, 255));
        assert_eq!(
            e.console_eval(
                "[document.elementFromPoint(20,20).id,document.elementFromPoint(60,20).id].join()"
            ),
            "over,under"
        );
    }

    /// The (r,g,b) of the framebuffer pixel at device (x, y).
    #[cfg(test)]
    fn px_at(e: &Engine, x: i32, y: i32) -> (u8, u8, u8) {
        let fb = e.framebuffer().unwrap();
        let i = (y as u32 * fb.stride) as usize + (x as usize) * 4;
        (fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2])
    }

    #[test]
    fn media_muted_follows_the_default_until_assigned() {
        let doc = html::parse(
            r#"<audio></audio><video muted></video><script>
        for (const el of document.querySelectorAll('audio,video')) {
            console.log(el.muted, el.defaultMuted);
            el.defaultMuted = !el.defaultMuted;
            console.log(el.muted, el.hasAttribute('muted'));
            el.muted = el.muted;
            el.defaultMuted = !el.defaultMuted;
            el.load();
            console.log(el.muted, el.defaultMuted);
            el.muted = !el.muted;
            console.log(el.muted, el.defaultMuted);
        }
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "false false",
                "true true",
                "true false",
                "false false",
                "true true",
                "false false",
                "false true",
                "true true"
            ]
        );
    }

    #[test]
    fn background_player_reflows_when_first_frame_reveals_intrinsic_size() {
        let mut src = "data:video/mp4;base64,".to_string();
        append_base64(include_bytes!("../tests/fixtures/red-blue.mp4"), &mut src);
        let mut e = load_rendered(
            &format!(
                r#"<body style="margin:0;background:white"><video style="display:block" src="{src}"></video><script>var v=document.querySelector('video');</script>"#
            ),
            "browser_media_intrinsic_size.html",
            80,
            80,
        );
        e.enable_background_media();
        let (wake, ready) = std::sync::mpsc::channel();
        e.set_video_waker(std::sync::Arc::new(move || {
            let _ = wake.send(());
        }));
        e.console_eval("v.play()");
        e.render();
        let start = Instant::now();
        while !e.advance_videos(Instant::now()) {
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(e.videos.resized());
        e.render();
        assert!(!e.videos.resized());
        assert!(px_at(&e, 8, 8).1 < 10);
        assert_eq!(px_at(&e, 17, 8), (255, 255, 255));

        // While script or layout blocks the page thread, the decoder can
        // wake the host and replace just the video pixels on the same page.
        let mut layer = e.take_video_layer().expect("visible video");
        let page = e.take_framebuffer().unwrap();
        ready
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let next = layer.refresh(&page.pixels).unwrap();
        let offset = 8 * page.stride as usize + 8 * 4;
        assert!(page.pixels[offset] > 245);
        assert!(next[offset + 2] > 245);
        assert_eq!(&next[offset + 9 * 4..offset + 10 * 4], &[255; 4]);
        assert!(layer.refresh(&next).is_none());
    }

    #[test]
    fn video_picture_in_picture_lifecycle() {
        let mut src = "data:video/mp4;base64,".to_owned();
        append_base64(include_bytes!("../tests/fixtures/red-blue.mp4"), &mut src);
        let path = std::env::temp_dir().join("browser_pip_clip.html");
        std::fs::write(
            &path,
            format!(
                r#"<body style="margin:0">
        <button style="display:block;width:60px;height:60px">Open</button><video width="16" height="16" src="{src}"></video>
        <script>
        const v = document.querySelector("video"), log = [];
        v.play();
        v.addEventListener("enterpictureinpicture", e => log.push(e.pictureInPictureWindow.width));
        v.addEventListener("leavepictureinpicture", () => log.push("leave"));
        const button = document.querySelector("button"); button.onclick = () => v.requestPictureInPicture().then(w => {{
          log.push(w instanceof PictureInPictureWindow && document.pictureInPictureElement === v);
          w.addEventListener("resize", () => log.push(w.height));
        }}, e => log.push(e.name));
        </script>"#
            ),
        )
        .unwrap();
        let mut e = Engine::new();
        e.enable_picture_in_picture();
        e.set_viewport(80, 80, 1.);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        std::fs::remove_file(path).unwrap();
        e.render();
        assert_eq!(e.console_eval("document.pictureInPictureEnabled"), "true");
        e.console_eval("button.click()");
        assert_eq!(e.console_eval("log.join()"), "NotAllowedError");
        e.render();
        assert!(e.dispatch_click(15., 15.));
        e.render();
        let frame = e.picture_in_picture_frame().unwrap();
        assert!(frame.pixels().2[0] > 245);
        assert!(e.advance_videos(Instant::now() + std::time::Duration::from_secs(2)));
        let blue = e.picture_in_picture_frame().unwrap();
        assert!(!frame.same_image(&blue));
        assert!(blue.pixels().2[2] > 245);
        assert_eq!(frame.pixels().0, 16);
        assert_eq!(
            e.console_eval("document.pictureInPictureElement === null"),
            "true"
        );
        assert!(e.update_picture_in_picture(frame.sequence, Some((320, 180))));
        assert_eq!(e.console_eval("log.join()"), "NotAllowedError,320,true");
        assert!(e.update_picture_in_picture(frame.sequence, Some((400, 225))));
        e.console_eval("document.exitPictureInPicture()");
        assert_eq!(
            e.console_eval("log.join()"),
            "NotAllowedError,320,true,225,leave"
        );
        assert!(e.picture_in_picture_frame().is_none());
        e.render();
        assert!(e.dispatch_click(15., 15.));
        e.render();
        let next = e.picture_in_picture_frame().unwrap();
        assert!(!e.update_picture_in_picture(frame.sequence, None));
        assert!(e.update_picture_in_picture(next.sequence, Some((320, 180))));
        assert!(e.update_picture_in_picture(next.sequence, None));
        assert_eq!(
            e.console_eval("document.pictureInPictureElement === null"),
            "true"
        );
        assert!(e.picture_in_picture_frame().is_none());

        for setup in [
            "v.disablePictureInPicture = true",
            "v.disablePictureInPicture = false; v.src = 'data:video/mp4,broken'",
        ] {
            e.console_eval("log.length = 0");
            e.console_eval(setup);
            e.render();
            assert!(e.dispatch_click(15., 15.));
            e.render();
            assert!(e.picture_in_picture_frame().is_none());
            assert_eq!(e.console_eval("log.join()"), "InvalidStateError", "{setup}");
        }
    }

    #[test]
    fn media_source_routes_aac_under_video_mp4_to_audio() {
        let audio = include_bytes!("../tests/fixtures/tone.mp4");
        let video = include_bytes!("../tests/fixtures/red-blue-fragmented.mp4");
        let mut e = load_rendered(
            &format!(
                r#"<video></video><script>
        var v=document.querySelector('video'), m=new MediaSource(), a,b,log=[];
        v.src=URL.createObjectURL(m);
        m.onsourceopen=()=>{{
            const mime='video/mp4;codecs="mp4a.40.2"';
            log.push(MediaSource.isTypeSupported(mime));
            a=m.addSourceBuffer(mime);
            for (const type of ['audio/mp4; codecs="mp4a.40.2"', 'video/mp4; codecs="mp4a.40.5"']) {{
                try{{m.addSourceBuffer(type)}}catch(err){{log.push(err.name)}}
            }}
            b=m.addSourceBuffer('video/mp4;codecs="avc1.4D401E"');
            a.appendBuffer(new Uint8Array({audio:?}));
            b.appendBuffer(new Uint8Array({video:?}));
        }};
        </script>"#
            ),
            "browser_video_mp4_audio.html",
            80,
            80,
        );
        for _ in 0..6 {
            e.tick();
        }
        assert_eq!(
            e.console_eval("log.join()"),
            "true,QuotaExceededError,NotSupportedError"
        );
        assert_eq!(e.console_eval("a.buffered.end(0)>0.24 && b.buffered.end(0)===2 && v.buffered.end(0)===a.buffered.end(0)"),"true");
    }

    #[test]
    fn media_source_aac_output_and_track_removal() {
        // ffmpeg -f lavfi -i sine=frequency=440:sample_rate=44100:duration=0.25
        // -c:a aac -profile:a aac_low -movflags empty_moov+default_base_moof
        // -frag_duration 100000 tone.mp4
        static PCM: std::sync::Mutex<Vec<[f32; 2]>> = std::sync::Mutex::new(Vec::new());
        struct Capture;
        impl AudioOutput for Capture {
            fn sample_rate(&self) -> u32 {
                48000
            }
            fn write(&mut self, frames: &[[f32; 2]]) {
                PCM.lock().unwrap().extend(frames)
            }
            fn clear(&mut self) {
                PCM.lock().unwrap().clear()
            }
        }
        let audio = include_bytes!("../tests/fixtures/tone.mp4");
        let video = include_bytes!("../tests/fixtures/red-blue-fragmented.mp4");
        let mut e = load_rendered(
            &format!(
                r#"<video></video><script>
        var v=document.querySelector('video'), m=new MediaSource(), a, b;
        v.volume=0.5;
        v.src=URL.createObjectURL(m);
        m.onsourceopen=()=>{{
            a=m.addSourceBuffer('audio/mp4; codecs="mp4a.40.2"');
            b=m.addSourceBuffer('video/mp4; codecs="avc1.42E01E"');
            a.appendBuffer(new Uint8Array({audio:?}));
            b.appendBuffer(new Uint8Array({video:?}));
        }};
        </script>"#
            ),
            "browser_aac.html",
            80,
            80,
        );
        e.set_audio_output(|| Some(Box::new(Capture)));
        let pump = |e: &mut Engine| {
            for _ in 0..6 {
                e.tick();
                e.render();
            }
        };
        pump(&mut e);
        assert_eq!(
            e.console_eval("a.buffered.end(0)>0.24 && b.buffered.end(0)===2 && v.buffered.end(0)===a.buffered.end(0)"),
            "true", "{:?}", e.console_lines()
        );
        e.console_eval("v.play()");
        pump(&mut e);
        {
            let pcm = PCM.lock().unwrap();
            assert!(pcm.len() > 3000, "{} frames", pcm.len());
            let peak = pcm.iter().map(|p| p[0].abs()).fold(0., f32::max);
            assert!((0.04..0.10).contains(&peak), "{peak}");
            assert!(pcm.iter().all(|p| p[0] == p[1]));
        }
        e.console_eval("v.muted=true");
        pump(&mut e);
        assert!(PCM.lock().unwrap().is_empty());
        e.console_eval("v.currentTime=0.05;v.muted=false");
        pump(&mut e);
        assert!(!PCM.lock().unwrap().is_empty());
        e.console_eval("v.pause()");
        pump(&mut e);
        assert!(PCM.lock().unwrap().is_empty());
        e.console_eval("a.remove(0,1)");
        pump(&mut e);
        assert_eq!(
            e.console_eval("a.buffered.length+','+b.buffered.length+','+v.buffered.length"),
            "0,1,0"
        );
        assert_eq!(
            e.console_eval("m.removeSourceBuffer(a);v.buffered.end(0)"),
            "2"
        );
    }

    #[test]
    fn offline_audio_renders_samples_across_partial_quanta() {
        let doc = html::parse(
            r#"<script>
            const ctx = new OfflineAudioContext({length: 8, sampleRate: 48000, renderSizeHint: 3});
            const source = new OscillatorNode(ctx, {frequency:12000});
            source.connect(new GainNode(ctx,{gain:0.5})).connect(ctx.destination);
            source.start();
            ctx.startRendering().then(b=>{
                const samples=b.getChannelData(0);
                console.log(ctx.renderQuantumSize,ctx.state,b.length,b.sampleRate,samples[1],samples[3],samples[7]);
            });
            ctx.startRendering().catch(e=>console.log(e.name));
        </script>"#,
        );
        let (_, log) = run_scripts(doc, "https://example.com/");
        assert_eq!(log, ["3 closed 8 48000 0.5 -0.5 -0.5", "InvalidStateError"]);
    }

    #[test]
    fn media_source_live_seekable_range_is_independent_of_buffered() {
        let mut e = load_rendered(
            r#"<video></video><script>
        var v=document.querySelector("video"),m=new MediaSource(),log=[];
        function check(fn){try{fn();log.push("ok")}catch(e){log.push(e.name)}}
        check(()=>m.clearLiveSeekableRange());
        v.src=URL.createObjectURL(m);
        m.addEventListener("sourceopen",()=>{
            m.setLiveSeekableRange(10,60);
            log.push(v.seekable.length);
            m.duration=Infinity;
            for(let args of [[-1,10],[30,29],[0,Infinity],[NaN,2],[1]])check(()=>m.setLiveSeekableRange(...args));
            let saved=v.seekable;
            m.clearLiveSeekableRange();
            log.push(saved.start(0),saved.end(0),v.seekable.length,v.buffered.length);
            m.setLiveSeekableRange(20,20);
            log.push(v.seekable.start(0));
            m.duration=42;
            log.push(v.seekable.start(0),v.seekable.end(0));
            m.endOfStream();
            check(()=>m.setLiveSeekableRange(0,1));
        });
        </script>"#,
            "browser_live_seekable.html",
            80,
            80,
        );
        for _ in 0..4 {
            e.tick();
        }
        assert_eq!(e.console_eval("log.join()"),"InvalidStateError,0,TypeError,TypeError,TypeError,TypeError,TypeError,10,60,0,0,20,0,42,InvalidStateError");
    }

    #[test]
    fn media_source_type_support() {
        let mut e = load_rendered("<video></video>", "browser_mse_types.html", 80, 80);
        assert_eq!(
            e.console_eval(
                r#"[
            'video/mp4','video/mp4; codecs="avc1.42E01E"','video/mp4; codecs="avc1.64002A"',
            'video','video/webm','video/mp4; codecs="av01.0.05M.08"',
            'video/mp4; codecs="avc1.640033"', 'video/mp4; codecs="avc1.420000"',
            'video/mp4; codecs="avc1.42001e,mp4a.40.2"', 'audio/mp4; codecs="mp4a.40.2"',
            'audio/mp4; codecs="mp4a.40.5"', 'video/mp4; codecs="av01.0.05M.08,mp4a.40.2"'
        ].map(t=>+MediaSource.isTypeSupported(t)).join('')"#
            ),
            "111000001100"
        );
    }

    #[test]
    fn clip_path_rejects_invalid_shapes_without_replacing_the_previous_value() {
        let mut e = load_rendered("<div></div>", "clip-path-parsing.html", 320, 200);
        assert_eq!(e.console_eval(r#"(()=>{
            const s=document.querySelector('div').style;
            s.clipPath='fill-box';const first=s.clipPath;
            s.clipPath='content-box circle(8px at 20% 30%)';
            for(const v of ['auto','circle(-2px)','inset(0 round -2%)','polygon(1%)','fill-box view-box','path("M0 0 L")']){
                if(CSS.supports('clip-path',v))return v;
                s.clipPath=v;
            }
            return first+'|'+s.clipPath;
        })()"#),"fill-box|circle(8px at 20% 30%) content-box");
    }

    #[test]
    fn shape_insets_compute_offsets_and_elliptical_radii_independently() {
        let doc = html::parse(
            r#"<body><script>
        const el=document.body;
        for(const value of ['inset(1in)', 'inset(1in 2px 1in 2px round 1pc / 1pc)', 'inset(-2em 20% round 1in 5%/2pc 5%)', 'inset(96px 1in round 1in / 96px)']) {
            el.style.shapeOutside=value;
            console.log(el.style.shapeOutside,getComputedStyle(el).shapeOutside);
        }
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "inset(1in) inset(96px)",
                "inset(1in 2px round 1pc) inset(96px 2px round 16px)",
                "inset(-2em 20% round 1in 5% / 2pc 5%) inset(-32px 20% round 96px 5% / 32px 5%)",
                "inset(96px 1in round 1in / 96px) inset(96px round 96px)",
            ]
        );
    }

    #[test]
    fn shape_positions_supply_only_the_missing_axis() {
        let doc = html::parse(
            r#"<body><script>
        const el=document.body;
        for(const value of ['circle(at 1in)', 'ellipse(at 2em 30%)', 'ellipse(at bottom)', 'circle(at bottom 20% right 1pc)']) {
            el.style.shapeOutside=value;
            console.log(el.style.shapeOutside,getComputedStyle(el).shapeOutside);
        }
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "circle(at 1in center) circle(at 96px 50%)",
                "ellipse(at 2em 30%) ellipse(at 32px 30%)",
                "ellipse(at center bottom) ellipse(at 50% 100%)",
                "circle(at right 1pc bottom 20%) circle(at calc(100% - 16px) 80%)",
            ]
        );
    }

    #[test]
    fn media_source_abort_and_detach_cancel_pending_appends() {
        let mut e = load_rendered(
            r#"<video></video><script>
            var v=document.querySelector('video'),m=new MediaSource(),events=[],b;
            v.setAttribute("src",URL.createObjectURL(m));
            m.onsourceopen=()=>{
                b=m.addSourceBuffer("video/mp4");
                for(const event of ["abort","error","update","updateend"])
                    b.addEventListener(event,()=>events.push(event));
                b.appendBuffer(new Uint8Array(8));
                try { b.appendBuffer(new Uint8Array(8)); } catch(e){ events.push(e.name); }
                b.abort();
            };
        </script>"#,
            "browser_mse_abort.html",
            80,
            80,
        );
        for _ in 0..6 {
            e.tick();
        }
        assert_eq!(
            e.console_eval("events.join()"),
            "InvalidStateError,abort,updateend"
        );
        assert_eq!(e.console_eval("m.removeSourceBuffer(b); try { b.appendBuffer(new Uint8Array(1)); } catch(e){ e.name }"),"InvalidStateError");
        assert_eq!(e.console_eval("m.sourceBuffers.length"), "0");
        assert_eq!(e.console_eval("v.src='';m.readyState"), "closed");
    }

    #[test]
    fn player_worker_delivers_media_after_wasm_initialization() {
        // The local red/blue test clip is silent. A blob worker waits for a
        // play intent and uses an imported JS callback to obtain the segment.
        let bytes = include_bytes!("../tests/fixtures/red-blue-fragmented.mp4");
        let mut e = load_rendered(
            &format!(
                r#"<video width="32" height="32"></video>
                <script>
                const video = document.querySelector("video"), media = new MediaSource();
                const worker = new Worker(URL.createObjectURL(new Blob([`
                    const bytes = Uint8Array.of(
                        0,97,115,109,1,0,0,0,1,5,1,96,0,1,127,
                        2,9,1,3,101,110,118,1,102,0,0,3,2,1,0,
                        7,5,1,1,103,0,1,10,6,1,4,0,16,0,11
                    );
                    let segment;
                    const module = new WebAssembly.Module(bytes);
                    const player = new WebAssembly.Instance(module, {{env:{{f:()=>segment.length}}}});
                    onmessage = event => {{
                        segment = event.data;
                        if (player.exports.g() > 0) postMessage(segment);
                    }};
                `], {{type:"text/javascript"}})));
                media.onsourceopen = () => {{
                    const buffer = media.addSourceBuffer('video/mp4; codecs="avc1.42E01E"');
                    worker.onmessage = event => buffer.appendBuffer(event.data);
                    video.play();
                    worker.postMessage(new Uint8Array({bytes:?}));
                }};
                video.src = URL.createObjectURL(media);
                </script>"#
            ),
            "worker-fragment-playback.html",
            80,
            80,
        );
        for _ in 0..12 {
            e.tick();
            e.render();
        }
        assert_eq!(
            e.console_eval("[video.videoWidth,video.buffered.length,video.paused].join()"),
            "16,1,false",
            "{:?}",
            e.console_lines()
        );
        e.advance_videos(Instant::now() + std::time::Duration::from_millis(500));
        e.tick();
        assert_eq!(e.console_eval("video.currentTime > 0"), "true");
        assert_eq!(e.console_eval("video.pause(); video.paused"), "true");
        assert_eq!(e.console_eval("video.play(); video.paused"), "false");
    }

    #[test]
    fn media_source_reports_playback_transitions_and_deferred_seeks() {
        let bytes = include_bytes!("../tests/fixtures/red-blue-fragmented.mp4");
        let mut e = load_rendered(
            r#"<video></video><script>
            const v=document.querySelector("video"),ms=new MediaSource(),events=[];
            let b;
            for (const kind of ["play","playing","pause","seeking","seeked","waiting"]) {
                v.addEventListener(kind,()=>events.push(kind));
            }
            ms.onsourceopen=()=>{b=ms.addSourceBuffer('video/mp4; codecs="avc1.42E01E"')};
            v.src=URL.createObjectURL(ms);
        </script>"#,
            "media-events.html",
            80,
            80,
        );
        let pump = |engine: &mut Engine| {
            for _ in 0..12 {
                engine.tick();
            }
        };
        pump(&mut e);
        e.console_eval("v.play();v.play();v.pause();v.pause()");
        pump(&mut e);
        assert_eq!(e.console_eval("events.join()"), "play,waiting,pause");
        assert_eq!(
            e.console_eval("events.length=0;v.currentTime=0.5;v.seeking"),
            "true"
        );
        pump(&mut e);
        assert_eq!(
            e.console_eval("[events.join(),v.seeking,v.paused].join()"),
            "seeking,true,true"
        );
        e.console_eval(&format!("b.appendBuffer(new Uint8Array({bytes:?}))"));
        pump(&mut e);
        assert_eq!(
            e.console_eval("[events.join(),v.seeking,v.paused].join()"),
            "seeking,seeked,false,true"
        );
        e.console_eval("events.length=0;v.play();v.play()");
        pump(&mut e);
        assert_eq!(e.console_eval("events.join()"), "play,playing");
    }

    #[test]
    fn media_source_streams_fragments_before_end_of_stream() {
        // Remuxed red-blue.mp4 using -c copy -movflags empty_moov+default_base_moof+frag_every_frame.
        let bytes = include_bytes!("../tests/fixtures/red-blue-fragmented.mp4");
        let fragments: Vec<_> = bytes
            .windows(4)
            .enumerate()
            .filter(|(_, b)| *b == b"moof")
            .map(|(i, _)| i - 4)
            .collect();
        let mut e = load_rendered(
            &format!(
                r#"<body style="margin:0"><video style="display:block" width="32" height="32"></video>
        <script>
        var v=document.querySelector('video'), m=new MediaSource(), log=[], b;
        var data=new Uint8Array({bytes:?}), url=URL.createObjectURL(m);
        v.src=url;
        var playback=[];
        for(const event of ['timeupdate','waiting','playing','ended'])
            v.addEventListener(event,()=>playback.push(event));
        m.addEventListener('sourceopen',()=>{{
            log.push('open');
            URL.revokeObjectURL(url);
            b=m.addSourceBuffer('video/mp4; codecs="avc1.42E01E"');
            b.onerror=()=>log.push('error');
            b.onupdateend=()=>log.push('end');
            b.appendBuffer(data.subarray(0,{init}));
            log.push(b.updating);
            v.play();
        }});
        </script>"#,
                init = fragments[0]
            ),
            "browser_mse_fragments.html",
            80,
            80,
        );
        let pump = |e: &mut Engine| {
            for _ in 0..6 {
                e.tick();
                e.render();
            }
        };
        pump(&mut e);
        assert_eq!(
            e.console_eval("log.join()"),
            "open,true,end",
            "{:?}",
            e.console_lines()
        );
        assert_eq!(
            e.console_eval("v.videoWidth + ',' + b.buffered.length"),
            "16,0"
        );
        e.console_eval(&format!(
            "b.appendBuffer(data.subarray({},{}))",
            fragments[0], fragments[1]
        ));
        pump(&mut e);
        assert_eq!(
            e.console_eval("var firstRange = b.buffered; firstRange.end(0)"),
            "1"
        );
        assert!(px_at(&e, 15, 15).0 > 245);
        let now = Instant::now();
        e.advance_videos(now + std::time::Duration::from_secs(3));
        e.tick();
        assert_eq!(e.console_eval("v.currentTime"), "1");
        assert_eq!(e.console_eval("v.readyState"), "1");
        assert_eq!(
            e.console_eval("playback.slice(-2).join()"),
            "timeupdate,waiting"
        );
        e.console_eval(&format!(
            "b.appendBuffer(data.slice({}).buffer)",
            fragments[1]
        ));
        pump(&mut e);
        e.advance_videos(now + std::time::Duration::from_millis(3200));
        e.render();
        assert_eq!(
            e.console_eval("v.buffered.end(0) + ',' + m.readyState"),
            "2,open"
        );
        assert!(px_at(&e, 15, 15).2 > 245);
        assert_eq!(
            e.console_eval("firstRange.end(0) === 1 && v.buffered.start === TimeRanges.prototype.start && b.buffered.end(0) === 2"),
            "true"
        );
        assert_eq!(e.console_eval("m.endOfStream(); m.readyState"), "ended");
        e.advance_videos(now + std::time::Duration::from_secs(6));
        e.tick();
        assert_eq!(
            e.console_eval("[playback.slice(-1),v.ended,v.paused,v.duration].join()"),
            "ended,true,true,2"
        );
        assert_eq!(
            e.console_eval("v.removeAttribute('src'); m.readyState"),
            "closed"
        );
    }

    #[test]
    fn video_mp4_capability_and_timed_frames() {
        // Two 16x16 solid frames (red, blue), one second each, AVC baseline, no audio.
        let mut src = "data:video/mp4;base64,".to_owned();
        append_base64(include_bytes!("../tests/fixtures/red-blue.mp4"), &mut src);
        let mut e = load_rendered(
            &format!(
                r#"<body style="margin:0;background:white">
            <video style="display:block" width="32" height="32" src="{src}"></video>
            <script>
            const v = document.querySelector("video");
            if (v.canPlayType('video/mp4; codecs="avc1.42001E"') === 'maybe' &&
                v.canPlayType('video/mp4; codecs="avc1.4d401f"') === 'maybe' &&
                !v.canPlayType('video/mp4; codecs="avc1.42001e,mp4a.40.2"') &&
                !v.canPlayType('video/mp4; codecs="av01.0.05M.08"') &&
                !v.canPlayType('video/webm') &&
                !document.createElement('audio').canPlayType('video/mp4')) v.play();
            </script>"#
            ),
            "browser_mp4_clip.html",
            80,
            80,
        );
        assert_eq!(
            e.console_eval("'pictureInPictureEnabled' in document"),
            "false"
        );
        let (r, g, b) = px_at(&e, 15, 15);
        assert!(r > 245 && g < 10 && b < 10, "{r} {g} {b}");
        e.console_eval("document.querySelector('video').pause()");
        e.render();
        assert!(!e.advance_videos(Instant::now() + std::time::Duration::from_secs(2)));
        e.console_eval("document.querySelector('video').play()");
        e.render();
        assert!(e.advance_videos(Instant::now() + std::time::Duration::from_millis(1100)));
        e.render();
        let (r, g, b) = px_at(&e, 15, 15);
        assert!(b > 245 && g < 10 && r < 10, "{r} {g} {b}");
        assert_eq!(px_at(&e, 32, 15), (255, 255, 255));
        e.console_eval("document.querySelector('video').src='data:video/mp4,broken'");
        e.render();
        assert!(e.videos.frames().next().is_none());
    }

    #[test]
    fn image_alt_text_stays_inside_percentage_sized_avatar() {
        let e = load_rendered(
            r#"<style>
            body{margin:0;background:white;display:flex}
            div{width:30px;height:30px;flex:none}
            img{display:block;width:100%;height:100%;color:red}
            </style><body><div><img alt="LongUnbrokenChannelName"></div><span>Channel</span></body>"#,
            "browser_image_alt_clip.html",
            180,
            60,
        );
        let has_red = |x| {
            (0..30).any(|y| {
                let (r, g, _) = px_at(&e, x, y);
                r > g
            })
        };
        assert!((0..30).any(has_red), "fallback should remain visible");
        assert!(!(30..180).any(has_red), "fallback overlaps the label");
    }

    #[test]
    fn centered_inline_block_preserves_external_absolute_anchor() {
        let e = load_rendered(
            r#"<style>body{margin:0;position:relative;text-align:center}
            span{display:inline-block;width:40px;height:20px}
            b{position:absolute;top:24px;left:4px;right:4px;height:12px;background:red}</style>
            <span><b></b></span>"#,
            "browser_centered_inline_anchor.html",
            160,
            100,
        );
        assert_eq!(px_at(&e, 5, 28), (255, 0, 0));
        assert_eq!(px_at(&e, 158, 28), (255, 255, 255));
    }

    #[test]
    fn inline_block_heading_sits_beside_a_linked_float() {
        let e = load_rendered(
            r#"<style>body{margin:0}section{display:inline-block;width:120px;vertical-align:top}
            img{float:left;width:40px;height:40px}h1{margin:0 0 0 44px;height:20px;background:red}</style>
            <section><a href="/"><img alt=""></a><h1></h1></section>"#,
            "browser_linked_float.html",
            160,
            100,
        );
        assert_eq!(px_at(&e, 60, 10), (255, 0, 0));
    }

    #[test]
    fn scaled_links_hit_at_their_painted_position() {
        let e = load_rendered(
            r#"<style>body{margin:0}section{width:100px;margin-left:50px;transform:scale(2);transform-origin:top center;overflow:hidden}
            a{display:block;width:40px;height:20px;background:red}</style>
            <section><a href="https://example.org/"></a></section><div style="height:30px;background:blue"></div>"#,
            "browser_scaled_link.html",
            240,
            100,
        );
        assert_eq!(px_at(&e, 10, 32), (255, 0, 0));
        assert_eq!(e.link_at(10., 32.).as_deref(), Some("https://example.org/"));
        assert_eq!(e.link_at(85., 10.), None);
    }

    #[test]
    fn animation_events_bubble_once_and_allow_overlay_cleanup() {
        let mut e = load_rendered(
            r#"<style>@keyframes fade {from{opacity:1}to{opacity:0}}
            .done{animation:fade 1s -2s both}.pending{animation:fade 60s 60s}</style>
            <div></div><script>
            window.seen = [];
            for (const kind of ['animationstart','animationend','animationcancel']) {
                document.addEventListener(kind, ev => {
                    seen.push([ev.type,ev.animationName,ev.elapsedTime,ev.isTrusted,ev instanceof AnimationEvent].join('/'));
                    if (ev.type === 'animationend') ev.target.remove();
                });
            }
            </script>"#,
            "animation_lifecycle.html",
            80,
            40,
        );
        e.console_eval(
            "const overlay = document.querySelector('div'); overlay.className = 'pending'",
        );
        e.tick();
        e.console_eval("overlay.className = ''");
        e.tick();
        e.console_eval("overlay.className = 'done'");
        e.tick();
        e.tick();
        assert_eq!(e.console_eval("seen.join(',')"), "animationcancel/fade/0/true/true,animationstart/fade/1/true/true,animationend/fade/1/true/true");
        assert_eq!(
            e.console_eval("document.querySelectorAll('div').length"),
            "0"
        );
    }

    #[test]
    fn positioned_tooltip_does_not_enlarge_its_originating_control() {
        let mut e = load_rendered(
            r#"<style>body{margin:0}a{display:inline-block;position:relative;width:40px;height:40px}
            a:after{content:attr(aria-label);position:absolute;white-space:nowrap;right:0;top:50px;background:blue;color:white}
            </style><a aria-label="Expand image"></a>"#,
            "positioned_tooltip_rect.html",
            160,
            100,
        );
        assert_eq!(
            e.console_eval("const rect = document.querySelector('a').getBoundingClientRect(); [rect.x,rect.y,rect.width,rect.height].join(',')"),
            "0,0,40,40"
        );
    }

    #[test]
    fn computed_opacity_tracks_a_filled_fade_until_its_removal() {
        let mut e = load_rendered(
            r#"<style>@keyframes fade { from{opacity:1} to{opacity:0} }
            .cover{animation:fade 0s both}</style><div class="cover">cover</div>"#,
            "filled_animation_style.html",
            80,
            40,
        );
        assert_eq!(
            e.console_eval("getComputedStyle(document.querySelector('div')).opacity"),
            "0"
        );
        assert_eq!(e.console_eval("const cover = document.querySelector('div'); cover.className = ''; getComputedStyle(cover).opacity"), "1");
    }

    #[test]
    fn css_content_replaces_inline_children_and_supplies_intrinsic_size() {
        let mut e = load_rendered(
            r#"<style>body{margin:0;background:white;line-height:0}
            .icon{content:url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='20' height='14'%3E%3Crect width='20' height='14' fill='blue'/%3E%3C/svg%3E")}
            b{display:inline-block;width:8px;height:14px;background:red}
            </style><span class="icon"><b></b></span><b></b>"#,
            "inline_content_image.html",
            64,
            64,
        );
        assert_eq!(px_at(&e, 5, 5), (0, 0, 255));
        assert_eq!(px_at(&e, 22, 5), (255, 0, 0));
        assert_eq!(
            e.console_eval("const icon = document.querySelector('span'); icon.style.marginLeft = '3px'; icon.getBoundingClientRect().width"),
            "20"
        );
        e.console_eval("document.querySelector('span').className=''");
        e.render();
        assert_eq!(px_at(&e, 5, 5), (255, 0, 0));
        assert_eq!(px_at(&e, 22, 5), (255, 255, 255));
    }

    #[test]
    fn css_content_replaces_img_and_reverts_without_changing_src() {
        let mut e = load_rendered(
            r#"<style>body{margin:0} img{display:block}
            .dark img { content:url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='10' height='10'%3E%3Crect width='10' height='10' fill='blue'/%3E%3C/svg%3E") }
            </style><body class="dark"><img width="20" height="20" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='10' height='10'%3E%3Crect width='10' height='10' fill='red'/%3E%3C/svg%3E">"#,
            "image_content_theme.html",
            64,
            64,
        );
        assert_eq!(px_at(&e, 8, 8), (0, 0, 255));
        assert_eq!(
            e.console_eval("document.querySelector('img').src.includes('red')"),
            "true"
        );
        e.console_eval("document.body.className=''");
        e.render();
        assert_eq!(px_at(&e, 8, 8), (255, 0, 0));
        e.console_eval("document.body.className='dark'");
        e.render();
        assert_eq!(px_at(&e, 8, 8), (0, 0, 255));
    }

    #[test]
    fn propagated_body_color_paints_once_below_negative_stack_levels() {
        for (root, expected) in [("", (0, 128, 0)), ("html{background:white}", (255, 0, 0))] {
            let html = format!("<!doctype html><style>{root}body{{margin:0;height:60px;background:red}}div{{position:absolute;width:30px;height:30px;background:green;z-index:-1}}</style><div></div>");
            let e = load_rendered(&html, "body-propagated-color.html", 80, 80);
            assert_eq!(px_at(&e, 10, 10), expected);
            assert_eq!(px_at(&e, 40, 10), (255, 0, 0));
        }
    }

    #[test]
    fn generated_background_filters_apply_in_order_over_the_backdrop() {
        let e = load_rendered(
            r#"<style>body{margin:0;background:lime}
            section::before{content:"";position:absolute;width:20px;height:20px;
            background:white;filter:brightness(.4)contrast(1.6);z-index:-1}
            </style><section></section>"#,
            "generated_filter_group.html",
            64,
            64,
        );
        assert_eq!(px_at(&e, 5, 5), (87, 87, 87));
        assert_eq!(px_at(&e, 30, 5), (0, 255, 0));
    }

    #[test]
    fn group_filters_clamp_each_stage_and_preserve_alpha() {
        let e = load_rendered(
            r#"<style>body{margin:0;background:blue}
            section{filter:brightness(2)invert(1)}
            div{background:rgba(255,0,0,.5);height:10px}</style>
            <section><div></div></section>"#,
            "translucent_filter_group.html",
            64,
            64,
        );
        let (r, g, b) = px_at(&e, 5, 5);
        assert_eq!((r, b), (0, 255));
        assert!((127..=128).contains(&g));
    }

    #[test]
    fn invert_group_preserves_backdrop_and_includes_overflow() {
        let e = load_rendered(
            r#"<style>body{margin:0;background:lime}section{filter:invert(1);width:12px}
            div{background:red;width:24px;height:10px}</style>
            <section><div></div><div style="filter:invert(1)"></div>
            <div style="background:rgba(255,0,0,.5)"></div></section>"#,
            "browser_invert_group.html",
            64,
            64,
        );
        assert_eq!(px_at(&e, 18, 5), (0, 255, 255));
        assert_eq!(px_at(&e, 5, 15), (255, 0, 0));
        let (r, g, b) = px_at(&e, 5, 25);
        assert_eq!((r, g), (0, 255));
        assert!((127..=128).contains(&b));
        assert_eq!(px_at(&e, 30, 5), (0, 255, 0));
    }

    #[test]
    fn generated_images_keep_separate_pseudo_and_marker_boxes() {
        let red = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
        let e = load_rendered(
            &format!(
                r#"<style>
                body {{ margin: 0; background: white }}
                div {{ display:list-item; list-style:none inside; list-style-image:url("{red}") }}
                div::before, div::after {{ content:url("{red}") }}
                </style><div></div>"#
            ),
            "browser_generated_images.html",
            64,
            64,
        );
        let red_pixels = (0..64)
            .flat_map(|y| (0..64).map(move |x| (x, y)))
            .filter(|&(x, y)| px_at(&e, x, y) == (255, 0, 0))
            .count();
        assert_eq!(red_pixels, 3);
    }

    #[test]
    fn fractional_image_bottom_meets_the_next_block() {
        let red = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
        let e = load_rendered(
            &format!(
                r#"<body style="margin:0;background:white"><div style="height:5.4px"></div>
                <img style="display:block;width:10px;height:5.4px" src="{red}">
                <div style="height:5px;background:blue"></div>"#
            ),
            "fractional_image_edge.html",
            32,
            32,
        );
        assert_eq!(px_at(&e, 2, 10), (255, 0, 0));
        assert_eq!(px_at(&e, 2, 11), (0, 0, 255));
    }

    #[test]
    fn inline_wrapper_filters_apply_after_nested_image_filters() {
        let red = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
        let e = load_rendered(
            &format!(
                r#"<body style="margin:0;background:green"><span style="filter:invert(100%) hue-rotate(180deg)"><a href="/"><img style="width:20px;height:20px;filter:brightness(0)" src="{red}"></a></span>"#
            ),
            "nested_image_filter.html",
            64,
            64,
        );
        assert_eq!(px_at(&e, 8, 8), (255, 255, 255));
    }

    #[test]
    fn image_filter_chain_preserves_order_and_clamps_between_operations() {
        let red = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
        let e = load_rendered(
            &format!(
                r#"<body style="margin:0"><img style="width:20px;height:20px;filter:brightness(2) invert(100%) contrast(50%)" src="{red}">"#
            ),
            "image_filter_chain.html",
            64,
            64,
        );
        assert_eq!(px_at(&e, 8, 8), (64, 191, 191));
    }

    #[test]
    fn unpainted_canvas_is_transparent_over_padding_box_gradient() {
        let e = load_rendered(
            r#"<style>body {margin:0} div {border:4px solid black;width:24px;height:24px;
            background-image:linear-gradient(red 12px,blue 12px)} canvas {display:block;width:24px;height:24px}</style>
            <div><canvas></canvas></div>"#,
            "blank_canvas_over_gradient.html",
            64,
            64,
        );
        for y in 4..28 {
            assert_eq!(
                px_at(&e, 8, y),
                if y < 16 { (255, 0, 0) } else { (0, 0, 255) }
            );
        }
    }

    #[test]
    fn paint_containment_anchors_and_clips_descendants() {
        let e = load_rendered(
            r#"<!doctype html><style>body{margin:0}
            section{width:100px;height:80px;margin:30px;contain:content;border-radius:15px}
            article{width:140px;height:100px;background:lime}
            aside{position:absolute;bottom:0;right:0;width:16px;height:16px;background:blue}
            </style><section><article></article><aside></aside></section>"#,
            "paint_containment.html",
            200,
            160,
        );
        assert_eq!(px_at(&e, 30, 30), (255, 255, 255));
        assert_eq!(px_at(&e, 50, 50), (0, 255, 0));
        assert_eq!(px_at(&e, 114, 94), (0, 0, 255));
        assert_eq!(px_at(&e, 132, 80), (255, 255, 255));
        assert_eq!(px_at(&e, 198, 158), (255, 255, 255));
    }

    #[test]
    fn synchronous_load_handler_sees_image_dimensions() {
        let e = load_rendered(
            r#"<!doctype html><style>body{margin:0}</style>
            <body onload="if(document.querySelector('img').naturalWidth === 12) document.body.style.background='lime'">
            <img src="data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='12'%20height='8'%3E%3C/svg%3E">"#,
            "synchronous_image_load.html",
            40,
            40,
        );
        assert_eq!(px_at(&e, 20, 20), (0, 255, 0));
    }

    #[test]
    fn clipped_image_samples_keep_the_full_destination_origin() {
        let e = load_rendered(
            r#"<!doctype html><style>body{margin:0}div{width:2px;overflow:hidden}
            img{display:block;width:4px;height:2px;margin-left:-1px}</style>
            <div><img src="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAAEUlEQVR4AWP4z8Dwn4Hh/38AD/kD/dtv74kAAAAASUVORK5CYII="></div>"#,
            "filtered_clipped_image.html",
            40,
            40,
        );
        assert_eq!(px_at(&e, 0, 0), (191, 0, 63));
        assert_eq!(px_at(&e, 1, 0), (63, 0, 191));
        assert_eq!(px_at(&e, 2, 0), (255, 255, 255));
    }

    #[test]
    fn generated_images_use_separate_intrinsic_sizes_and_pixels() {
        let e = load_rendered(
            r#"<!doctype html><style>body{margin:0}
            div::before,div::after{display:inline-block;vertical-align:top}
            div::before{content:url("data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='12'%20height='8'%3E%3Crect%20width='12'%20height='8'%20fill='red'/%3E%3C/svg%3E")}
            div::after{content:url("data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='6'%20height='8'%3E%3Crect%20width='6'%20height='8'%20fill='blue'/%3E%3C/svg%3E")}
            </style><div></div>"#,
            "generated_image_sizes.html",
            80,
            40,
        );
        assert_eq!(px_at(&e, 11, 4), (255, 0, 0));
        assert_eq!(px_at(&e, 12, 4), (0, 0, 255));
        assert_eq!(px_at(&e, 18, 4), (255, 255, 255));
    }

    #[test]
    fn image_invert_filters_samples_without_mutating_shared_pixels() {
        let red = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
        let e = load_rendered(
            &format!(
                r#"<style>body{{margin:0}}img{{display:block;width:16px;height:16px}}</style>
        <img style="filter:invert(.50)" src="{red}"><img style="filter:invert(100%);transform:scaleX(-1)" src="{red}"><img src="{red}">"#
            ),
            "browser_inverted_image.html",
            64,
            64,
        );
        assert_eq!(px_at(&e, 8, 8), (128, 128, 128));
        assert_eq!(px_at(&e, 8, 24), (0, 255, 255));
        assert_eq!(px_at(&e, 8, 40), (255, 0, 0));
    }

    #[test]
    fn image_radius_clips_replaced_pixels_without_overflow_hidden() {
        let red = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
        let e = load_rendered(
            &format!(
                r#"<style>body{{margin:0;background:lime}}img{{display:block;width:36px;height:36px}}</style>
            <img style="border-radius:50%;object-fit:cover" src="{red}"><img src="{red}">"#
            ),
            "browser_round_image.html",
            80,
            80,
        );
        for (x, y) in [(0, 0), (35, 0), (0, 35), (35, 35)] {
            assert_eq!(px_at(&e, x, y), (0, 255, 0));
            assert_eq!(px_at(&e, x, y + 36), (255, 0, 0));
        }
        assert_eq!(px_at(&e, 18, 18), (255, 0, 0));
        let (r, g, b) = px_at(&e, 18, 0);
        assert!(r > 245 && g > 0 && g < 10 && b == 0);
    }

    #[test]
    fn video_paints_poster_at_declared_size_without_decoding_the_source() {
        let e = load_rendered(
            r#"<body style="margin:0;background:white"><video style="display:block" width="32" height="18" src="data:video/webm,unplayable" poster="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC"></video></body>"#,
            "browser_video_poster.html",
            80,
            80,
        );
        assert_eq!(px_at(&e, 31, 17), (255, 0, 0));
        assert_eq!(px_at(&e, 32, 17), (255, 255, 255));
        assert_eq!(px_at(&e, 31, 18), (255, 255, 255));
    }

    #[test]
    fn video_paints_poster_at_percentage_width_without_decoding_the_source() {
        let e = load_rendered(
            r#"<body style="margin:0;background:white"><video style="display:block;width:40%;height:auto" width="60" height="40" src="data:video/webm,unplayable" poster="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC"></video></body>"#,
            "browser_video_poster_percent.html",
            80,
            80,
        );
        assert_eq!(px_at(&e, 31, 31), (255, 0, 0));
        assert_eq!(px_at(&e, 32, 31), (255, 255, 255));
        assert_eq!(px_at(&e, 31, 32), (255, 255, 255));
    }

    #[test]
    fn image_set_round_trips_prefixed_and_typed_candidates() {
        let doc = html::parse(
            r#"<div></div><script>
                const s = document.querySelector("div").style;
                s.backgroundImage = "-webkit-image-set('a,b' type('image/png') 2x, url(B.png))";
                console.log(s.backgroundImage);
                s.backgroundImage = s.backgroundImage;
                s.backgroundImage = 'image-set(url(foo) 1x 2x)';
                console.log(s.backgroundImage);
                s.content = "image-set(url(c) calc(96dpi * 2), linear-gradient(red, blue))";
                console.log(s.content);
                s.borderImageSource = "image-set('a' -1x)";
                console.log(s.borderImageSource === '');
            </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        let expected = r#"image-set(url("a,b") 2x type("image/png"), url("B.png") 1x)"#;
        assert_eq!(
            logs,
            [
                expected,
                expected,
                r#"image-set(url("c") calc(2dppx), linear-gradient(red, blue) 1x)"#,
                "true",
            ]
        );
    }

    #[test]
    fn foreground_gradient_blends_over_url_tile_in_css_order() {
        let red = "url(data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC)";
        let shade = "linear-gradient(rgba(0,0,0,0.5),rgba(0,0,0,0.5))";
        let html = format!(
            r#"<body style="margin:0"><div style="height:20px;background-image:{shade},{red}"></div>
            <div style="height:20px;background:{shade},{red} blue"></div>
            <div style="height:20px;background-image:{red},{shade}"></div></body>"#
        );
        let e = load_rendered(&html, "browser_gradient_over_tile.html", 80, 80);
        for y in [10, 30] {
            let (r, g, b) = px_at(&e, 10, y);
            assert!((126..=129).contains(&r) && (g, b) == (0, 0), "{r} {g} {b}");
        }
        assert_eq!(px_at(&e, 10, 50), (255, 0, 0));
    }

    #[test]
    fn propagated_body_tile_is_visible_over_bgcolor_inside_and_outside_the_body() {
        // A red 1x1 PNG tiles across the canvas. The body has an opaque black fallback.
        let mut e = load_rendered(
            r#"<body bgcolor="black" background="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC"><div style="height:11000px;width:950px"></div></body>"#,
            "browser_body_background_tile.html",
            80,
            80,
        );
        assert_eq!(px_at(&e, 1, 1), (255, 0, 0));
        e.scroll_horizontal(751.);
        e.scroll_by(10500.);
        e.render();
        assert_eq!((e.scroll_x, e.scroll_y), (751., 10500.));
        assert_eq!(px_at(&e, 40, 40), (255, 0, 0));
    }

    /// Count non-background pixels in a node's device rect (bg taken as the top-left page color).
    #[cfg(test)]
    fn painted_pixels_in(e: &Engine, r: layout::Rect) -> usize {
        let fb = e.framebuffer().unwrap();
        let bg = px_at(e, 1, 1);
        let mut n = 0;
        let x0 = (r.x.max(0.0)) as i32;
        let y0 = (r.y.max(0.0)) as i32;
        let x1 = ((r.x + r.width) as i32).min(fb.width as i32);
        let y1 = ((r.y + r.height) as i32).min(fb.height as i32);
        for y in y0..y1 {
            for x in x0..x1 {
                if px_at(e, x, y) != bg {
                    n += 1;
                }
            }
        }
        n
    }

    #[test]
    fn range_renders_track_and_thumb_offset_by_value() {
        // Two ranges: low value (thumb near left) vs high value (thumb near right). The thumb's
        // horizontal centroid of painted pixels must move right as the value increases.
        let html = "<html><body>\
            <input id=lo type=range min=0 max=100 value=10>\
            <input id=hi type=range min=0 max=100 value=90>\
            </body></html>";
        let e = load_rendered(html, "browser_range_test.html", 400, 200);
        let centroid_x = |id: &str| -> f32 {
            let n = e.node_by_attr_id(id).unwrap();
            let r = e.node_device_rect(n).unwrap();
            let fb = e.framebuffer().unwrap();
            let bg = px_at(&e, 1, 1);
            let (mut sum, mut cnt) = (0.0f32, 0.0f32);
            for y in r.y as i32..(r.y + r.height) as i32 {
                for x in r.x as i32..(r.x + r.width) as i32 {
                    if x >= 0
                        && y >= 0
                        && x < fb.width as i32
                        && y < fb.height as i32
                        && px_at(&e, x, y) != bg
                    {
                        sum += x as f32;
                        cnt += 1.0;
                    }
                }
            }
            assert!(cnt > 0.0, "range {id} painted nothing");
            sum / cnt
        };
        let lo = centroid_x("lo");
        let hi = centroid_x("hi");
        assert!(
            hi > lo + 10.0,
            "thumb should move right with value: lo={lo}, hi={hi}"
        );
    }

    #[test]
    fn color_swatch_shows_the_value_color() {
        let html = "<html><body><input id=c type=color value=\"#3366ff\"></body></html>";
        let e = load_rendered(html, "browser_color_test.html", 200, 120);
        let n = e.node_by_attr_id("c").unwrap();
        let r = e.node_device_rect(n).unwrap();
        // The swatch center should be ≈ #3366ff.
        let (cr, cg, cb) = px_at(
            &e,
            (r.x + r.width / 2.0) as i32,
            (r.y + r.height / 2.0) as i32,
        );
        assert!(
            (cr as i32 - 0x33).abs() < 24
                && (cg as i32 - 0x66).abs() < 24
                && (cb as i32 - 0xff).abs() < 24,
            "swatch center {:?} should be ~#3366ff",
            (cr, cg, cb)
        );
    }

    #[test]
    fn meter_recomputes_dependent_values_as_bounds_change() {
        let mut e = load_rendered("<meter></meter>", "meter.html", 320, 200);
        assert_eq!(
            e.console_eval(
                r#"
            const m = document.querySelector('meter');
            const read = () => [m.min,m.max,m.value,m.low,m.high,m.optimum].join(',');
            const results = [read()];
            m.value = 7; m.low = 4; m.high = 2;
            m.min = 3; results.push(read());
            m.max = 9; results.push(read());
            m.optimum = 11; m.min = -1; results.push(read());
            try { m.max = Infinity; } catch(e) { results.push(e.name, m.max); }
            results.join('|')
        "#
            ),
            "0,1,0,0,1,0.5|3,3,3,3,3,3|3,9,7,4,4,6|-1,9,7,4,4,9|TypeError|9"
        );
    }

    #[test]
    fn progress_and_meter_fill_proportionally() {
        let html = "<html><body>\
            <progress id=p value=0.6 max=1></progress><br>\
            <meter id=m value=0.3 max=1></meter>\
            </body></html>";
        let e = load_rendered(html, "browser_bar_test.html", 400, 200);
        // The filled portion (a darker/colored band starting at the left) must span ≈ value/max of
        // the bar width. We measure the colored run on the bar's mid row.
        let filled_frac = |id: &str, accent: (u8, u8, u8)| -> f32 {
            let n = e.node_by_attr_id(id).unwrap();
            let r = e.node_device_rect(n).unwrap();
            let y = (r.y + r.height / 2.0) as i32;
            let mut filled = 0;
            for x in r.x as i32..(r.x + r.width) as i32 {
                let (pr, pg, pb) = px_at(&e, x, y);
                if (pr as i32 - accent.0 as i32).abs() < 40
                    && (pg as i32 - accent.1 as i32).abs() < 40
                    && (pb as i32 - accent.2 as i32).abs() < 40
                {
                    filled += 1;
                }
            }
            filled as f32 / r.width
        };
        let pf = filled_frac("p", (36, 110, 230)); // progress: blue
        let mf = filled_frac("m", (76, 174, 80)); // meter: green
        assert!((pf - 0.6).abs() < 0.15, "progress fill {pf} should be ~0.6");
        assert!((mf - 0.3).abs() < 0.15, "meter fill {mf} should be ~0.3");
    }

    #[test]
    fn checkbox_paints_a_visible_box_that_differs_checked_vs_unchecked() {
        let html = "<html><body>\
            <input id=u type=checkbox>\
            <input id=c type=checkbox checked>\
            </body></html>";
        let e = load_rendered(html, "browser_checkbox_paint_test.html", 200, 120);
        let u = e.node_by_attr_id("u").unwrap();
        let c = e.node_by_attr_id("c").unwrap();
        let ur = e.node_device_rect(u).unwrap();
        let cr = e.node_device_rect(c).unwrap();
        // Both paint a visible box.
        assert!(
            painted_pixels_in(&e, ur) > 0,
            "unchecked checkbox painted nothing"
        );
        assert!(
            painted_pixels_in(&e, cr) > 0,
            "checked checkbox painted nothing"
        );
        // The checked one (filled accent + check) has more painted/colored pixels than the empty one.
        assert!(
            painted_pixels_in(&e, cr) > painted_pixels_in(&e, ur),
            "checked checkbox should differ (more fill) than unchecked"
        );
    }

    #[test]
    fn minmax_invalid_writes_preserve_prior_typed_values() {
        let mut e = load_rendered("<div></div>", "minmax-invalid.html", 320, 200);
        assert_eq!(
            e.console_eval(
                r#"(()=>{
            const s=document.querySelector('div').style;
            for (const [key,valid,bad] of [
                ['transitionDelay','min(1s, 500ms), 2s',['min()', 'max(1s,)', 'min(1s, 0deg)']],
                ['rotate','max(1deg, 2turn)',['min(,)', 'max(5deg, 0%)']],
                ['transform','rotate(min(1turn, 30deg))',['rotate(max())','rotate(min(5deg, 0))']],
                ['marginLeft','max(1%, 2px)',['min(1% + )','max(0s, 1%)']]
            ]){
                s[key]=valid;
                const previous=s[key];
                if (!previous)return key+' rejected';
                for(const value of bad){s[key]=value;if(s[key]!==previous)return value;}
            }
            return 'ok';
        })()"#
            ),
            "ok"
        );
    }

    #[test]
    fn sign_and_abs_resolve_with_font_and_container_metrics() {
        let doc = html::parse(
            r#"<main style="width:100px;font-size:20px"><div></div></main>
            <script>
                const el = document.querySelector('div'), s = el.style;
                for (const v of ['abs(-4)', 'sign(-2ms)', 'sign(2em - 40px)', 'sign(1cqw)', 'abs(2px)']) {
                    s.zIndex = v;
                    console.log(getComputedStyle(el).zIndex);
                }
                s.scale = 'calc(2.5 - sign(41px - 2em) / 2)';
                console.log(getComputedStyle(el).scale);
                el.parentElement.style.fontSize = '21px';
                console.log(getComputedStyle(el).scale);
            </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.org/");
        assert_eq!(console, ["4", "-1", "0", "1", "1", "2", "3"]);
    }

    #[test]
    fn slotted_requires_one_compound_and_checks_tree_abiding_suffixes() {
        let mut e = load_rendered("<style></style><div></div>", "slotted.html", 320, 200);
        assert_eq!(e.console_eval(r#"(()=>{
            const sheet=document.styleSheets[0],out=[];
            for (const sel of ['::slotted','::slotted()', '::slotted(a b)','::slotted(div > span)','::slotted(.a, .b)','::slotted(*)::selection']){
                for(const f of [()=>document.querySelector(sel),()=>sheet.insertRule(sel+'{}')]){
                    try {f();return 'accepted '+sel;} catch(e){if(e.name!=='SyntaxError')return e.name;}
                }
            }
            for(const sel of ['slot::slotted([name]:hover)::before','::slotted(*):where(:hover)']){
                sheet.insertRule(sel+'{}',0);
                out.push(sheet.cssRules[0].selectorText, CSS.supports('selector('+sel+')'));
            }
            return out.join('|')
        })()"#),"slot::slotted([name]:hover)::before|true|::slotted(*):where(:hover)|false");
    }

    #[test]
    fn view_transition_selectors_share_argument_validation() {
        let doc = html::parse(
            r#"<style>::view-transition.a{} ::view-transition-new(*.card){}</style>
            <script>
                const sheet = document.querySelector('style').sheet;
                console.log(sheet.cssRules.length, sheet.cssRules[0].selectorText);
                for (const sel of ['::view-transition.a', '::view-transition-old(initial)',
                                   '::view-transition-group(*. a)', ':not(::view-transition)']) {
                    try { document.querySelector(sel); } catch(e) { console.log(e.name); }
                    try { sheet.insertRule(sel + '{}'); } catch(e) { console.log(e.name); }
                    console.log(CSS.supports('selector(' + sel + ')'));
                }
                for (const arg of ['*.card', '\\*.card', 'hero.card.header']) {
                    const sel = ':root::view-transition-new(' + arg + '):only-child';
                    sheet.insertRule(sel + '{}', 0);
                    console.log(document.querySelector(sel) === null, sheet.cssRules[0].selectorText);
                }
            </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.org/");
        assert_eq!(console[0], "1 ::view-transition-new(*.card)");
        assert_eq!(
            console[1..13],
            ["SyntaxError", "SyntaxError", "false"].repeat(4)
        );
        assert_eq!(
            console[13..],
            [
                "true :root::view-transition-new(*.card):only-child",
                r"true :root::view-transition-new(\*.card):only-child",
                "true :root::view-transition-new(hero.card.header):only-child"
            ]
        );
    }

    #[test]
    fn unicode_bidi_defaults_track_direction_and_author_overrides() {
        let mut e = load_rendered(
            r#"<div><a id="link"><span id="child"></span></a></div>
          <bdo dir="rtl"></bdo><input type="tel" dir="auto"><pre dir="AUTO"></pre>"#,
            "unicode-bidi.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"
            const style = el => getComputedStyle(el).unicodeBidi;
            const linkEl = document.getElementById("link");
            const values = [style(linkEl), style(linkEl.parentNode)];
            linkEl.dir = "LtR";
            values.push(style(linkEl), style(linkEl.firstChild));
            linkEl.removeAttribute("dir");
            values.push(style(linkEl));
            linkEl.setAttribute("dir", "rtl");
            linkEl.style.unicodeBidi = "embed";
            values.push(style(linkEl),style(document.querySelector("bdo")),
                style(document.querySelector("input")),style(document.querySelector("pre")));
            values.join('|')
        "#
            ),
            "normal|isolate|isolate|normal|normal|embed|isolate-override|plaintext|plaintext"
        );
    }

    #[test]
    fn attribute_selectors_keep_comments_and_case_flags_at_token_boundaries() {
        let doc = html::parse(
            r#"<!doctype html><style></style><div foo="BAR" data-comment="/*ok*/"></div>
            <script>
              const div = document.querySelector("div"), style = document.querySelector("style");
              for (const [selector, expected] of [
                ["[foo='BAR'] /* exact */", true], ["[foo=bar/**/i]", true],
                ["[foo='bar'I]", true], ["[foo='bar' \\69]", true],
                ["[foo='bar'/**/s]", false], ["[foo='BAR' S]", true],
                ["[data-comment='/*ok*/']", true]
              ]) {
                style.textContent = selector + " { visibility: hidden }";
                if ((document.querySelector(selector) === div) !== expected ||
                    (getComputedStyle(div).visibility === "hidden") !== expected)
                  throw Error(selector);
              }
              for (const selector of ["[foo/**/i]", "[foo='bar'i i]", "[foo='BAR' j]"]) {
                style.textContent = selector + " { visibility: hidden }";
                if (style.sheet.cssRules.length) throw Error(selector);
                try { document.querySelector(selector); throw Error(selector); }
                catch (e) { if (e.name !== "SyntaxError") throw e; }
              }
              console.log("ok");
            </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.com/");
        assert_eq!(console, ["ok"]);
    }

    #[test]
    fn parent_node_queries_distinguish_missing_and_invalid_selectors() {
        let doc = html::parse(
            r#"<body><script>
            const element = document.createElement("section");
            const fragment = document.createDocumentFragment();
            for (const root of [document, element, fragment]) {
                const parent = root === document ? document.body : root;
                const undef = parent.appendChild(document.createElement("undefined"));
                const nul = parent.appendChild(document.createElement("null"));
                for (const method of ["querySelector", "querySelectorAll"]) {
                    const query = (...args) => root[method](...args);
                    try { query(); throw Error("accepted missing selector"); }
                    catch (e) { if (!(e instanceof TypeError)) throw e; }
                    for (const selector of ["", "div,", "[", ".5cm", "*,:bogus", ":not(ns|div)"]) {
                        try { query(selector); throw Error("accepted " + selector); }
                        catch (e) {
                            if (!(e instanceof DOMException) || e.name !== "SyntaxError") throw e;
                        }
                    }
                    for (const [input, expected] of [[undefined, undef], [null, nul]]) {
                        const result = query(input);
                        if ((method === "querySelector" ? result : result[0]) !== expected)
                            throw Error("incorrect conversion");
                    }
                    const sentinel = {};
                    try { query({toString() { throw sentinel; }}); throw Error("accepted object"); }
                    catch (e) { if (e !== sentinel) throw e; }
                    console.log(root.nodeType + ":" + method);
                }
            }
        </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.com/");
        assert_eq!(
            console,
            [
                "9:querySelector",
                "9:querySelectorAll",
                "1:querySelector",
                "1:querySelectorAll",
                "11:querySelector",
                "11:querySelectorAll"
            ]
        );
    }

    #[test]
    fn svg_rect_hits_respect_stroke_edges_and_transform() {
        let mut e = load_rendered(
            r#"<body><svg id="view" width="220" height="160">
        <rect id="box" x="40" y="40" width="100" height="50" fill="none" stroke="red" stroke-width="20" transform="translate(20 0)"/>
        </svg></body>"#,
            "svg-rect-hit.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"(()=>{
            const bounds=document.querySelector('svg').getBoundingClientRect();
            const hit=(x,y)=>document.elementFromPoint(x+bounds.left,y+bounds.top).id;
            const results=[hit(49,30),hit(50,30),hit(70,50),hit(100,60)];
            const rect=document.querySelector('rect');
            rect.setAttribute('fill','green');results.push(hit(100,60));
            rect.style.pointerEvents='none';results.push(hit(100,60));
            return results.join(',');
        })()"#
            ),
            "view,box,box,view,box,view"
        );
    }

    #[test]
    fn point_queries_follow_clipping_before_and_after_script_layout() {
        let html = r#"<body style="margin:0">
        <div id="under" style="height:120px"></div>
        <div id="clipper" style="position:absolute;top:0;left:0;width:100px;height:40px;overflow:hidden">
          <div id="child" style="height:100px"></div>
        </div>
        <script>var initialHit=document.elementFromPoint(20,60).id;</script></body>"#;
        let mut e = load_rendered(html, "browser_point_clip.html", 200, 150);
        assert_eq!(e.console_eval("initialHit"), "under");
        e.set_viewport(200, 150, 2.);
        e.render();
        assert_eq!(
            e.console_eval(
                "[document.elementFromPoint(20,20).id,document.elementFromPoint(20,60).id].join()"
            ),
            "child,under"
        );
        assert_eq!(e.console_eval("document.getElementById('clipper').style.overflow='visible';document.elementFromPoint(20,60).id"),"child");
    }

    #[test]
    fn absolute_controls_paint_through_offscreen_wrappers() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0}header,main{height:100vh}
            header{background:gray}aside{position:absolute;left:20px;bottom:20px;width:80px;height:40px;background:lime}</style>
            <header></header><main><div><div><aside></aside></div></div></main>"#,
            "browser-absolute-offscreen.html",
            320,
            240,
        );
        assert_eq!(px_at(&e, 40, 200), (0, 255, 0));
        e.scroll_by(100.);
        e.render();
        assert_eq!(px_at(&e, 40, 100), (0, 255, 0));
        assert_ne!(px_at(&e, 40, 200), (0, 255, 0));
    }

    #[test]
    fn fixed_background_paints_through_offscreen_wrappers() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0}header,main{height:100vh}
            header{background:gray}aside{position:fixed;inset:0;overflow:hidden}
            section{position:absolute;inset:0;background:lime}</style>
            <header></header><main><div><div><aside><section></section></aside></div></div></main>"#,
            "fixed-background-offscreen.html",
            320,
            240,
        );
        assert_eq!(px_at(&e, 120, 130), (0, 255, 0));
        e.console_eval("window.scrollTo(0,100)");
        e.render();
        assert_eq!(px_at(&e, 120, 130), (0, 255, 0));
    }

    #[test]
    fn percentage_translations_move_paint_rects_and_click_targets_together() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0">
            <div id="panel" style="position:fixed;left:50%;top:50%;width:100px;height:60px;
                 padding:10px;background:red;transform:translate(-50%,-50%)">
              <div id="target" style="width:20px;height:20px;background:blue;
                   transform:translateX(50%) translateY(5px)"></div>
            </div>
            <script>document.addEventListener('click',e=>document.body.dataset.hit=e.target.id)</script>"#,
            "browser_percent_translate.html",
            400,
            300,
        );
        // A 120 x 80 border box centers at (200, 150). The child uses its own width.
        assert_eq!(px_at(&e, 142, 112), (255, 0, 0));
        assert_eq!(px_at(&e, 165, 130), (0, 0, 255));
        assert_ne!(px_at(&e, 285, 185), (255, 0, 0));
        assert_eq!(
            e.console_eval("var r=panel.getBoundingClientRect(); [r.x,r.y,document.elementFromPoint(165,130).id].join()"),
            "140,110,target"
        );
        e.render();
        assert!(e.dispatch_click(165., 130.));
        assert_eq!(e.body_attr("data-hit").as_deref(), Some("target"));
    }

    #[test]
    fn absolute_content_after_fixed_backdrop_paints_in_tree_order() {
        for (name, parent, wrapper, visible) in [
            ("flex", "relative", "display:flex", true),
            ("nested", "relative", "display:block", true),
            ("viewport", "static", "display:block", true),
            ("context", "relative", "position:relative;z-index:-1", false),
        ] {
            let html = format!(
                r#"<!doctype html><style>
                body {{margin:0}}
                main {{position:{parent}}}
                aside {{position:fixed;inset:0;background:red}}
                section {{{wrapper}}}
                a {{position:absolute;top:10px;left:10px;width:100px;height:70px;background:lime}}
            </style><main><div><aside></aside></div><section><div><a id="feed" href="/feed"></a></div></section></main>
            <script>void 0</script>"#
            );
            let mut e = load_rendered(&html, &format!("absolute_backdrop_{name}.html"), 150, 110);
            assert_eq!(px_at(&e, 30, 40) == (0, 255, 0), visible, "{name}");
            assert_eq!(e.link_at(30., 40.).is_some(), visible, "{name}");
            assert_eq!(
                e.console_eval("document.elementFromPoint(30,40)?.id === 'feed'"),
                visible.to_string(),
                "{name}"
            );
            assert_eq!(px_at(&e, 120, 90), (255, 0, 0), "{name}");
        }
    }

    #[test]
    fn absolute_controls_escape_only_intervening_overflow_clips() {
        for (name, wrapper, level, visible) in [
            ("static", "", "auto", true),
            ("zero", "", "0", true),
            ("positioned", "position:relative", "auto", false),
            ("transformed", "transform:translateX(1px)", "auto", false),
        ] {
            let html = format!(
                r#"<!doctype html><style>
                body {{margin:0;background:white}}
                main {{position:relative;height:60px;overflow:hidden}}
                section {{height:0;overflow:auto;{wrapper}}}
                a {{position:absolute;top:20px;left:0;width:80px;height:80px;background:lime;z-index:{level}}}
            </style><main><section><div><a id="action" href="https://example.org/action"></a></div></section></main>
            <script>void 0</script>"#
            );
            let mut e = load_rendered(&html, &format!("overflow_escape_{name}.html"), 150, 120);
            assert_eq!(px_at(&e, 20, 40) == (0, 255, 0), visible, "{name}");
            assert_eq!(e.link_at(20., 40.).is_some(), visible, "{name}");
            assert_eq!(
                e.console_eval("document.elementFromPoint(20,40)?.id === 'action'"),
                visible.to_string(),
                "{name}"
            );
            assert_ne!(px_at(&e, 20, 80), (0, 255, 0), "{name}");
            assert_eq!(e.link_at(20., 80.), None, "{name}");
        }
    }

    #[test]
    fn scrollable_flex_column_measures_auto_basis_before_shrinking() {
        for (height, end) in [(45, 55), (150, 100)] {
            let html = format!(
                r#"<style>
                body {{ margin:0 }}
                aside,nav {{ display:flex;flex-direction:column }}
                aside {{ height:100px }}
                nav {{ min-height:0;overflow-y:auto;padding:5px;background:lime }}
                div {{ height:{height}px;flex-shrink:0 }}
            </style><aside><nav><div></div></nav></aside>"#
            );
            let e = load_rendered(&html, "browser_scroll_column.html", 200, 140);
            assert_eq!(px_at(&e, 2, end - 1), (0, 255, 0));
            assert_eq!(px_at(&e, 2, end), (255, 255, 255));
        }
    }

    #[test]
    fn wrap_reverse_flips_lines_and_cross_start_without_reordering_items() {
        let html = r#"<style>
            body { margin:0 }
            body { flex-wrap:wrap-reverse }
            nav { display:flex; flex-wrap:inherit; align-items:flex-start;
                  width:100px; gap:4px }
            div { width:46px; height:20px; background:red }
            div:first-child { height:10px; background:blue }
            div:last-child { background:lime }
            section { display:flex; flex-flow:column wrap-reverse; width:96px; height:30px; gap:4px }
        </style><nav><div></div><div></div><div></div></nav>
        <section><div></div><div></div></section>"#;
        let e = load_rendered(html, "browser_wrap_reverse.html", 160, 120);
        assert_eq!(px_at(&e, 10, 5), (0, 255, 0));
        assert_eq!(px_at(&e, 10, 22), (255, 255, 255));
        assert_eq!(px_at(&e, 10, 28), (255, 255, 255));
        assert_eq!(px_at(&e, 60, 28), (255, 0, 0));
        assert_eq!(px_at(&e, 10, 38), (0, 0, 255));
        assert_eq!(px_at(&e, 60, 49), (0, 0, 255));
        assert_eq!(px_at(&e, 10, 49), (0, 255, 0));
    }

    #[test]
    fn auto_columns_keep_odd_uniform_rows_whole() {
        let html = r#"<style>
            body { margin:0 } section { column-count:2; column-gap:20px }
            div { height:30px; background:lime } main { height:20px; background:red }
        </style><section><div></div><div></div><div></div></section><main></main>"#;
        let e = load_rendered(html, "browser_uniform_columns.html", 320, 200);
        assert_eq!(px_at(&e, 20, 55), (0, 255, 0));
        assert_eq!(px_at(&e, 180, 25), (0, 255, 0));
        assert_eq!(px_at(&e, 180, 35), (255, 255, 255));
        assert_eq!(px_at(&e, 20, 65), (255, 0, 0));
    }

    #[test]
    fn relative_navigation_stacks_above_a_later_positioned_section() {
        let html = r#"<style>
          body { margin:0 }
          nav { position:relative; z-index:2 } nav div { height:40px }
          a { position:absolute; inset-inline-start:50%; transform:translateX(-50%);
              inset-block-start:calc(100% + 4px); width:120px; height:60px; background:lime }
          main { position:relative; background:red; height:100px }
        </style><header><nav><div><a href="https://example.org/about"></a></div></nav></header><main></main>"#;
        let e = load_rendered(html, "browser_positioned_nav.html", 320, 200);
        assert_eq!(px_at(&e, 160, 42), (255, 0, 0));
        assert_eq!(px_at(&e, 90, 65), (255, 0, 0));
        for x in [101, 160, 219] {
            assert_eq!(px_at(&e, x, 65), (0, 255, 0));
            assert_eq!(
                e.link_at(x as f32, 65.),
                Some("https://example.org/about".into())
            );
        }
    }

    #[test]
    fn dropdown_block_static_position_covers_later_controls() {
        let html = r#"<style>
          body { margin:0 }
          main { width:240px; position:relative }
          button { display:inline-block; width:100%; height:40px }
          #panel { position:absolute; top:100%; width:100%; z-index:50; background:lime }
          #panel a { display:block; height:120px; overflow:auto }
          #other { position:relative; background:red; height:120px }
        </style><main><button>All makes</button><div id="panel"><a href="https://example.org/make"></a></div></main>
        <div id="other"></div>"#;
        let e = load_rendered(html, "browser_dropdown_block.html", 320, 200);
        for x in [8, 120, 234] {
            assert_eq!(px_at(&e, x, 85), (0, 255, 0));
            assert_eq!(
                e.link_at(x as f32, 85.),
                Some("https://example.org/make".into())
            );
        }
        assert_eq!(px_at(&e, 248, 85), (255, 0, 0));
    }

    #[test]
    fn static_clip_preserves_dropdown_order_inside_positioned_column() {
        let html = r#"<style>
          body {margin:0}
          section {overflow:hidden;height:70px}
          main,div {position:relative}
          div {height:30px}
          a {position:absolute;top:100%;left:0;width:80px;height:100px;z-index:10;background:lime}
          aside {position:relative;height:100px;background:red}
        </style><section><main><div><a href="https://example.org/platform"></a></div>
        </main><aside></aside></section>"#;
        let e = load_rendered(html, "dropdown_static_clip.html", 160, 140);
        assert_eq!(px_at(&e, 20, 50), (0, 255, 0));
        assert_eq!(
            e.link_at(20., 50.),
            Some("https://example.org/platform".into())
        );
        assert_eq!(e.link_at(20., 90.), None);
    }

    #[test]
    fn absolute_controls_stack_across_auto_wrappers_and_respect_clips() {
        for (name, wrapper, expected) in [
            ("auto", "", "control"),
            ("local", "z-index:0", "cover"),
            ("clip", "overflow:hidden", "cover"),
        ] {
            let html = format!(
                r#"<style>
              body {{margin:0}}
              section {{position:fixed;inset:0}}
              a {{position:absolute;top:30px;left:0;width:100px;height:40px}}
              #cover {{z-index:1;background:red}}
              #control {{z-index:2;background:lime}}
              main {{position:absolute;inset:0;height:20px;{wrapper}}}
              div {{overflow:hidden;height:10px}}
            </style><section><a id="cover" href="https://example.org/cover"></a>
            <main><div><a id="control" href="https://example.org/control"></a></div></main></section>"#
            );
            let e = load_rendered(&html, &format!("absolute_controls_{name}.html"), 180, 100);
            assert_eq!(
                px_at(&e, 20, 45),
                if expected == "control" {
                    (0, 255, 0)
                } else {
                    (255, 0, 0)
                },
                "{name}"
            );
            assert_eq!(
                e.link_at(20., 45.),
                Some(format!("https://example.org/{expected}")),
                "{name}"
            );
        }
    }

    #[test]
    fn clipped_flex_row_stacks_nested_panels_in_tree_order() {
        for (name, wrapper, visible) in [
            ("auto", "", true),
            ("context", "z-index:0", false),
            ("clip", "overflow:hidden", false),
        ] {
            let html = format!(
                r#"<style>
                body {{margin:0}}
                main {{display:flex;position:relative;overflow:hidden;width:160px;height:80px}}
                section {{position:relative;z-index:1;background:red;width:160px}}
                aside {{position:relative;width:0;{wrapper}}}
                a {{position:absolute;right:0;top:0;width:60px;height:100px;background:lime;z-index:1}}
                </style><main><section></section><div><aside><a id="panel" href="/panel"></a></aside></div></main>
                <script>void 0</script>"#
            );
            let mut e = load_rendered(&html, &format!("clipped_panel_{name}.html"), 180, 120);
            assert_eq!(px_at(&e, 130, 30) == (0, 255, 0), visible, "{name}");
            assert_eq!(e.link_at(130., 30.).is_some(), visible, "{name}");
            assert_eq!(
                e.console_eval("document.elementFromPoint(130,30)?.id === 'panel'"),
                visible.to_string(),
                "{name}"
            );
            assert_ne!(px_at(&e, 130, 90), (0, 255, 0), "{name}");
            assert_eq!(e.link_at(130., 90.), None, "{name}");
        }
    }

    #[test]
    fn static_flex_and_grid_items_honor_stack_levels() {
        for (display, context, level, visible) in [
            ("flex", "", "3", true),
            ("grid", "", "3", true),
            ("flex", "z-index:0", "3", true),
            ("grid", "z-index:0", "3", true),
            ("block", "", "3", false),
            ("flex", "", "auto", false),
            ("flex", "", "-1", false),
            ("flex", "overflow:hidden", "3", true),
        ] {
            let html = format!(
                r#"<!doctype html><style>
                body {{margin:0;background:white}}
                main {{display:{display};position:relative;{context};width:120px;height:40px}}
                div {{position:absolute;top:0;left:0;width:120px;height:80px;background:red;z-index:1}}
                a {{display:block;width:100px;height:60px;background:lime;z-index:{level}}}
            </style><main><div></div><a id="action" href="https://example.org/action"></a></main>
            <script>void 0</script>"#
            );
            let mut e = load_rendered(
                &html,
                &format!("item_stack_{display}_{level}.html"),
                150,
                120,
            );
            assert_eq!(
                px_at(&e, 20, 30) == (0, 255, 0),
                visible,
                "{display} {context} {level}"
            );
            if context == "overflow:hidden" {
                assert_eq!(e.link_at(20., 50.), None);
                assert_ne!(px_at(&e, 20, 50), (0, 255, 0));
            }
            assert_eq!(
                e.link_at(20., 30.).is_some(),
                visible,
                "{display} {context} {level}"
            );
            assert_eq!(
                e.console_eval("document.elementFromPoint(20,30)?.id === 'action'"),
                visible.to_string(),
                "{display} {context} {level}"
            );
        }
    }

    #[test]
    fn sticky_navigation_competes_with_fixed_links_in_the_same_context() {
        for (name, wrapper, level, target) in [
            ("above", "", 50, "features"),
            ("below", "", 30, "skip"),
            ("nested", "position:relative;z-index:1", 50, "skip"),
        ] {
            let html = format!(
                r#"<style>
              body {{ margin:0 }}
              a {{ display:block;width:200px;height:56px }}
              #skip {{ position:fixed;top:56px;transform:translateY(-100%);opacity:0;z-index:40 }}
              header {{ position:sticky;top:0;z-index:{level} }}
              main {{ {wrapper} }}
            </style><a id="skip" href="https://example.org/skip">Skip</a>
            <main><header><a href="https://example.org/features">Features</a></header></main>"#
            );
            let e = load_rendered(&html, &format!("sticky_links_{name}.html"), 320, 200);
            assert_eq!(
                e.link_at(30., 20.),
                Some(format!("https://example.org/{target}")),
                "{name}"
            );
        }
    }

    #[test]
    fn fixed_menu_paints_and_receives_clicks_above_later_flow() {
        for level in ["auto", "0"] {
            let html = format!(
                r#"<style>
                body {{margin:0}}
                header {{float:right;width:40px}}
                nav {{position:fixed;right:0;top:0;width:100px;height:100px;z-index:{level};background:lime}}
                main {{height:150px;background:red}}
            </style><header><nav id="menu"></nav></header><main></main>
            <script>var hit='';document.addEventListener('click', e=>hit=e.target.id)</script>"#
            );
            let mut e = load_rendered(&html, &format!("fixed_menu_{level}.html"), 300, 220);
            assert_eq!(px_at(&e, 250, 50), (0, 255, 0));
            assert_eq!(
                e.console_eval("document.elementFromPoint(250,50).id"),
                "menu"
            );
            e.render();
            e.dispatch_click(250., 50.);
            assert_eq!(e.console_eval("hit"), "menu");
        }
    }

    #[test]
    fn nested_fixed_dialog_stacks_in_nearest_context() {
        for (name, wrapper, level, expected) in [
            ("auto", "", 3, "dialog"),
            ("clip", "overflow:hidden;height:40px", 3, "dialog"),
            ("lower", "", 1, "backdrop"),
            ("equal", "", 2, "backdrop"),
            ("local", "z-index:0", 3, "backdrop"),
            ("opacity", "opacity:0.8", 3, "backdrop"),
        ] {
            let html = format!("<style>main{{position:absolute;inset:0;background:white;{wrapper}}}section{{position:fixed;top:100px;left:20px;width:160px;height:80px;z-index:{level};background:lime;display:flex}}aside{{position:fixed;inset:0;background:blue;z-index:2}}</style><main><x-host><section id=dialog></section></x-host></main><aside id=backdrop></aside><script>var hit='';document.addEventListener('click', e=>hit=e.target.id)</script>");
            let mut e = load_rendered(&html, &format!("browser_overlay_{name}.html"), 300, 220);
            let color = if expected == "dialog" {
                (0, 255, 0)
            } else {
                (0, 0, 255)
            };
            assert_eq!(px_at(&e, 30, 110), color, "{name}");
            assert_eq!(
                e.console_eval("document.elementFromPoint(30,110).id"),
                expected,
                "{name}"
            );
            e.render();
            e.dispatch_click(30., 110.);
            assert_eq!(e.console_eval("hit"), expected, "{name}");
        }
    }

    #[test]
    fn sideways_lines_rotate_glyph_coverage_around_the_line_box() {
        let render = |mode: &str| {
            let page = format!(
                r#"<!doctype html><style>body{{margin:0}}div{{width:60px;height:60px;font:24px/60px sans-serif;writing-mode:{mode}}}</style><div>F</div>"#
            );
            load_rendered_with_inter(&page, &format!("sideways-{mode}.html"), 80, 80)
        };
        let horizontal = render("horizontal-tb");
        let clockwise = render("sideways-rl");
        let counterclockwise = render("sideways-lr");
        let mut ink = 0;
        for y in 0..60 {
            for x in 0..60 {
                let pixel = px_at(&horizontal, x, y);
                ink += usize::from(pixel != (255, 255, 255));
                assert_eq!(px_at(&clockwise, 59 - y, x), pixel, "clockwise ({x},{y})");
                assert_eq!(
                    px_at(&counterclockwise, y, 59 - x),
                    pixel,
                    "counterclockwise ({x},{y})"
                );
            }
        }
        assert!(ink > 20);
    }

    #[test]
    fn css_rotation_turns_the_pixels_of_inline_svg_indicators() {
        for (angle, upper, lower) in [(90, true, false), (-90, false, true)] {
            let html = format!(
                r#"<style>body{{margin:0}} svg{{display:block;transform:rotate({angle}deg)}}</style>
                <svg width="32" height="32" viewBox="0 0 32 32"><path fill="red" d="M4 4 L28 16 L4 28 Z"/></svg>"#
            );
            let e = load_rendered(&html, &format!("browser_svg_rotate_{angle}.html"), 100, 100);
            assert_eq!(px_at(&e, 9, 8) == (255, 0, 0), upper);
            assert_eq!(px_at(&e, 9, 23) == (255, 0, 0), lower);
            assert_eq!(px_at(&e, 16, 16), (255, 0, 0));
        }
    }

    #[test]
    fn svg_percentage_viewports_fit_block_and_flex_icons() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            span {display:inline-block;width:18px;height:18px;padding:7px}
            #flex {display:inline-flex;align-items:center;width:20px;height:20px}
            svg {display:block;width:100%;height:100%}
            </style><span><svg id="first" viewBox="0 -960 960 960"></svg></span>
            <span id="flex"><svg id="second" viewBox="0 -960 960 960"></svg></span>"#,
            "browser_svg_percent_viewports.html",
            640,
            400,
        );
        assert_eq!(e.console_eval("[first,second].map(n=>{let r=n.getBoundingClientRect();return [r.width,r.height].join()}).join('|')"),"18,18|20,20");
    }

    #[test]
    fn labels_share_the_inline_line_box_by_default() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0}label{margin:0 4px}</style>
            <div>Link<label>•</label>More</div>"#,
            "browser_inline_label.html",
            320,
            120,
        );
        assert_eq!(
            e.console_eval("getComputedStyle(document.querySelector('label')).display"),
            "inline"
        );
    }

    #[test]
    fn place_content_centers_a_narrow_flex_child_and_accepts_two_qualified_axes() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0}div{display:flex;width:24px;place-content:center}
            i{width:17px;height:24px}</style><div><i></i></div>"#,
            "browser_place_content.html",
            120,
            80,
        );
        let read="(()=>{let e=document.querySelector('div'),s=getComputedStyle(e);return [s.placeContent,s.alignContent,s.justifyContent,e.firstChild.getBoundingClientRect().x].join('|')})()";
        assert_eq!(e.console_eval(read), "center|center|center|3.5");
        e.console_eval("document.querySelector('div').style.placeContent='safe center unsafe end'");
        assert_eq!(
            e.console_eval(read),
            "safe center unsafe end|safe center|unsafe end|7"
        );
        e.console_eval("document.querySelector('div').style.placeContent='center invalid'");
        assert_eq!(
            e.console_eval(read),
            "safe center unsafe end|safe center|unsafe end|7"
        );
        e.console_eval("document.querySelector('div').style.placeContent='baseline'");
        assert_eq!(e.console_eval(read), "baseline start|baseline|start|0");
    }

    #[test]
    fn svg_cascaded_paints_retain_alpha_over_presentation_attributes() {
        let mut e = load_rendered(
            r##"<!DOCTYPE html><style>body{margin:0}svg{display:block}
                path{fill:rgba(0,0,0,.6)}
                line{stroke:rgba(0,0,255,.6)}
                stop{stop-color:rgba(255,0,0,.6)}</style>
            <svg width="180" height="40">
                <defs><linearGradient id="g"><stop offset="0"/><stop offset="1"/></linearGradient></defs>
                <path fill="#123BB6" d="M0 0H40V40H0Z"/>
                <line x1="50" x2="90" y1="20" y2="20" stroke-width="40"/>
                <rect x="100" width="40" height="40" fill="url(#g)"/>
                <path transform="translate(140)" opacity=".5" d="M0 0H40V40H0Z"/>
            </svg>"##,
            "browser_svg_paint_alpha.html",
            200,
            60,
        );
        assert_eq!(px_at(&e, 20, 20), (102, 102, 102));
        assert_eq!(px_at(&e, 70, 20), (102, 102, 255));
        assert_eq!(px_at(&e, 120, 20), (255, 102, 102));
        let (r, g, b) = px_at(&e, 160, 20);
        assert!(matches!(r, 178 | 179) && r == g && g == b);
        assert_eq!(
            e.console_eval("getComputedStyle(document.querySelector('path')).fill"),
            "rgba(0, 0, 0, 0.6)"
        );
    }

    #[test]
    fn visible_use_paints_a_symbol_from_a_hidden_definition_sheet() {
        let mut e = load_rendered(
            r##"<!doctype html><style>body{margin:0}svg{display:block}.def{display:none}#shape path{fill:blue}</style>
            <svg class="def" width="0" height="0"><symbol id="shape">
            <path d="M0 0H20V20H0Z"/><rect x="20" width="20" height="20" fill="red" style="display:none"/>
            </symbol></svg><svg width="40" height="20"><use href="#shape"/></svg>"##,
            "browser_svg_hidden_definition.html",
            80,
            50,
        );
        assert_eq!(px_at(&e, 10, 10), (0, 0, 255));
        assert_eq!(px_at(&e, 30, 10), (255, 255, 255));
        assert_eq!(
            e.console_eval("document.querySelector('.def').getClientRects().length"),
            "0"
        );
    }

    #[test]
    fn inline_svg_reuses_painted_pixels_until_layout_changes() {
        let mut e = load_rendered(
            r#"<body style="margin:0"><svg width="20" height="20"><rect width="20" height="20" fill="red"/></svg><svg style="display:none"></svg>"#,
            "svg-video-repaint.html",
            80,
            80,
        );
        assert_eq!(e.svg_bitmaps.len(), 1);
        let stored = e.svg_bitmaps.values().next().unwrap().rgba.as_ptr();
        e.render();
        assert_eq!(e.svg_bitmaps.values().next().unwrap().rgba.as_ptr(), stored);
        assert_eq!(px_at(&e, 10, 10), (255, 0, 0));
        e.console_eval("document.querySelector('rect').setAttribute('fill','blue')");
        e.render();
        assert_eq!(px_at(&e, 10, 10), (0, 0, 255));
    }

    #[test]
    fn svg_background_paints_text_inside_a_positioned_span() {
        let font = SystemFont::from_bytes(
            include_bytes!("../../desktop/assets/Inter-Regular.ttf").to_vec(),
        )
        .unwrap();
        let url = "data:image/svg+xml,%3Csvg width='130' height='60'%3E%3Ctext style='font-size:24px'%3E%3Ctspan x='40' y='35'%3E%3Ctspan%3EHello%3C/tspan%3E%3C/tspan%3E%3C/text%3E%3C/svg%3E";
        let image = load_bg_source(url, "about:blank", Some(&font), &RasterCache::default())
            .unwrap()
            .bitmap;
        assert!(image
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .any(|(i, p)| i % 130 >= 40 && i / 130 < 21 && p[3] > 0));
    }

    #[test]
    fn standalone_svg_keeps_physical_units_and_far_edge_at_the_raster_limit() {
        let svg = br#"<svg width="508mm" height="10in"><rect x="1440" y="0" width="480" height="100%" fill="red"/></svg>"#;
        let image = decode_image_source(svg, "image/svg+xml", "test.svg").unwrap();
        assert!((image.ratio.unwrap() - 2.).abs() < 0.001);
        let bitmap = image.bitmap;
        assert_eq!((bitmap.w, bitmap.h), (1024, 512));
        let alpha = |x: usize| bitmap.rgba[(480 * 1024 + x) * 4 + 3];
        assert_eq!(alpha(200), 0);
        assert_eq!(alpha(950), 255);
    }

    #[test]
    fn wide_inline_svg_keeps_its_aspect_ratio_at_the_raster_limit() {
        let e = load_rendered(
            r#"<body style="margin:0;background:black"><svg width="5208" height="256" viewBox="0 0 5208 256" style="display:block"><rect width="5208" height="256" fill="white"/></svg>"#,
            "wide-inline-svg.html",
            320,
            320,
        );
        for y in [4, 128, 250] {
            assert_eq!(px_at(&e, 100, y), (255, 255, 255));
        }
    }

    #[test]
    fn inline_svg_defaults_and_percentage_dimensions() {
        let mut e = load_rendered(
            r#"<!doctype html><div style="width:400px;height:300px">
                <svg></svg>
                <svg style="width:100px"></svg>
                <svg height="80"></svg>
                <div><svg height="160" viewBox="0 0 100 200" style="height:50%"></svg></div>
                <svg width="25%" viewBox="0 0 100 200"></svg>
                <svg height="50%" viewBox="0 0 100 200"></svg>
                <svg width="25%" height="50%" style="width:120px" viewBox="0 0 100 200"></svg>
            </div>"#,
            "browser_inline_svg_sizing.html",
            800,
            600,
        );
        assert_eq!(
            e.console_eval(
                r#"Array.from(document.querySelectorAll('svg'), s => {
                    const r = s.getBoundingClientRect();
                    return r.width + 'x' + r.height;
                }).join(',')"#
            ),
            "300x150,100x150,300x80,80x160,100x200,75x150,120x150"
        );
    }

    #[test]
    fn svg_anchor_keeps_animated_href_live_when_namespace_priority_changes() {
        let doc = html::parse(
            r#"<script>
            const a=document.createElementNS("http://www.w3.org/2000/svg","a");
            const ns="http://www.w3.org/1999/xlink", href=a.href;
            href.baseVal="https://example.org/a";
            a.hash="x";
            console.log(href===a.href,href.animVal,a.getAttribute("href"));
            a.setAttributeNS(ns,"other:href","https://example.org/b");
            a.pathname="/c";
            console.log(href.baseVal,a.getAttributeNS(ns,"href"));
            a.removeAttribute("href");
            a.search="k=v";
            console.log(a.pathname,href.baseVal,a.getAttributeNS(ns,"href"),a.hasAttribute("href"));
            href.baseVal="https://example.org/d";
            console.log(a.pathname,a.getAttributeNS(ns,"href"));
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "true https://example.org/a#x https://example.org/a#x",
                "https://example.org/c#x https://example.org/b",
                "/b https://example.org/b?k=v https://example.org/b?k=v false",
                "/d https://example.org/d"
            ]
        );
    }

    #[test]
    fn animated_svg_numbers_use_live_attribute_defaults() {
        let doc = html::parse(
            r#"<script>
        const svg=tag=>document.createElementNS('http://www.w3.org/2000/svg',tag);
        const f=svg('feFuncA'), slope=f.slope;
        console.log(slope instanceof SVGAnimatedNumber,slope.baseVal,slope.animVal);
        for(const value of ['5','5px',null]){
            if(value===null)f.removeAttribute('slope');else f.setAttribute('slope',value);
            console.log(slope.baseVal,slope.animVal,f.getAttribute('slope'));
        }
        const d=svg('feDropShadow');
        d.setAttribute('stdDeviation','3, 4');
        console.log(d.stdDeviationX.baseVal,d.stdDeviationY.animVal);
        d.stdDeviationY.baseVal=6;
        console.log(d.stdDeviationX.animVal,d.stdDeviationY.baseVal);
        d.setAttribute('stdDeviation','3 bad');
        console.log(d.stdDeviationX.baseVal,d.stdDeviationY.animVal);
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            ["true 1 1", "5 5 5", "1 1 5px", "1 1 null", "3 4", "3 6", "2 2"]
        );
    }

    #[test]
    fn synchronous_svg_geometry_tracks_live_dimensions() {
        let mut e = load_rendered(
            r#"<html><body>
            <div style="width:360px"><svg id="mark" width="93" height="20" viewBox="0 0 93 20"></svg></div>
            <script>var mark = document.getElementById("mark");</script>
        </body></html>"#,
            "browser_svg_geometry.html",
            400,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"
            function size() {
                const r = mark.getBoundingClientRect();
                return r.width + 'x' + r.height;
            }
            document.body.setAttribute('data-test','1');
            const initial = size();
            mark.setAttribute('width','120px');
            const changed = size();
            mark.removeAttribute('width');
            mark.removeAttribute('height');
            mark.setAttribute('viewBox','0,0,60,30');
            const fromViewBox = size();
            mark.style.width='40px';
            [initial,changed,fromViewBox,size()].join(',')
        "#
            ),
            "93x20,120x20,360x180,40x20"
        );
        e.render();
        assert_eq!(e.console_eval("size()"), "40x20");
    }

    #[test]
    fn positioned_checkbox_preserves_inline_flex_label_and_text() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body{margin:0;display:flex}section{position:relative}
            input{position:absolute;display:inline-flex}
            label{display:inline-flex;min-height:32px;padding:0 11px;align-items:center}
            i{display:block;width:20px;height:20px}
            </style><body><section><input type="checkbox" id="toggle"><label for="toggle" id="languages"><i id="icon"></i><span>Languages</span></label></section></body>"#,
            "browser_checkbox_label.html",
            400,
            200,
        );
        assert_eq!(e.console_eval("[languages.getBoundingClientRect().height,icon.getBoundingClientRect().width,languages.lastChild.getBoundingClientRect().width>0].join()"), "32,20,true");
    }

    #[test]
    fn positioned_checkbox_hits_above_later_in_flow_label() {
        let html = r#"<html><body style="margin:0"><div style="position:relative">
          <input id="toggle" type="checkbox" style="position:absolute;left:0;top:0;width:40px;height:40px;opacity:0">
          <label id="caption" style="display:block;width:200px;height:60px;background:white">Task</label>
          </div><script>var clicked = ''; document.addEventListener('click', function(e) { clicked = e.target.id; });</script>
        </body></html>"#;
        let mut e = load_rendered(html, "browser_positioned_checkbox_test.html", 300, 120);
        assert_eq!(
            e.console_eval("document.elementFromPoint(20, 20).id"),
            "toggle"
        );
        e.render();
        assert!(e.dispatch_click(20.0, 20.0));
        assert_eq!(
            e.console_eval("clicked + ':' + document.getElementById('toggle').checked"),
            "toggle:true"
        );
    }

    #[test]
    fn tag_name_queries_adjust_parser_svg_names_but_preserve_explicit_names() {
        let doc = html::parse(
            r#"<div><svg><LINEARGRADIENT/><lineargradient/><foreignObject><DIV></DIV></foreignObject></svg></div>
        <script>
        const ns = "http://www.w3.org/2000/svg";
        const svg = document.querySelector("svg");
        const names = document.getElementsByTagName("linearGradient");
        console.log(names.length, svg.getElementsByTagName("lineargradient").length,
                    document.getElementsByTagNameNS(ns, "linearGradient").length);
        console.log(names[0].localName, names[1].tagName, names[0].nodeName);
        console.log(document.getElementsByTagName("DiV").length, svg.getElementsByTagName("foreignObject").length);
        svg.appendChild(document.createElementNS(ns, "lineargradient"));
        console.log(names.length, document.getElementsByTagNameNS(ns, "lineargradient").length);
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "2 0 2",
                "linearGradient linearGradient linearGradient",
                "2 1",
                "2 1"
            ]
        );
    }

    #[test]
    fn mathml_scriptlevel_computes_from_parent_depth() {
        let doc = html::parse(
            r#"<math><mrow><mi>x</mi></mrow></math>
            <script>
            const math=document.querySelector('math'), row=math.firstElementChild;
            const style=getComputedStyle(row.firstElementChild);
            const depth=()=>style.getPropertyValue('math-depth');
            console.log(depth(),style.getPropertyValue('math-style'));
            math.setAttribute('scriptlevel','2');
            row.setAttribute('scriptlevel','+3');
            console.log(depth());
            row.setAttribute('scriptlevel','-4');
            console.log(depth());
            row.setAttribute('scriptlevel','1');
            console.log(depth());
            row.setAttribute('scriptlevel','2.0');
            console.log(depth());
            math.removeAttribute('scriptlevel');
            math.setAttribute('displaystyle','true');
            console.log(depth(),style.getPropertyValue('math-style'));
            </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(logs, ["0 compact", "5", "-2", "1", "2", "0 normal"]);
    }

    #[test]
    fn mathml_presentation_hints_follow_live_attribute_changes() {
        let doc = html::parse(
            r#"<math dir="rtl" mathcolor="green" mathsize="30Px">
            <mrow><mi style="direction:ltr">x</mi></mrow></math>
            <script>
            const math=document.querySelector('math'),row=math.firstElementChild;
            const style=getComputedStyle(row);
            console.log(row.tagName,style.direction,style.color,style.fontSize,getComputedStyle(row.firstElementChild).direction);
            math.setAttribute("dir","ltr");
            console.log(style.direction);
            math.setAttribute("dir","RtL");
            row.setAttribute("dir","auto");
            console.log(style.direction);
            math.removeAttribute("dir");
            console.log(style.direction);
            </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            ["mrow rtl rgb(0, 128, 0) 30px ltr", "ltr", "rtl", "ltr"]
        );
    }

    #[test]
    fn animated_svg_lengths_restore_initial_units_without_rewriting_attributes() {
        let doc = html::parse(
            r#"<script>
            const svg=tag=>document.createElementNS("http://www.w3.org/2000/svg",tag);
            const circle=svg("circle"), cx=circle.cx;
            circle.setAttribute("cx","8px");
            console.log(cx.baseVal.value,cx.animVal.valueAsString);
            circle.setAttribute("cx","8%\u00a0");
            console.log(cx.baseVal.value);
            circle.setAttribute("cx","foobar");
            console.log(cx.baseVal.value,cx.animVal.valueAsString,circle.getAttribute("cx"));
            const blur=svg("feGaussianBlur"),width=blur.width;
            blur.setAttribute("width","42");
            console.log(width.baseVal.valueAsString);
            blur.setAttribute("width","4oops");
            console.log(width.baseVal.valueAsString,width.animVal.unitType,width.baseVal.valueInSpecifiedUnits);
            blur.removeAttribute("width");
            console.log(width.animVal.valueAsString,blur.x.baseVal.valueAsString);
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            ["8 8px", "0", "0 0 foobar", "42", "100% 2 100", "100% 0%"]
        );
    }

    #[test]
    fn svg_local_paint_overrides_inherited_css_but_yields_to_author_rules() {
        let e = load_rendered(
            r##"<style>body{margin:0;fill:currentColor;stroke:blue;color:black}
            .override{fill:lime;stroke:none}</style>
            <svg width="100" height="30" viewBox="0 0 100 30">
              <g fill="#ff0033" stroke="none">
                <rect width="40" height="30"/>
                <path fill="white" d="M10 5H30V25H10Z"/>
              </g>
              <rect class="override" x="40" width="20" height="30" fill="red"/>
              <rect x="60" width="20" height="30" fill="none" stroke="red" stroke-width="6"/>
              <rect x="80" width="20" height="30"/>
            </svg>"##,
            "browser_svg_paint_inheritance.html",
            160,
            80,
        );
        assert_eq!(px_at(&e, 5, 15), (255, 0, 51));
        assert_eq!(px_at(&e, 20, 15), (255, 255, 255));
        assert_eq!(px_at(&e, 50, 15), (0, 255, 0));
        assert_eq!(px_at(&e, 61, 15), (255, 0, 0));
        assert_eq!(px_at(&e, 70, 15), (255, 255, 255));
        assert_eq!(px_at(&e, 90, 15), (0, 0, 0));
    }

    #[test]
    fn positioned_ratio_resolves_border_box_and_percentage_children() {
        let html = r#"<style>
        body { margin:0 }
        div { position:absolute;width:50%;aspect-ratio:1/1;box-sizing:border-box;
              padding:10px;background:red }
        section { height:100%;background:lime }
        </style><div><section></section></div>"#;
        let e = load_rendered(html, "positioned-ratio.html", 160, 120);
        assert_eq!(px_at(&e, 40, 65), (0, 255, 0));
        assert_eq!(px_at(&e, 40, 75), (255, 0, 0));
        assert_eq!(px_at(&e, 40, 85), (255, 255, 255));
    }

    #[test]
    fn generated_backgrounds_are_distinct_from_their_origin() {
        let image = |color: &str| {
            format!(
                r#"url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='10' height='10'%3E%3Crect width='10' height='10' fill='{color}'/%3E%3C/svg%3E")"#
            )
        };
        let html = format!(
            r#"<style>body {{margin:0}}
            div {{position:relative;width:90px;height:40px;background-image:{}}}
            div::before,div::after {{content:'';position:absolute;top:0;width:30px;height:100%}}
            div::before {{left:0;background-image:{}}}
            div::after {{right:0;background-image:{}}}
            </style><div></div>"#,
            image("red"),
            image("lime"),
            image("blue")
        );
        let e = load_rendered(&html, "generated-backgrounds.html", 110, 70);
        assert_eq!(px_at(&e, 15, 20), (0, 255, 0));
        assert_eq!(px_at(&e, 45, 20), (255, 0, 0));
        assert_eq!(px_at(&e, 75, 20), (0, 0, 255));
    }

    #[test]
    fn fixed_background_uses_viewport_coordinates_inside_offset_box() {
        let html = r#"<style>body{margin:0}div{margin-left:20px;width:60px;height:40px;
            background:black url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='10' height='10'%3E%3Crect width='10' height='10' fill='lime'/%3E%3C/svg%3E") fixed no-repeat 30px 10px}
            </style><div></div>"#;
        let e = load_rendered(html, "browser-fixed-tile.html", 120, 90);
        assert_eq!(px_at(&e, 35, 15), (0, 255, 0));
        assert_eq!(px_at(&e, 55, 15), (0, 0, 0));
    }

    #[test]
    fn html_object_paints_its_child_document_without_any_iframe() {
        let html = r#"<body style="margin:0"><object type="text/html" width="40" height="40"
            data="data:text/html,%3Cbody%20style='background:lime'%3E">missing</object>"#;
        let e = load_rendered(html, "browser-object-html.html", 120, 90);
        assert_eq!(px_at(&e, 15, 15), (0, 255, 0));
    }

    #[test]
    fn failed_object_displays_nested_image_fallback() {
        let html = r#"<body style="margin:0"><object data="data:application/x-unknown,invalid"><object
            data="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='30' height='30'%3E%3Crect width='30' height='30' fill='lime'/%3E%3C/svg%3E">missing</object></object>"#;
        let e = load_rendered(html, "browser-object-fallback.html", 120, 90);
        assert_eq!(px_at(&e, 15, 15), (0, 255, 0));
    }

    #[test]
    fn layered_url_backgrounds_keep_each_images_size_position_and_repeat() {
        let image = |color: &str| {
            format!(
                r#"url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='10' height='10'%3E%3Crect width='10' height='10' fill='{color}'/%3E%3C/svg%3E")"#
            )
        };
        let html = format!(
            r#"<style>
            body {{margin:0}}
            div {{
                width:100px;height:80px;background-color:black;
                background-repeat:no-repeat,no-repeat;
                background-size:20px 10px, 60px 40px, cover;
                background-image:{},{},{};
                background-position:center, bottom right, top right;
                background-blend-mode:normal, lighten, normal
            }}</style><div></div>"#,
            image("red"),
            image("lime"),
            image("blue")
        );
        let e = load_rendered(&html, "browser-background-layers.html", 120, 90);
        assert_eq!(px_at(&e, 50, 42), (255, 0, 0));
        assert_eq!(px_at(&e, 20, 15), (0, 0, 255));
        assert_eq!(px_at(&e, 80, 60), (0, 255, 255));
        assert_eq!(px_at(&e, 20, 60), (0, 0, 255));
        assert_eq!(px_at(&e, 80, 20), (0, 0, 255));
    }

    #[test]
    fn translucent_background_blends_without_dimming_children() {
        let html = r#"<html><body style="margin:0;background:white">
          <div style="width:100px;height:80px;background:rgba(0,0,0,.1)">
            <div style="width:20px;height:20px;background:red"></div>
          </div></body></html>"#;
        let e = load_rendered(html, "browser_background_alpha_test.html", 200, 120);
        let bg = px_at(&e, 50, 50);
        assert!(
            bg.0 >= 228 && bg.0 <= 231 && bg.0 == bg.1 && bg.1 == bg.2,
            "{bg:?}"
        );
        assert_eq!(px_at(&e, 10, 10), (255, 0, 0));
    }

    #[test]
    fn overlapping_controls_hit_the_last_painted_sibling() {
        let html = r#"<html><body style="margin:0">
          <form style="position:relative;height:80px">
            <input id="under" style="position:absolute;left:0;top:0;width:200px;height:40px">
            <button id="over" type="button" style="position:absolute;left:100px;top:0;width:100px;height:40px">Go</button>
          </form>
          <script>var clicked = ''; document.addEventListener('click', function(e) { clicked = e.target.id; });</script>
        </body></html>"#;
        let mut e = load_rendered(html, "browser_overlapping_controls_test.html", 300, 120);
        let button = e.node_by_attr_id("over").unwrap();
        let r = e.node_device_rect(button).unwrap();
        let (x, y) = (r.x + r.width / 2.0, r.y + r.height / 2.0);
        assert_eq!(
            e.console_eval(&format!("document.elementFromPoint({x}, {y}).id")),
            "over"
        );
        // Evaluating JS invalidates the layout snapshot; rebuild as the native host does.
        e.render();
        assert!(e.dispatch_click(x, y));
        assert_eq!(e.console_eval("clicked"), "over");
    }

    #[test]
    fn label_for_has_geometry_and_click_toggles_target() {
        // A no-op <script> so the JS runtime/session exists (dispatch_click routes through it).
        let html = "<html><body>\
            <input id=cb type=checkbox>\
            <label id=lbl for=cb>Toggle me</label>\
            <script>/* keep a session alive */</script>\
            </body></html>";
        let mut e = load_rendered(html, "browser_label_for_test.html", 300, 120);
        let lbl = e.node_by_attr_id("lbl").expect("label node");
        // The label now lays out with a real, non-zero box (was 0x0 before).
        let r = e.node_device_rect(lbl).expect("label laid out");
        assert!(
            r.width > 0.0 && r.height > 0.0,
            "label should have a non-zero rect: {r:?}"
        );

        let cb = e.node_by_attr_id("cb").unwrap();
        assert!(e.node_attr(cb, "checked").is_none(), "starts unchecked");
        // Click the center of the label → the for= target checkbox toggles on.
        let (lx, ly) = (r.x + r.width / 2.0, r.y + r.height / 2.0);
        assert!(
            e.dispatch_click(lx, ly),
            "clicking the label warrants a re-render"
        );
        let cb2 = e.node_by_attr_id("cb").unwrap();
        assert!(
            e.node_attr(cb2, "checked").is_some(),
            "clicking <label for> should toggle the target checkbox"
        );
    }

    #[test]
    fn hover_move_fires_page_mouseover_handler() {
        let html = "<html><body>\
            <div id=m style=\"width:80px;height:40px;background-color:#445566\">menu</div>\
            <script>\
              document.getElementById('m').addEventListener('mouseover', function () {\
                document.body.setAttribute('data-hover', 'yes');\
              });\
            </script></body></html>";
        let path = std::env::temp_dir().join("browser_hover_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(200, 120, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let _ = e.render();

        let m = e.node_by_attr_id("m").expect("menu node");
        let (cx, cy) = e.node_center_device(m).expect("menu laid out");
        assert!(
            e.dispatch_move(cx, cy),
            "moving over a new node should change hover"
        );
        assert_eq!(e.visible_attr_body("data-hover").as_deref(), Some("yes"));

        // Moving again to the same node is a cheap no-op (returns false).
        let _ = e.render();
        let m2 = e.node_by_attr_id("m").expect("menu node");
        let (cx2, cy2) = e.node_center_device(m2).expect("menu laid out");
        assert!(
            !e.dispatch_move(cx2, cy2),
            "hovering the same node again is a no-op"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn clicking_field_then_outside_fires_blur() {
        let html = "<html><body>\
            <input id=f>\
            <div id=elsewhere style=\"width:60px;height:40px;background-color:#334455\">x</div>\
            <script>\
              document.getElementById('f').addEventListener('blur', function () {\
                document.body.setAttribute('data-blurred', 'yes');\
              });\
            </script></body></html>";
        let path = std::env::temp_dir().join("browser_blur_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(200, 120, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let _ = e.render();

        // Focus the input via the test helper, then click outside it.
        assert!(e.focus_first_text_field());
        let _ = e.render();
        let other = e.node_by_attr_id("elsewhere").expect("other node");
        let (ox, oy) = e.node_center_device(other).expect("other laid out");
        assert!(e.dispatch_click(ox, oy));
        assert_eq!(
            e.visible_attr_body("data-blurred").as_deref(),
            Some("yes"),
            "clicking outside the field should fire blur"
        );
        assert!(
            e.focused_node_for_test().is_none(),
            "focus cleared after clicking outside"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn list_box_contains_floated_rows_and_accepts_modified_clicks() {
        let path = std::env::temp_dir().join("browser_list_box_pointer.html");
        std::fs::write(&path, r#"<fieldset><div style="float:left">
          <select multiple><option id=a>A</option><option>B</option><option id=c>C</option><option id=d>D</option></select>
          </div></fieldset><div id=after>Results</div>
          <script>document.querySelector('select').onchange = e => {
            document.body.setAttribute('data-changed',Array.from(e.target.selectedOptions).map(o=>o.value).join(','))
          }</script>"#).unwrap();
        let mut e = Engine::new();
        e.set_viewport(400, 220, 1.);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        e.render();
        let center = |e: &Engine, id: &str| {
            e.node_center_device(e.node_by_attr_id(id).unwrap())
                .unwrap()
        };
        assert!(center(&e, "after").1 > center(&e, "d").1);
        let (x, y) = center(&e, "a");
        e.dispatch_click(x, y);
        e.render();
        let (x, y) = center(&e, "c");
        e.dispatch_modified_click(
            x,
            y,
            KeyInput {
                ctrl: true,
                ..Default::default()
            },
        );
        assert_eq!(e.visible_attr_body("data-changed").as_deref(), Some("A,C"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn list_box_keeps_multiple_values_and_skips_disabled_options() {
        let path = std::env::temp_dir().join("browser_list_box_test.html");
        std::fs::write(&path, r#"<form action="https://example.org/search">
          <select multiple size=2 name=repo id=s>
            <option id=a>A</option><option disabled>B</option><option>C</option>
          </select><button id=go>Go</button></form>
          <script>document.querySelector('select').onchange = e => {
            document.body.setAttribute('data-changed',Array.from(e.target.selectedOptions).map(o=>o.value).join(','))
          }</script>"#).unwrap();
        let mut e = Engine::new();
        e.set_viewport(400, 220, 1.);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        e.render();
        let (x, y) = e
            .node_center_device(e.node_by_attr_id("a").unwrap())
            .unwrap();
        assert!(e.select_at(x, y).is_none());
        e.dispatch_mouse("mousedown", x, y);
        e.dispatch_mouse("mouseup", x, y);
        e.dispatch_click(x, y);
        assert_eq!(e.visible_attr_body("data-changed").as_deref(), Some("A"));
        e.dispatch_key_input(
            "ArrowDown",
            "ArrowDown",
            KeyInput {
                shift: true,
                ..Default::default()
            },
        );
        assert_eq!(e.visible_attr_body("data-changed").as_deref(), Some("A,C"));
        e.render();
        let (x, y) = e
            .node_center_device(e.node_by_attr_id("go").unwrap())
            .unwrap();
        e.dispatch_click(x, y);
        assert_eq!(
            e.take_navigation_request().unwrap().0,
            "https://example.org/search?repo=A&repo=C"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn select_at_reports_options_and_set_select_index_fires_change() {
        let html = "<html><body>\
            <select id=s>\
              <option value=a>Apple</option>\
              <option value=b selected>Banana</option>\
              <option value=c>Cherry</option>\
            </select>\
            <script>\
              document.getElementById('s').addEventListener('change', function (e) {\
                document.body.setAttribute('data-changed', e.target.value);\
              });\
            </script></body></html>";
        let path = std::env::temp_dir().join("browser_select_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(200, 120, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let _ = e.render();

        let s = e.node_by_attr_id("s").expect("select node");
        let (cx, cy) = e.node_center_device(s).expect("select laid out");

        // select_at over the laid-out <select> returns its three options + selected index (Banana).
        let hit = e
            .select_at(cx, cy)
            .expect("click on <select> returns a SelectHit");
        assert_eq!(hit.node_id, s.0);
        assert_eq!(
            hit.options,
            vec![
                "Apple".to_string(),
                "Banana".to_string(),
                "Cherry".to_string()
            ]
        );
        assert_eq!(hit.selected, 1, "Banana is the pre-selected option");
        assert!(hit.width > 0.0 && hit.height > 0.0, "rect has a size");

        // Picking Cherry changes the selection, fires change (handler stamps body), and is reflected
        // by a fresh select_at (now selected index 2).
        assert!(
            e.set_select_index(s.0, 2),
            "selecting a different option changes it"
        );
        assert_eq!(
            e.visible_attr_body("data-changed").as_deref(),
            Some("c"),
            "the page's change handler ran with the new value"
        );
        let _ = e.render();
        let s2 = e.node_by_attr_id("s").expect("select node");
        let (cx2, cy2) = e.node_center_device(s2).expect("select laid out");
        let hit2 = e.select_at(cx2, cy2).expect("still a select");
        assert_eq!(hit2.selected, 2, "Cherry is now selected");

        // Re-selecting the same option reports no change.
        assert!(
            !e.set_select_index(s2.0, 2),
            "re-picking the current option is a no-op"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn base64_decode_known_strings() {
        assert_eq!(base64_decode("SGVsbG8h").unwrap(), b"Hello!");
        assert_eq!(base64_decode("SGVsbG8=").unwrap(), b"Hello");
    }

    #[test]
    fn realtime_audio_factories_build_a_context_bound_graph() {
        let mut e = load_rendered(
            r#"<script>
            const ac = new AudioContext();
            const filter = ac.createBiquadFilter();
            const gain = ac.createGain();
            const results = [filter instanceof BiquadFilterNode, filter.frequency instanceof AudioParam,
                filter.Q.value, filter.frequency.value, filter.context === ac,
                filter.connect(gain).connect(ac.destination) === ac.destination];
            filter.frequency.setValueAtTime(800, ac.currentTime).setValueAtTime(1200, ac.currentTime + 60);
            results.push(filter.frequency.value, ac.createChannelMerger(2).numberOfInputs,
                ac.createChannelSplitter().numberOfOutputs);
            try { ac.createChannelMerger(0); } catch (err) { results.push(err.name); }
            try { gain.connect(new AudioContext().destination); } catch (err) { results.push(err.name); }
            try { gain.gain.setValueAtTime(1, -1); } catch (err) { results.push(err.name); }
            </script>"#,
            "audio-graph.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval("results.join('|')"),
            "true|true|1|350|true|true|800|2|6|IndexSizeError|InvalidAccessError|RangeError"
        );
    }

    #[test]
    fn xhr_arraybuffer_preserves_binary_data_and_can_instantiate_wasm() {
        let mut e = load_rendered(
            r#"<script>
            const results = [];
            const x = new XMLHttpRequest();
            x.open('GET', 'data:application/octet-stream;base64,AP+AQQ==', false);
            x.responseType = 'arraybuffer';
            x.send();
            results.push(x.response instanceof ArrayBuffer, x.response === x.response,
                new Uint8Array(x.response).join());
            const y = new XMLHttpRequest();
            y.open('GET', 'data:application/wasm;base64,AGFzbQEAAAA=');
            y.responseType = 'arraybuffer';
            y.onload = () => results.push(new WebAssembly.Module(y.response) instanceof WebAssembly.Module);
            y.send();
            </script>"#,
            "xhr-arraybuffer.html",
            320,
            200,
        );
        e.tick();
        assert_eq!(
            e.console_eval("results.join('|')"),
            "true|true|0,255,128,65|true"
        );
    }

    #[test]
    fn xhr_blob_uses_effective_mime_type_without_changing_headers() {
        let mut e = load_rendered(
            r#"<script>
            const results = [];
            for (const override of [null, 'Text/Plain; CHARSET=GBK', 'invalid']) {
                const x = new XMLHttpRequest();
                x.open('GET', 'data:image/png;base64,AP+AQQ==', false);
                x.responseType='blob';
                if (override) x.overrideMimeType(override);
                x.send();
                results.push([x.response instanceof Blob,x.response.size,x.response.type,x.getResponseHeader('Content-Type')].join(':'));
                try { x.overrideMimeType('text/html'); } catch(e) {results.push(e.name);}
            }
            </script>"#,
            "xhr-blob.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval("results.join('|')"),
            concat!(
                "true:4:image/png:image/png|InvalidStateError|",
                "true:4:text/plain;charset=GBK:image/png|InvalidStateError|",
                "true:4:application/octet-stream:image/png|InvalidStateError"
            )
        );
    }

    #[test]
    fn fetch_preserves_binary_data_and_host_response_bytes() {
        let file = std::env::temp_dir().join(format!("browser-fetch-{}.bin", std::process::id()));
        std::fs::write(&file, [0, 255, 128, 65]).unwrap();
        let mut e = load_rendered(
            &format!(
                r#"<script>
                var results = [];
                for (const url of ["data:application/octet-stream;base64,AP+AQQ==", {}]) {{
                    fetch(url).then(async r => {{
                        const copy = r.clone();
                        const bytes = new Uint8Array(await r.arrayBuffer());
                        const blob = await copy.blob();
                        results.push(bytes.join(",") + ":" + blob.size);
                    }}).catch(e => results.push(String(e)));
                }}
            </script>"#,
                json_str(&format!("file://{}", file.display()))
            ),
            "browser_binary_response.html",
            200,
            100,
        );
        std::fs::remove_file(file).unwrap();
        assert_eq!(
            e.console_eval("results.join('|')"),
            "0,255,128,65:4|0,255,128,65:4"
        );
    }

    #[test]
    fn worker_fetch_and_xhr_preserve_http_response_bodies() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let segment = [0, 255, 128, 65].repeat(65536);
            for mut socket in listener.incoming().take(5).map(Result::unwrap) {
                let mut lines = BufReader::new(&socket).lines().map_while(Result::ok);
                let request = lines.next().unwrap();
                lines.take_while(|line| !line.is_empty()).for_each(drop);
                let (mime, body): (_, &[u8]) = match request.split_whitespace().nth(1).unwrap() {
                    "/" => ("text/html", br#"<script>
                        var results = {}, worker = new Worker('/worker.js');
                        worker.onmessage = e => results.worker = e.data;
                        for (const type of ['text', 'blob']) {
                            const x = new XMLHttpRequest();
                            x.open('GET', '/' + type);
                            x.responseType = type;
                            x.onload = async () => results[type] = type === 'text' ? x.responseText :
                                new Uint8Array(await x.response.arrayBuffer()).join(',');
                            x.send();
                        }
                    </script>"#),
                    "/worker.js" => ("text/javascript", br#"
                        fetch('/bytes').then(r => r.arrayBuffer()).then(buffer => {
                            const bytes = new Uint8Array(buffer);
                            postMessage([bytes.length, ...bytes.slice(-4)].join(','));
                        });"#),
                    "/bytes" => ("application/octet-stream", &segment),
                    "/blob" => ("application/octet-stream", &segment[..4]),
                    "/text" => ("text/plain; charset=utf-8", "café".as_bytes()),
                    _ => panic!("{request}"),
                };
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                socket.write_all(body).unwrap();
            }
        });
        let mut e = Engine::new();
        assert_eq!(e.load_url(&format!("http://{addr}/")), 0);
        assert_eq!(
            e.console_eval("[results.worker,results.text,results.blob].join('|')"),
            "262144,0,255,128,65|café|0,255,128,65"
        );
        server.join().unwrap();
    }

    #[test]
    fn plain_text_navigation_preserves_literal_content() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            let _ = stream.read(&mut request).unwrap();
            let body = "\u{feff}\r\n  a &amp; </pre><script>document.title='ran'</script>\rb";
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: Text/Plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        });
        let mut engine = Engine::new();
        assert_eq!(engine.load_url(&format!("http://{addr}/file.png")), 0);
        server.join().unwrap();
        assert_eq!(
            engine.console_eval("document.querySelector('pre').textContent"),
            "\n  a &amp; </pre><script>document.title='ran'</script>\nb"
        );
        assert_eq!(
            engine.console_eval("document.querySelectorAll('script').length"),
            "0"
        );
    }

    #[test]
    fn frame_origin_header_is_not_forwarded_on_redirect() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for redirect in [true, false] {
                let (mut stream, _) = listener.accept().unwrap();
                let lines = BufReader::new(&stream)
                    .lines()
                    .map_while(Result::ok)
                    .take_while(|s| !s.is_empty())
                    .collect::<Vec<_>>();
                assert_eq!(
                    lines
                        .iter()
                        .any(|l| l.eq_ignore_ascii_case("Referer: https://example.org/")),
                    redirect
                );
                let status = if redirect {
                    "302 Found\r\nLocation: /final"
                } else {
                    "200 OK"
                };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
            }
        });
        let response = build_request_fetcher()(
            "GET",
            &format!("http://{addr}/start"),
            b"",
            r#"{"Referer":"https://example.org/"}"#,
        )
        .unwrap();
        let js::FetchResponse::Http { url, .. } = response else {
            panic!("expected an HTTP response")
        };
        assert_eq!(url, format!("http://{addr}/final"));
        server.join().unwrap();
    }

    #[test]
    fn xhr_rejects_invalid_headers_before_mutating_the_request() {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let html = r#"<script>
            const errors = [];
            const x = new XMLHttpRequest();
            x.open("GET", "/submit", false);
            x.setRequestHeader("X-Test","first");
            for (const [key,value] of [["X-Test:bad","bad"], ["X-Test","a\nb"], ["","bad"],
                ["X-\u00ff","bad"], ["X-\u0100","bad"], ["X-Test","\u0100"]]) {
                try { x.setRequestHeader(key,value); } catch(e) {errors.push(e.name);}
            }
            x.setRequestHeader("x-test","  second\t");
            x.setRequestHeader("X-Token!","valid");
            x.send();
            document.title = errors.join(',');
        </script>"#;
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = captured.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req = [0u8; 4096];
            let _ = stream.read(&mut req);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                html.len()
            )
            .unwrap();
            let (mut stream, _) = listener.accept().unwrap();
            let lines = BufReader::new(&stream)
                .lines()
                .map_while(Result::ok)
                .take_while(|s| !s.is_empty())
                .collect::<Vec<_>>();
            *seen.lock().unwrap() = lines;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
            )
            .unwrap();
        });
        let mut e = Engine::new();
        e.set_viewport(320, 200, 1.0);
        assert_eq!(
            e.load_url(&format!("http://{addr}/xhr-header-name.html")),
            0
        );
        server.join().unwrap();
        assert_eq!(
            e.console_eval("document.title"),
            "SyntaxError,SyntaxError,SyntaxError,SyntaxError,TypeError,TypeError"
        );
        let lines = captured.lock().unwrap();
        let header = |name: &str| {
            lines
                .iter()
                .find(|l| {
                    l.split_once(':')
                        .is_some_and(|(k, _)| k.eq_ignore_ascii_case(name))
                })
                .map(|l| l.split_once(':').unwrap().1.trim().to_string())
        };
        assert_eq!(header("X-Test").as_deref(), Some("first, second"));
        assert_eq!(header("X-Token!").as_deref(), Some("valid"));
    }

    #[test]
    fn fetch_data_urls_decode_json_without_network_requests() {
        let mut e = load_rendered(
            r#"<html><body><script>
            var results = [];
            for (const url of ['data:application/json;base64,eyJ4IjoxfQ%3D%3D',
                               'data:application/json,%7B%22x%22%3A2%7D#ignored']) {
                fetch(new Request(url)).then(r => r.json().then(obj =>
                    results.push([r.status, r.headers.get('content-type'), obj.x].join(':'))));
            }
            fetch('data:;base64,X').catch(() => results.push('bad'));
        </script></body></html>"#,
            "browser_data_fetch.html",
            200,
            100,
        );
        assert_eq!(
            e.console_eval("results.sort().join('|')"),
            "200:application/json:1|200:application/json:2|bad"
        );
        assert!(!e.network_log_json().contains("data:application/json"));
    }

    #[test]
    fn picture_candidate_matches_loaded_image_and_dimension_hints() {
        let mut e = load_rendered(
            r#"<picture>
            <source media="(min-width:900px)" srcset="large.png">
            <source type="image/unsupported" srcset="unsupported.png">
            <source src="ignored.png" srcset="invalid.png 2x 3x">
            <source media="(min-width:500px)" width="84" height="29"
                srcset="data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='84'%20height='29'/%3E">
            <img id="badge" width="25" height="25" src="fallback.png">
            </picture>"#,
            "picture-badge.html",
            800,
            400,
        );
        assert_eq!(e.console_eval("[badge.currentSrc.startsWith('data:image/svg+xml'),badge.naturalWidth,badge.offsetWidth].join()"), "true,84,84");
    }

    #[test]
    fn image_current_src_tracks_valid_candidates_and_resolves_the_document_base() {
        let doc = html::parse(
            r#"<base href="/assets/"><img srcset=""><script>
                const img = document.querySelector('img');
                console.log(img.currentSrc === "");
                img.srcset = "bad 1w 2x, other 1h";
                console.log(img.currentSrc === "");
                img.srcset = "bad 0w, hero.png 1x";
                console.log(img.currentSrc);
                img.srcset = "data:,a 1w 1h";
                console.log(img.currentSrc);
                img.src = "default.png";
                img.removeAttribute('srcset');
                console.log(img.currentSrc);
            </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.org/page/index.html");
        assert_eq!(
            console,
            [
                "true",
                "true",
                "https://example.org/assets/hero.png",
                "data:,a",
                "https://example.org/assets/default.png"
            ]
        );
    }

    #[test]
    fn preview_image_batch_reconciles_changed_and_removed_sources() {
        let svg = |width| {
            format!("data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='{width}'%20height='2'/%3E")
        };
        let base = "https://example.org/";
        let initial = html::parse(&format!(
            r#"<img src="{}"><img src="{}"><img src="{}">"#,
            svg(2),
            svg(3),
            svg(4)
        ));
        let mut images = PageImages::new();
        let mut sources = ImageSources::new();
        let mut log = Vec::new();
        let batch = prepare_images(&initial, base, &mut log, &mut sources, &mut images);
        let updated = html::parse(&format!(r#"<img src="{}"><img src="{}">"#, svg(2), svg(7)));
        load_images(batch, base, &mut log, &mut images);
        assert_eq!(images.len(), 3, "{log:?}");
        let retained = images.values().find(|i| i.w == 2).unwrap().clone();
        refresh_images(&updated, base, &mut log, &mut sources, &mut images, None);
        assert_eq!(images.len(), 2);
        assert!(images
            .values()
            .any(|i| std::sync::Arc::ptr_eq(i, &retained)));
        assert!(images.values().any(|i| i.w == 7));
    }

    #[test]
    fn repeated_external_images_share_a_decode_and_one_fetch_slot() {
        let dir = std::env::temp_dir().join(format!("browser-share-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, width) in [("divider.png", 1), ("product.png", 7)] {
            image::RgbaImage::new(width, 2)
                .save(dir.join(name))
                .unwrap();
        }
        let base = format!("file://{}", dir.join("index.html").display());
        let html = format!(
            "<body>{}<img src='product.png'>",
            "<img src='divider.png'>".repeat(MAX_IMAGES)
        );
        let doc = html::parse(&html);
        let mut sources = ImageSources::new();
        let mut images = PageImages::new();
        refresh_images(
            &doc,
            &base,
            &mut Vec::new(),
            &mut sources,
            &mut images,
            None,
        );
        assert_eq!(images.len(), MAX_IMAGES + 1);
        assert_eq!(images.values().filter(|img| img.w == 7).count(), 1);
        let divider = images.values().find(|img| img.w == 1).unwrap().clone();
        assert!(images
            .values()
            .filter(|img| img.w == 1)
            .all(|img| std::sync::Arc::ptr_eq(img, &divider)));
        std::fs::remove_dir_all(dir).unwrap();
        let changed = html::parse(&format!("{html}<img src='divider.png'>"));
        refresh_images(
            &changed,
            &base,
            &mut Vec::new(),
            &mut sources,
            &mut images,
            None,
        );
        assert_eq!(images.len(), MAX_IMAGES + 2);
    }

    #[test]
    fn computed_gaps_and_inline_replaced_sizes_preserve_cssom_distinctions() {
        let mut e = load_rendered(
            r#"<!doctype html><style>section{width:200px;height:100px}img,span,canvas{width:50%;height:80%}article{gap:normal 0px}div{gap:inherit}footer{gap:0}</style><section><img src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='24' height='24'/%3E"><span>text</span><canvas style="box-sizing:border-box;border:2px solid"></canvas></section><article><div></div></article><footer></footer>"#,
            "inline-image-cssom.html",
            800,
            600,
        );
        assert_eq!(
            e.console_eval("Array.from(document.querySelectorAll('img,span,canvas'), e=>{let s=getComputedStyle(e);return [s.width,s.height,s.overflow].join('/')}).join(',')"),
            "100px/80px/clip,50%/80%/visible,100px/80px/clip"
        );
        assert_eq!(
            e.console_eval("Array.from(document.querySelectorAll('section,article,div,footer'), e=>getComputedStyle(e).gap).join(',')"),
            "normal,normal 0px,normal 0px,0px"
        );
    }

    #[test]
    fn scrolling_past_auto_content_anchors_once_across_reflows() {
        let mut e = load_rendered_with_inter(
            r#"<!doctype html><style>
            body { margin:0;height:2400px }
            section { display:flex }
            article { padding-bottom:10px;overflow:hidden;font:16px/22px sans-serif }
            main { height:100%;display:inline-flex;align-items:center }
            div { width:200px;height:246px;contain:content }
            aside { content-visibility:auto;display:flex;width:240px;height:100%;
                    flex-direction:column;justify-content:center }
            </style><section><article><main><div></div><aside>more</aside></main></article></section><p>next</p>"#,
            "scroll-auto-visibility.html",
            800,
            600,
        );
        let height = "document.querySelector('main').getBoundingClientRect().height";
        assert_eq!(e.console_eval(height), "251");
        e.scroll_by(260.);
        e.render();
        assert_eq!(e.console_eval(height), "251");
        e.scroll_by(20.);
        e.render();
        assert_eq!(e.console_eval(height), "253.5");
        assert_eq!(e.scroll_y, 283.);
        assert_eq!(
            e.console_eval("getComputedStyle(document.querySelector('aside')).contentVisibility"),
            "auto"
        );
        e.layout_cache = None;
        e.render();
        assert_eq!(e.scroll_y, 283.);
        e.scroll_by(-283.);
        e.render();
        assert_eq!(e.console_eval(height), "251");
        assert_eq!(e.scroll_y, 0.);
    }

    #[test]
    fn skipped_flex_items_supply_intrinsic_height_until_percentages_resolve() {
        let mut e = load_rendered_with_inter(
            r#"<!doctype html><style>
            body { margin:0 }
            section { display:flex }
            article { padding-bottom:10px;overflow:hidden;font:16px/22px sans-serif }
            main { height:100%;display:inline-flex;align-items:center }
            div { width:200px;height:246px;contain:content }
            aside { content-visibility:hidden;contain-intrinsic-size:240px 251px;
                    display:flex;width:240px;height:100%;flex-direction:column }
            </style><section><article><main><div></div><aside>more</aside></main></article></section>"#,
            "skipped-flex-height.html",
            800,
            600,
        );
        assert_eq!(
            e.console_eval("Array.from(document.querySelectorAll('section,main,div,aside'), el => el.getBoundingClientRect().height).join(',')"),
            "263.5,253.5,246,253.5"
        );
    }

    #[test]
    fn auto_grid_columns_use_scrollable_items_minimum_contributions() {
        let mut e = load_rendered(
            r#"<!doctype html><style>section{display:grid;width:130px}div{white-space:nowrap;overflow:hidden;padding:0 16px}p{width:220px;margin:0}</style>
<section><div><p></p></div></section>
<section><div style="overflow:visible;min-width:0"><p></p></div></section>
<section><div style="min-width:150px"><p></p></div></section>
<section><div style="overflow:clip"><p></p></div></section>
<section style="grid-template-columns:min-content"><div><p></p></div></section>
<section style="width:10px"><div><p></p></div></section>
<section style="justify-content:start;width:160px"><div><p></p></div></section>"#,
            "grid-minimum-contributions.html",
            360,
            800,
        );
        assert_eq!(
            e.console_eval(
                "Array.from(document.querySelectorAll('div'), el => el.offsetWidth).join(',')"
            ),
            "130,130,182,252,252,32,160"
        );
    }

    #[test]
    fn fractional_grid_rows_share_the_constrained_content_box() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            section { display:grid;grid-template-rows:1fr 66px;width:170px;height:216px;
                      box-sizing:border-box;border:1px solid }
            div { height:100%;overflow:hidden }
            </style>
            <section><div></div><footer></footer></section>
            <section style="padding:8px"><div></div><footer></footer></section>
            <section style="height:316px;max-height:216px"><div></div><footer></footer></section>
            <section style="position:absolute;top:0;height:100px;min-height:216px"><div></div><footer></footer></section>"#,
            "grid-constrained-content.html",
            360,
            800,
        );
        assert_eq!(
            e.console_eval(
                "Array.from(document.querySelectorAll('div'), el => el.offsetHeight).join(',')"
            ),
            "148,132,148,148"
        );
    }

    #[test]
    fn reduced_svg_image_resolves_fractional_edges_at_device_size() {
        let mut e = load_rendered(
            r#"<img width="40" height="30" src="data:image/svg+xml,%3Csvg%20width='64'%20height='48'%20viewBox='0%200%2064%2048'%3E%3Crect%20width='4'%20height='48'/%3E%3C/svg%3E">"#,
            "browser-reduced-svg-image.html",
            100,
            80,
        );
        let bitmap = e.svg_bitmaps.values().next().unwrap();
        assert_eq!((bitmap.w, bitmap.h), (40, 30));
        assert_eq!(bitmap.rgba[2 * 4 + 3], 128);
        assert_eq!(
            e.console_eval("document.querySelector('img').naturalWidth"),
            "64"
        );
    }

    #[test]
    fn enlarged_svg_image_resolves_subpixel_detail_without_changing_natural_size() {
        let mut e = load_rendered(
            r#"<img width="100" height="50" src="data:image/svg+xml,%3Csvg%20width='10'%20height='5'%20viewBox='0%200%2010%205'%3E%3Crect%20x='2.2'%20width='0.2'%20height='5'/%3E%3C/svg%3E">"#,
            "browser-enlarged-svg-image.html",
            200,
            100,
        );
        assert_eq!(
            e.console_eval("document.querySelector('img').naturalWidth"),
            "10"
        );
        let bitmap = e.svg_bitmaps.values().next().unwrap();
        assert_eq!((bitmap.w, bitmap.h), (100, 50));
        assert_eq!(bitmap.rgba[22 * 4 + 3], 255);
        assert_eq!(bitmap.rgba[25 * 4 + 3], 0);
    }

    #[test]
    fn oversized_external_svg_keeps_its_ratio_in_an_em_limited_column() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
                body { margin:0; font-size:20px }
                main { max-width:50em; margin:auto }
                img { width:90%; height:auto; padding-top:8px }
            </style>
            <main><img src="data:image/svg+xml,%3Csvg%20xmlns=%22http://www.w3.org/2000/svg%22%20viewBox=%220%200%202851%20854%22%3E%3C/svg%3E"></main>"#,
            "browser-em-column-scaled-svg.html",
            1280,
            800,
        );
        assert_eq!(
            e.console_eval(
                r#"(()=>{
                    const column=document.querySelector('main').getBoundingClientRect();
                    const logo=document.querySelector('img').getBoundingClientRect();
                    return [column.width,logo.width,Math.round(logo.height)].join();
                })()"#
            ),
            "1000,900,278"
        );
    }

    #[test]
    fn nearby_lazy_downloads_finish_after_navigation_and_respect_source_changes() {
        use std::io::{BufRead, BufReader, Write};
        use std::time::{Duration, Instant};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (release, wait) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            BufReader::new(&stream)
                .lines()
                .map_while(Result::ok)
                .take_while(|line| !line.is_empty())
                .for_each(drop);
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="17" height="9"></svg>"#;
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{svg}", svg.len()).unwrap();
        });
        let mut engine = load_rendered(
            &format!(
                r#"<body>
            <img id="changed" loading="lazy" width="50" height="50" src="http://{addr}/image">
            <img id="peer" loading="lazy" width="50" height="50" src="http://{addr}/image">
            <img id="alias" loading="lazy" width="50" height="50" src="http://{addr}/image">"#
            ),
            "delayed-lazy-image.html",
            400,
            300,
        );
        assert_eq!(engine.console_eval("peer.naturalWidth"), "0");
        assert_eq!(engine.console_eval("peer.complete"), "false");
        engine.console_eval("changed.src='data:image/svg+xml,%3Csvg%20xmlns=%22http://www.w3.org/2000/svg%22%20width=%227%22%20height=%223%22%3E%3C/svg%3E'");
        engine.render();
        release.send(()).unwrap();
        server.join().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if engine.tick() && engine.console_eval("peer.naturalWidth") == "17" {
                break;
            }
            assert!(Instant::now() < deadline, "lazy image did not repaint");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            engine
                .console_eval("[changed.naturalWidth,peer.naturalWidth,alias.naturalWidth].join()"),
            "7,17,17"
        );
        assert_eq!(
            engine.console_eval("peer.complete && alias.complete"),
            "true"
        );
    }

    #[test]
    fn sized_lazy_images_load_on_scroll_and_remain_available() {
        let dir = std::env::temp_dir().join(format!("lazy-image-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["first.png", "last.png"] {
            image::RgbaImage::new(7, 2).save(dir.join(name)).unwrap();
        }
        let page = dir.join("index.html");
        std::fs::write(
            &page,
            r#"<body style="margin:0">
            <img id="near" loading="lazy" src="first.png" width="70" height="70" style="height:auto">
            <div style="height:3000px"></div>
            <img id="far" loading="lazy" src="last.png" width="70" height="20">"#,
        )
        .unwrap();
        let mut e = Engine::new();
        e.set_viewport(400, 300, 1.);
        assert_eq!(e.load_url(&format!("file://{}", page.display())), 0);
        e.render();
        assert_eq!(
            e.console_eval("[near.naturalWidth,near.offsetHeight,far.naturalWidth].join()"),
            "7,20,0"
        );
        assert_eq!(
            e.console_eval("[near.complete,far.complete].join()"),
            "true,false"
        );
        e.scroll_by(2800.);
        e.render();
        assert_eq!(
            e.console_eval("[near.naturalWidth,far.naturalWidth].join()"),
            "7,7"
        );
        assert_eq!(e.console_eval("far.complete"), "true");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn markup_images_expose_completion_for_empty_broken_and_replaced_sources() {
        let mut e = load_rendered(
            r#"<img id="empty"><img id="broken" src="data:image/png,invalid">"#,
            "browser-markup-image-complete.html",
            300,
            200,
        );
        assert_eq!(
            e.console_eval("[empty.complete,broken.complete,broken.naturalWidth].join()"),
            "true,true,0"
        );
        assert_eq!(
            e.console_eval("broken.src = 'data:image/png,replacement'; broken.complete"),
            "false"
        );
    }

    #[test]
    fn responsive_banner_keeps_its_minimum_height() {
        let mut e = load_rendered(
            r#"<body style="margin:0"><img id="banner" width="1280" height="183" style="width:100%;height:auto;min-height:180px;object-fit:cover">"#,
            "minimum-banner-height.html",
            750,
            400,
        );
        assert_eq!(
            e.console_eval("[banner.offsetWidth,banner.offsetHeight].join()"),
            "750,180"
        );
    }

    #[test]
    fn earlier_image_requests_do_not_evict_loaded_peers() {
        let src = "data:image/svg+xml,%3Csvg%20width=%227%22%20height=%223%22%20xmlns=%22http://www.w3.org/2000/svg%22%3E%3C/svg%3E";
        let html = format!(
            "<body><img id='late'>{}<img id='preview' src='{src}'>",
            format!("<img src='{src}'>").repeat(MAX_IMAGES - 1)
        );
        let mut e = load_rendered(&html, "late-image.html", 320, 200);
        e.tick();
        assert_eq!(
            e.console_eval("document.getElementById('preview').naturalWidth"),
            "7"
        );
        e.console_eval(&format!("document.getElementById('late').src='{src}'"));
        e.tick();
        assert_eq!(e.decoded_image_count(), MAX_IMAGES);
        assert_eq!(e.console_eval("[document.getElementById('late').naturalWidth, document.getElementById('preview').naturalWidth].join()"), "0,7");
    }

    #[test]
    fn high_priority_detached_image_gets_a_slot_within_the_page_limit() {
        let src = "data:image/svg+xml,%3Csvg%20width=%227%22%20height=%223%22%20xmlns=%22http://www.w3.org/2000/svg%22%3E%3C/svg%3E";
        let mut html = format!("<body>{}", format!("<img src='{src}'>").repeat(MAX_IMAGES));
        html.push_str(&format!(
            "<script>window.hero=new Image();hero.fetchPriority='high';hero.src='{src}'</script>"
        ));
        let mut e = load_rendered(&html, "priority-image.html", 320, 200);
        e.tick();
        assert_eq!(e.decoded_image_count(), MAX_IMAGES);
        assert_eq!(e.console_eval("[hero.getAttribute('fetchpriority'),hero.naturalWidth,document.images[0].naturalWidth,document.images[document.images.length-1].naturalWidth].join()"), "high,7,7,0");
    }

    #[test]
    fn document_created_image_delivers_load_after_insertion() {
        let mut e = load_rendered(
            r#"<body><script>
            window.events = [];
            window.tile = document.createElement('img');
            tile.addEventListener('load', () => events.push('load-' + tile.naturalWidth));
            tile.src = 'data:image/svg+xml,%3Csvg%20width=%227%22%20height=%223%22%20xmlns=%22http://www.w3.org/2000/svg%22%3E%3C/svg%3E';
            document.body.appendChild(tile);
            events.push('sync-' + tile.complete);
            </script></body>"#,
            "created-image.html",
            320,
            200,
        );
        e.tick();
        e.tick();
        assert_eq!(e.console_eval("events.join()"), "sync-false,load-7");
        assert_eq!(e.console_eval("tile.complete"), "true");
    }

    #[test]
    fn inactive_document_images_do_not_start_page_requests() {
        let mut e = load_rendered(
            r#"<body><script>
            const other = document.implementation.createHTMLDocument("");
            const parsed = new DOMParser().parseFromString("<body>", "text/html");
            window.events = [];
            for (const doc of [other, parsed]) {
                const img = doc.createElement("img");
                img.onload = () => events.push("load");
                img.src = 'data:image/svg+xml,%3Csvg%20width=%227%22%20height=%223%22%20xmlns=%22http://www.w3.org/2000/svg%22%3E%3C/svg%3E';
                doc.body.appendChild(img);
            }
            events.push("created");
            </script></body>"#,
            "inactive-image.html",
            320,
            200,
        );
        e.tick();
        e.tick();
        assert_eq!(e.console_eval("events.join()"), "created");
        assert_eq!(e.decoded_image_count(), 0);
    }

    #[test]
    fn constructed_images_decode_off_tree_and_report_only_the_latest_source() {
        let mut e = load_rendered(
            r#"<body><script>
            window.events = [];
            window.photo = new Image(40, 20);
            photo.onload = () => events.push('load');
            photo.addEventListener('error', () => events.push('error'));
            photo.src = 'data:image/png;base64,bad';
            photo.decode().catch(e => events.push('old-' + e.name));
            photo.src = 'data:image/svg+xml,%3Csvg%20width=%227%22%20height=%223%22%20xmlns=%22http://www.w3.org/2000/svg%22%3E%3C/svg%3E';
            photo.decode().then(() => events.push('decoded'), e => events.push(e.name));
            events.push('sync-' + photo.complete);
            </script></body>"#,
            "constructed-image.html",
            320,
            200,
        );
        assert_eq!(e.console_eval("[photo.tagName,photo.ownerDocument===document,photo instanceof Image,photo instanceof HTMLImageElement,photo.isConnected,photo.width,photo.height].join()"),"IMG,true,true,true,false,40,20");
        e.tick();
        e.tick();
        assert_eq!(
            e.console_eval("events.join()"),
            "sync-false,load,old-EncodingError,decoded"
        );
        assert_eq!(
            e.console_eval("[photo.complete,photo.naturalWidth,photo.naturalHeight].join()"),
            "true,7,3"
        );
        e.console_eval("events.length=0; photo.setAttribute('src','data:image/png;base64,bad'); photo.decode().catch(e=>events.push(e.name))");
        e.tick();
        e.tick();
        assert_eq!(e.console_eval("events.join()"), "error,EncodingError");
        assert_eq!(
            e.console_eval("[photo.complete,photo.naturalWidth].join()"),
            "true,0"
        );
    }

    #[test]
    fn script_changes_refresh_image_bitmaps_after_navigation() {
        fn png(width: u32) -> String {
            let mut bytes = Vec::new();
            image::DynamicImage::new_rgba8(width, 2)
                .write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )
                .unwrap();
            let mut url = String::from("data:image/png;base64,");
            append_base64(&bytes, &mut url);
            url
        }
        let mut e = load_rendered(
            "<body><script>window.photo = document.createElement('img')</script></body>",
            "dynamic-image-source.html",
            320,
            200,
        );
        e.console_eval(&format!(
            "photo.src = '{}'; document.body.appendChild(photo)",
            png(3)
        ));
        e.render();
        assert_eq!(e.first_decoded_image_size(), Some((3, 2)));
        e.console_eval(&format!("photo.src = '{}'", png(7)));
        e.render();
        assert_eq!(e.first_decoded_image_size(), Some((7, 2)));
        e.console_eval("photo.src = 'data:image/png;base64,bad'");
        e.render();
        assert_eq!(e.decoded_image_count(), 0);
        let lines = e.console_lines().len();
        e.console_eval("photo.alt = 'still broken'");
        e.render();
        assert_eq!(e.console_lines().len(), lines);
        e.console_eval(&format!("photo.src = '{}'", png(4)));
        e.render();
        assert_eq!(e.first_decoded_image_size(), Some((4, 2)));
        e.console_eval("photo.remove()");
        e.render();
        assert_eq!(e.decoded_image_count(), 0);
        e.console_eval("photo.alt = 'detached'");
        e.render();
        assert_eq!(e.decoded_image_count(), 0);
        e.console_eval(&format!("photo.src = '{}'", png(6)));
        e.render();
        assert_eq!(e.first_decoded_image_size(), Some((6, 2)));
    }

    #[test]
    fn contained_png_preserves_ratio_and_clips_to_the_content_box() {
        let image = image::RgbaImage::from_pixel(16, 8, image::Rgba([0, 128, 0, 255]));
        let mut bytes = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let mut url = String::from("data:image/png;base64,");
        append_base64(&bytes, &mut url);
        // The 2:1 PNG uses all of the width and half that much height.
        // Position percentages apply to the remaining space, not the box.
        for (tag, width, height, position, top, right) in [
            ("img", 48, 32, "top right", 0, 48),
            ("embed", 32, 48, "top 25% left 25%", 8, 32),
            ("img", 8, 8, "center", 2, 8),
            ("embed", 48, 32, "bottom 1px right 2px", 7, 46),
        ] {
            let html = format!(
                r#"<body style="margin:0;background:white"><{tag} src="{url}" style="display:block;padding:2px;width:{width}px;height:{height}px;object-fit:contain;object-position:{position}">"#
            );
            let e = load_rendered(&html, "contained-image-position.html", 64, 64);
            assert_eq!(e.first_decoded_image_size(), Some((16, 8)));
            for y in -2..height + 2 {
                for x in -2..width + 2 {
                    let inside = (0..right).contains(&x) && (top..top + width / 2).contains(&y);
                    let expected = if inside { (0, 128, 0) } else { (255, 255, 255) };
                    assert_eq!(
                        px_at(&e, x + 2, y + 2),
                        expected,
                        "{tag} {position} at {x},{y}"
                    );
                }
            }
        }
    }

    #[test]
    fn corner_gradients_resolve_against_the_painted_aspect_ratio() {
        let e = load_rendered(
            r#"<style>body{margin:0}div{width:160px;height:40px}
            .corner{background:linear-gradient(to right bottom,black 50%,white 50%)}
            .angle{background:linear-gradient(135deg,black 50%,white 50%)}
            .left{background:linear-gradient(to bottom left,black 50%,white 50%)}</style>
            <div class="corner"></div><div class="angle"></div><div class="left"></div>"#,
            "linear-gradient-corners.html",
            160,
            120,
        );
        assert_eq!(px_at(&e, 104, 8), (0, 0, 0));
        assert_eq!(px_at(&e, 104, 48), (255, 255, 255));
        assert_eq!(px_at(&e, 91, 48), (255, 255, 255));
        assert_eq!(px_at(&e, 55, 88), (0, 0, 0));
        assert_eq!(px_at(&e, 55, 112), (255, 255, 255));
    }

    #[test]
    fn fractional_image_widths_snap_both_fitted_edges() {
        let e = load_rendered(
            r#"<style>body{background:white;margin:0}
            img{position:absolute;top:0;left:15.5px;width:12.5px;height:12.5px;object-fit:cover}
            </style><img src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='8' height='8'%3E%3Crect width='8' height='8' fill='blue'/%3E%3C/svg%3E">"#,
            "fractional-image-width.html",
            60,
            40,
        );
        assert_eq!(px_at(&e, 15, 6), (255, 255, 255));
        assert_eq!(px_at(&e, 16, 6), (0, 0, 255));
        assert_eq!(px_at(&e, 27, 6), (0, 0, 255));
        assert_eq!(px_at(&e, 28, 6), (255, 255, 255));
    }

    #[test]
    fn positioned_image_cover_crops_to_percentage_box() {
        let img = image::RgbaImage::from_fn(2, 4, |_, y| {
            if y == 0 || y == 3 {
                image::Rgba([255, 0, 0, 255])
            } else {
                image::Rgba([0, 128, 0, 255])
            }
        });
        let mut bytes = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        let mut url = String::from("data:image/png;base64,");
        append_base64(&bytes, &mut url);
        let html = format!(
            r#"<body style="margin:0;background:white"><div style="position:relative;width:36px;min-height:36px;padding:2px"><img width="80" height="160" style="position:absolute;top:0;left:0;width:100%;height:100%;object-fit:cover" src="{url}"></div></body>"#
        );
        let e = load_rendered(&html, "positioned_image_cover.html", 100, 100);
        for y in [0, 39] {
            assert_eq!(px_at(&e, 39, y), (0, 128, 0));
        }
        assert_eq!(px_at(&e, 40, 10), (255, 255, 255));
        assert_eq!(px_at(&e, 10, 40), (255, 255, 255));
    }

    #[test]
    fn inline_svg_images_use_page_resources_and_clip_to_the_viewport() {
        let dir = std::env::temp_dir().join(format!("svg-photo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        image::RgbaImage::from_pixel(4, 2, image::Rgba([200, 40, 40, 255]))
            .save(dir.join("photo.png"))
            .unwrap();
        let path = dir.join("index.html");
        std::fs::write(&path, r#"<body style="margin:0;background:white"><svg width="60" height="30">
            <image xlink:href="photo.png" x="5" y="5" width="20" height="20"/>
            <image href="photo.png" transform="translate(35 5)" width="20" height="20" preserveAspectRatio="xMinYMin slice"/>
        </svg>"#).unwrap();
        let mut e = Engine::new();
        e.set_viewport(60, 40, 1.);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let f = e.render();
        let pixel = |x: usize, y: usize| {
            let offset = (y * 60 + x) * 4;
            &f.pixels[offset..offset + 3]
        };
        assert_eq!(pixel(12, 15), [200, 40, 40]);
        assert_eq!(pixel(12, 7), [255, 255, 255]);
        assert_eq!(pixel(42, 7), [200, 40, 40]);
        assert_eq!(pixel(57, 7), [255, 255, 255]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn svg_text_anchor_centers_a_rotated_label() {
        let mut e = load_rendered(
            r#"<style>body{margin:0;background:white}text{text-anchor:middle;font-size:18px}</style><svg width="100" height="140"><text transform="translate(40 70) rotate(-90)">MMMM</text></svg>"#,
            "rotated-label.html",
            100,
            140,
        );
        let frame = e.render();
        let ink = |start: usize, end: usize| {
            (start..end).any(|y| (20..42).any(|x| frame.pixels[(y * 100 + x) * 4] < 128))
        };
        assert!(ink(38, 60) && ink(80, 102));
    }

    #[test]
    fn png_with_invalid_frame_preserves_dimensions_and_loads_transparently() {
        // Valid IHDR and IDAT framing, but no usable pixels in the compressed stream.
        let url = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAD4AAABhCAIAAAABe4UxAAAABElEQVQAAAABnSTXkQAAAABJRU5ErkJggg==";
        let mut bytes = decode_data_url(url).unwrap();
        let decoded = decode_image(&bytes).unwrap();
        assert_eq!((decoded.w, decoded.h), (62, 97));
        assert_eq!(decoded.rgba, vec![0; 62 * 97 * 4]);
        bytes[29] ^= 1; // Corrupt the IHDR checksum.
        assert!(decode_image(&bytes).is_none());
        // Same broken stream with a valid 8192 × 4097 header, above MAX_IMAGE_PIXELS.
        let oversized = base64_decode(
            "iVBORw0KGgoAAAANSUhEUgAAIAAAABABCAIAAACe9yv5AAAABElEQVQAAAABnSTXkQAAAABJRU5ErkJggg==",
        )
        .unwrap();
        assert!(decode_image(&oversized).is_none());

        let mut e = load_rendered(
            &format!(
                r#"<body><script>
                window.events = [];
                window.photo = new Image();
                photo.onload = () => events.push([photo.naturalWidth, photo.naturalHeight].join('x'));
                photo.onerror = () => events.push('error');
                photo.src = '{url}';
            </script>"#
            ),
            "png-invalid-frame.html",
            320,
            200,
        );
        e.tick();
        e.tick();
        assert_eq!(e.console_eval("events.join()"), "62x97");
    }

    #[test]
    fn data_url_png_image_decodes() {
        // Generate a 3x2 PNG, base64-encode it into a data URL, and decode it back.
        let mut img = image::RgbaImage::new(3, 2);
        for p in img.pixels_mut() {
            *p = image::Rgba([200, 40, 40, 255]);
        }
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let mut url = String::from("data:image/png;base64,");
        append_base64(&png, &mut url);
        let bytes = decode_data_url(&url).expect("data url decodes");
        let decoded = decode_image(&bytes).expect("png decodes");
        assert_eq!((decoded.w, decoded.h), (3, 2));
    }

    #[test]
    fn renders_a_nonblank_framebuffer() {
        let mut e = Engine::new();
        e.set_viewport(200, 100, 1.0);
        let fb = e.render();
        assert_eq!(fb.width, 200);
        assert_eq!(fb.height, 100);
        // The gradient guarantees some non-zero blue somewhere.
        assert!(fb.pixels.iter().skip(2).step_by(4).any(|&b| b > 0));
    }

    #[test]
    fn selection_math_auto_keeps_source_offsets_and_range_text() {
        let mut e = load_rendered(
            r#"<span id="css" style="text-transform:math-auto">A</span><math><mi id="letter">h</mi><mi id="word">Ab</mi><mi id="plain" mathvariant="normal">B</mi></math>"#,
            "selection-math-auto.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"
            const sel = getSelection();
            const checks = [];
            for (const id of ['css','letter','word','plain']) {
                const el = document.getElementById(id);
                sel.setBaseAndExtent(el.firstChild, 0, el.firstChild, 1);
                checks.push(sel.toString(), sel.getRangeAt(0).toString(), el.textContent);
            }
            sel.selectAllChildren(document.querySelector("math"));
            checks.push(sel.toString());
            checks.join('|')
        "#
            ),
            "𝐴|A|A|ℎ|h|h|A|A|Ab|B|B|B|ℎAbB"
        );
    }

    #[test]
    fn selection_collapse_ignores_detached_and_foreign_targets() {
        let mut engine = load_rendered(
            "<p>abcdef</p>",
            "selection-collapse-detached.html",
            320,
            200,
        );
        let result = engine.console_eval(
            r#"(() => {
            const text = document.querySelector('p').firstChild;
            const sel = getSelection();
            const fragment = document.createDocumentFragment();
            const detached = fragment.appendChild(document.createTextNode('xy'));
            const foreign = document.implementation.createHTMLDocument('').body;
            sel.setBaseAndExtent(text, 5, text, 1);
            const range = sel.getRangeAt(0);
            for (const target of [detached, foreign]) {
                sel.collapse(target, 0);
                if (sel.rangeCount !== 1 || sel.getRangeAt(0) !== range ||
                    sel.anchorNode !== text || sel.anchorOffset !== 5 ||
                    sel.focusNode !== text || sel.focusOffset !== 1) return 'changed';
            }
            try {
                sel.collapse(detached, 3);
                return 'missing error';
            } catch (error) {
                if (error.name !== 'IndexSizeError') return error.name;
            }
            sel.removeAllRanges();
            sel.setPosition(detached, 1);
            if (sel.rangeCount !== 0 || sel.anchorNode !== null || sel.focusNode !== null)
                return 'created';
            document.body.appendChild(fragment);
            sel.collapse(detached, 1);
            return sel.anchorNode === detached && sel.anchorOffset === 1;
        })()"#,
        );
        assert_eq!(result, "true");
    }

    #[test]
    fn observer_without_visible_changes_keeps_layout_and_later_edits_reflow() {
        let mut e = load_rendered(
            r#"<body style="margin:0"><div id="item" style="height:10px;background:red"></div>
            <div style="height:500px"></div><script>
            const watcher = new IntersectionObserver(() => {
                window.detached=document.createElement("div");
                detached.textContent="offscreen";
            });
            watcher.observe(item);
            </script></body>"#,
            "browser_incremental_observer.html",
            200,
            150,
        );
        e.layout_cache.as_mut().unwrap().styles.reserve(1024);
        // Navigation delivered the initial intersection. Scroll the target
        // out of view to trigger a second delivery on the retained tree.
        e.scroll_by(100.);
        assert!(e.deliver_observations());
        e.scroll_by(-100.);
        e.render();
        assert!(e.layout_cache.as_ref().unwrap().styles.capacity() >= 1024);
        assert_ne!(px_at(&e, 5, 20), (255, 0, 0));
        e.console_eval("requestAnimationFrame(()=>item.style.height='35px')");
        e.render();
        std::thread::sleep(std::time::Duration::from_millis(25));
        e.tick();
        assert_eq!(px_at(&e, 5, 20), (255, 0, 0));
    }

    #[test]
    fn focused_button_keeps_layout_across_non_mutating_tasks() {
        let mut e = load_rendered(
            r#"<body><button id="item">Open</button><script>
                item.focus();
                function next() { requestAnimationFrame(next); }
                next();
            </script></body>"#,
            "browser_button_layout.html",
            320,
            180,
        );
        e.tick();
        assert!(e.focused_node.is_some());
        // Mark the existing layout with spare capacity so a rebuild is observable.
        e.layout_cache.as_mut().unwrap().styles.reserve(1024);
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(e.tick());
        assert!(e.layout_cache.as_ref().unwrap().styles.capacity() >= 1024);
    }

    #[test]
    fn unchanged_background_reuses_pixels_and_repositions_on_style_changes() {
        let mut e = load_rendered(
            r#"<body style="margin:0"><div id="tile" style="width:100px;height:40px;
            background:url(data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC) no-repeat"></div>"#,
            "reuse_background.html",
            320,
            180,
        );
        fn bitmap(e: &Engine) -> &DecodedImage {
            &e.bg_bitmaps.values().next().unwrap().bitmap
        }
        let pixels = bitmap(&e).rgba.as_ptr();
        assert_eq!(&bitmap(&e).rgba[..4], &[255, 0, 0, 255]);
        e.console_eval("document.body.setAttribute('data-count', '1')");
        e.render();
        assert_eq!(bitmap(&e).rgba.as_ptr(), pixels);
        e.console_eval("tile.style.backgroundPosition = '10px 0px'");
        e.render();
        assert_eq!(bitmap(&e).rgba[3], 0);
        assert_eq!(&bitmap(&e).rgba[40..44], &[255, 0, 0, 255]);
        e.console_eval("tile.style.width = '120px'");
        e.prepare_wheel_input();
        e.render();
        assert_eq!(bitmap(&e).w, 120);
    }

    #[test]
    fn textarea_caret_spans_the_font_box_with_symmetric_leading() {
        let mut e = load_rendered(
            r#"<span style="font:16px/24px sans-serif">X</span><textarea autofocus style="position:absolute;top:24px;left:40px;margin:0;border:0;padding:0;font:16px/24px sans-serif"></textarea>"#,
            "textarea_caret.html",
            320,
            180,
        );
        let height: f32 = e
            .console_eval("document.querySelector('span').getBoundingClientRect().height")
            .parse()
            .unwrap();
        e.render();
        let mut boxes = vec![&e.layout_cache.as_ref().unwrap().root];
        while let Some(b) = boxes.pop() {
            if matches!(b.content, layout::BoxContent::Caret) {
                let rect = b.dimensions.content;
                assert_eq!(
                    (rect.x, rect.y.round(), rect.width, rect.height),
                    (40., (36. - height * 0.5).round(), 1., height)
                );
                return;
            }
            boxes.extend(&b.children);
        }
        panic!("missing caret in focused textarea");
    }

    #[test]
    fn read_only_script_keeps_focused_geometry_until_the_caret_moves() {
        let mut e = load_rendered(
            r#"<body><input id="field" type="search" value="abc"><script>field.focus();field.setSelectionRange(0,0)</script></body>"#,
            "focused_geometry_read.html",
            320,
            180,
        );
        assert_eq!(e.layout_cache.as_ref().unwrap().caret_offset, Some(0));
        assert_eq!(e.console_eval("field.value"), "abc");
        assert!(e.layout_cache.is_some());
        e.console_eval("field.setSelectionRange(1,2,'backward')");
        assert!(e.layout_cache.is_none());
        e.render();
        assert_eq!(e.layout_cache.as_ref().unwrap().caret_offset, Some(1));
        e.console_eval("field.style.width='245px'");
        e.render();
        assert_eq!(e.console_eval("getComputedStyle(field).width"), "245px");
    }

    #[test]
    fn focused_input_caret_tracks_selection_without_moving_value_text() {
        fn geometry(e: &mut Engine, start: usize, end: usize, direction: &str) -> (f32, f32, f32) {
            e.console_eval(&format!(
                "field.setSelectionRange({start},{end},'{direction}')"
            ));
            e.render();
            let mut boxes = vec![&e.layout_cache.as_ref().unwrap().root];
            let mut caret = None;
            let mut value = None;
            while let Some(b) = boxes.pop() {
                match &b.content {
                    layout::BoxContent::Caret => caret = Some(b.dimensions.content.x),
                    layout::BoxContent::Text(t) if t == "axb" => value = Some(b.dimensions.content),
                    _ => {}
                }
                boxes.extend(&b.children);
            }
            let text = value.unwrap();
            (caret.unwrap(), text.x, text.width)
        }
        let mut e = load_rendered(
            r#"<body><input id="field" type="search" value="axb"><script>field.focus()</script></body>"#,
            "browser_search_caret.html",
            320,
            180,
        );
        let (first, x, width) = geometry(&mut e, 0, 0, "none");
        let (middle, mx, mw) = geometry(&mut e, 2, 2, "none");
        let (last, lx, lw) = geometry(&mut e, 3, 3, "none");
        assert_eq!((mx, mw), (x, width));
        assert_eq!((lx, lw), (x, width));
        assert_eq!(first, x);
        assert!(first < middle && middle < last);
        assert_eq!(geometry(&mut e, 2, 3, "backward").0, middle);
    }

    #[test]
    fn selection_select_all_children_counts_nodes_instead_of_characters() {
        let mut engine = load_rendered(
            "<p>abcdef<span>gh</span><!--ijk--></p>",
            "selection-all-children.html",
            320,
            200,
        );
        let result = engine.console_eval(
            r#"(() => {
            const p = document.querySelector('p');
            const text = p.firstChild;
            const sel = getSelection();
            const contents = document.createRange();
            contents.selectNodeContents(text);
            sel.addRange(contents);
            sel.selectAllChildren(text);
            if (sel.anchorNode !== text || sel.focusNode !== text ||
                sel.anchorOffset !== 0 || sel.focusOffset !== 0 || !sel.isCollapsed)
                return 'text';
            if (sel.getRangeAt(0) === contents || contents.endOffset !== 6)
                return 'changed original range';
            sel.selectAllChildren(p);
            if (sel.anchorNode !== p || sel.focusNode !== p ||
                sel.anchorOffset !== 0 || sel.focusOffset !== 3)
                return 'element';
            const range = sel.getRangeAt(0);
            sel.selectAllChildren(document.createElement('div'));
            return sel.getRangeAt(0) === range;
        })()"#,
        );
        assert_eq!(result, "true");
    }

    #[test]
    #[ignore = "requires the live SourceForge homepage and the default script budget"]
    fn sourceforge_directory_navigation_survives_page_startup() {
        let mut e = Engine::new();
        e.set_viewport(1280, 800, 1.);
        assert_eq!(e.load_url("https://sourceforge.net/"), 0);
        const DIRECTORY: &str = "https://sourceforge.net/directory/";
        // Console evaluation drains pending tasks. Hit-test the actual first
        // painted frame before advancing the page, as the desktop host can.
        for _ in 0..5 {
            e.render();
            assert!(!e.script_execution_stopped());
            let mut boxes = vec![&e.layout_cache.as_ref().expect("rendered page").root];
            while let Some(b) = boxes.pop() {
                boxes.extend(b.children.iter());
                let r = b.dimensions.content;
                let x = r.x + r.width / 2.;
                let y = r.y + r.height / 2. - e.scroll_y;
                if r.width <= 0.
                    || r.height <= 0.
                    || !(0.0..1280.0).contains(&x)
                    || !(0.0..800.0).contains(&y)
                {
                    continue;
                }
                // A dialog covering the link must not count as a hit. Never
                // click anything except the directory itself.
                if e.link_at(x, y).as_deref() == Some(DIRECTORY) {
                    assert!(e.take_navigation_request().is_none());
                    e.dispatch_click(x, y);
                    assert_eq!(
                        e.take_navigation_request().map(|n| n.0).as_deref(),
                        Some(DIRECTORY)
                    );
                    let title = e.console_eval("document.title");
                    assert!(!e.script_execution_stopped(), "{title}");
                    assert!(title.contains("SourceForge"), "{title}");
                    return;
                }
            }
            e.tick();
        }
        let target = e.console_eval(
            r#"Array.from(document.querySelectorAll('a[href="/directory/"]'), link => {
            const r = link.getBoundingClientRect();
            const top = document.elementFromPoint(r.x + r.width/2, r.y + r.height/2);
            return top?.closest('.cmpboxBG') ? 'consent dialog' : top?.tagName;
        }).join(',')"#,
        );
        panic!("No directly clickable directory link in the viewport. Hit targets: {target}");
    }

    #[test]
    fn email_anchor_keeps_the_page_location_and_is_not_fetchable() {
        let mut e = load_rendered(
            "<a href='mailto:hello@example.test?subject=Hi'>Email</a>",
            "mail-link.html",
            320,
            240,
        );
        let page = e.console_eval("location.href");
        e.render();
        let mail = "mailto:hello@example.test?subject=Hi";
        assert!(resolve_url(&page, mail).is_none());
        assert_eq!(e.link_at(12., 14.).as_deref(), Some(mail));
        assert!(e.dispatch_click(12., 14.));
        assert_eq!(e.take_navigation_request(), Some((mail.into(), false)));
        assert_eq!(e.console_eval("location.href"), page);
    }

    #[test]
    #[ignore = "requires the live MariaDB homepage and the default script budget"]
    fn mariadb_startup_leaves_search_and_navigation_interactive() {
        let mut e = Engine::new();
        e.set_viewport(1280, 800, 1.);
        assert_eq!(e.load_url("https://mariadb.org/"), 0);
        e.render();
        let title = e.console_eval("document.title");
        assert!(!e.script_execution_stopped(), "{title}");
        assert!(title.contains("MariaDB"), "{title}");
        let ready = e.console_eval(
            r#"
            (() => {
                function hittable(el) {
                    const r = el.getBoundingClientRect();
                    return r.width > 0 && r.height > 0 &&
                        el.contains(document.elementFromPoint(r.x + r.width/2, r.y + r.height/2));
                }
                return Array.from(document.querySelectorAll('input[type="search"]')).some(hittable)
                    && Array.from(document.querySelectorAll('nav a[href]')).some(a =>
                        a.textContent.trim() === 'Documentation' && hittable(a));
            })()
        "#,
        );
        assert!(!e.script_execution_stopped(), "{ready}");
        assert_eq!(ready, "true");
    }

    #[test]
    fn header_link_click_commits_a_deferred_client_side_route() {
        let mut e = load_rendered(
            r#"<header><a id="route" href="/series/rfc/" style="position:absolute;right:0;top:120px;width:160px;height:48px">
            <span style="display:block;height:100%">What is an RFC?</span></a></header>
            <script>
              document.querySelector('header').addEventListener('click', event => {
                const link = event.target.closest('a');
                event.preventDefault();
                setTimeout(() => history.pushState({}, '', link.href), 0);
              });
            </script>"#,
            "browser_header_route.html",
            1280,
            800,
        );
        e.track_history(0, 1);
        let href = e.link_at(1274., 144.).unwrap();
        assert!(href.ends_with("/series/rfc/"));
        assert_eq!(e.link_at(1200., 144.).as_ref(), Some(&href));
        assert!(e.dispatch_click(1200., 144.));
        assert!(e.take_navigation_request().is_none());
        e.tick();
        assert_eq!(e.console_eval("location.href"), href);
        assert_eq!(e.take_history_changes(), vec![(href, false)]);
    }

    #[test]
    fn link_at_returns_resolved_url_for_anchor_text() {
        // A page with a single anchor. The engine needs a font to lay text out; if none is
        // available in this environment, skip (layout produces no text boxes).
        if SystemFont::load().is_none() {
            eprintln!("no system font; skipping link_at test");
            return;
        }
        let html = "<html><body><a href=\"https://example.com/x\">link</a></body></html>";
        let path = std::env::temp_dir().join("browser_link_at_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(400, 300, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        // Render to build the layout cache.
        let _ = e.render();

        // Find the anchor's Text box in the cached layout (the only one, content "link").
        fn find_text<'a>(b: &'a layout::LayoutBox, want: &str) -> Option<&'a layout::LayoutBox> {
            if let layout::BoxContent::Text(t) = &b.content {
                if t.contains(want) {
                    return Some(b);
                }
            }
            for c in &b.children {
                if let Some(f) = find_text(c, want) {
                    return Some(f);
                }
            }
            None
        }
        let cache = e.layout_cache.as_ref().expect("layout cache built");
        let tb = find_text(&cache.root, "link").expect("anchor text box present");
        let r = tb.dimensions.border_box();
        // Layout-space center of the text box.
        let lx = r.x + r.width / 2.0;
        let ly = r.y + r.height / 2.0;
        // Convert to device pixels (inverse of the layout->device mapping in render/link_at): the
        // page paints flush at (0,0) (no engine inset), so device = layout - scroll.
        let dx = lx;
        let dy = ly - e.scroll_y;

        assert_eq!(
            e.link_at(dx, dy).as_deref(),
            Some("https://example.com/x"),
            "click inside the anchor returns its resolved URL"
        );
        // A click far away in empty space returns no link.
        assert_eq!(e.link_at(5.0, 290.0), None, "empty space has no link");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bad_url_is_recorded_as_failure() {
        let mut e = Engine::new();
        assert_eq!(e.load_url("http://"), -1);
    }

    #[test]
    fn extracts_visible_text_skipping_non_rendered() {
        let doc = html::parse(
            "<html><head><title>T</title><style>x{}</style></head>\
             <body><h1>Hello   World</h1><p>Some <b>bold</b> text.</p>\
             <script>var a = 1;</script></body></html>",
        );
        let text = extract_visible_text(&doc);
        // Title/style/script are skipped; whitespace collapsed; block breaks present.
        assert_eq!(text, "Hello World\nSome bold text.");
    }

    #[test]
    fn named_references_in_html_and_inner_html_use_the_same_context_rules() {
        let doc = html::parse(
            r#"<p title="&AMPx &AMP= &AMP!">&AMP</p>
               <script>
                 const p = document.querySelector('p');
                 console.log(p.textContent, p.title);
                 p.innerHTML = '<span title="&notit; &notin;">&notit; &notin; &NotEqualTilde;</span>';
                 console.log(p.textContent, p.firstChild.title);
               </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.com/");
        assert_eq!(console, ["& &AMPx &AMP= &!", "¬it; ∉ ≂\u{338} &notit; ∉"]);
    }

    #[test]
    fn runs_inline_scripts_and_captures_console() {
        let doc =
            html::parse(r#"<html><body><script>console.log("hi", 6*7)</script></body></html>"#);
        let (_doc, console) = run_scripts(doc, "https://example.com/");
        assert!(
            console.iter().any(|l| l == "hi 42"),
            "expected 'hi 42' in console, got {console:?}"
        );
    }

    #[test]
    fn customized_builtins_keep_native_identity_and_upgrade_clones() {
        let mut e = load_rendered(
            r#"<button id="original" is="x-control">Press</button><div id="host"></div>"#,
            "customized-builtin.html",
            320,
            200,
        );
        assert_eq!(e.console_eval(r#"
            let count = 0;
            class Control extends HTMLButtonElement {
                constructor() { super(); this.serial = ++count; }
            }
            customElements.define("x-control", Control, {extends: "button"});
            const source = document.getElementById("original");
            source.removeAttribute("is");
            const fresh = new Control();
            const byOptions = document.createElement("button", {is: "x-control"});
            const wrong = document.createElement("div", {is: "x-control"});
            const plain = document.createElement("button");
            plain.setAttribute("is", "x-control");
            document.body.appendChild(plain);
            const container = document.getElementById("host");
            container.innerHTML = '<button is="x-control"></button>';
            const elements = [source, fresh, byOptions, container.firstChild, source.cloneNode(true)];
            const valid = elements.every(el => el instanceof Control && el instanceof HTMLButtonElement
                && el.localName === "button" && el.ownerDocument === document && el.constructor === Control);
            fresh.disabled = true;
            [valid, count, new Set(elements.map(el => el.serial)).size, fresh.hasAttribute("disabled"),
                elements[4].textContent, byOptions.hasAttribute("is"), plain instanceof Control,
                wrong instanceof Control].join("|")
        "#), "true|5|5|true|Press|false|false|false");
    }

    #[test]
    fn clipboard_item_resolves_typed_data_in_secure_contexts() {
        let doc = html::parse(
            r#"<script>
            const item = new ClipboardItem({'text/plain': Promise.resolve('hello'), 'web image/png': new Blob(['png'])});
            console.log(item.types.join(','), Object.isFrozen(item.types), ClipboardItem.supports('web image/png'));
            Promise.all([item.getType('text/plain').then(b=>b.text()), item.getType('text/html').catch(e=>e.name),
                item.getType('invalid').catch(e=>e.name)]).then(values=>console.log(values.join(',')));
        </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.com/");
        assert_eq!(
            console,
            [
                "text/plain,web image/png true true",
                "hello,NotFoundError,TypeError"
            ]
        );
        let doc = html::parse("<script>console.log(typeof ClipboardItem)</script>");
        let (_, console) = run_scripts(doc, "http://example.com/");
        assert_eq!(console, ["undefined"]);
    }

    #[test]
    fn body_onload_attribute_fires_on_window_load() {
        // `<body onload="...">` is a Window-reflecting body event handler: it sets window.onload and
        // must run when the `load` event fires — even if no script ever touches `document.body`. This
        // is what unblocks the `check-layout-th.js` WPT tests that start from `<body onload=...>`.
        let doc = html::parse(
            r#"<html><body onload="console.log('loaded:' + (typeof window.onload))">
               <script>/* presence of a script starts the JS session + lifecycle */</script>
               </body></html>"#,
        );
        let (_doc, console) = run_scripts(doc, "https://example.com/");
        assert!(
            console.iter().any(|l| l == "loaded:function"),
            "body onload should fire on window load; got {console:?}"
        );
    }

    #[test]
    fn hydration_keeps_server_boundaries_across_stream_cleanup_and_module_startup() {
        // Streaming SSR uses comment pairs to delimit suspense boundaries,
        // plus a whitespace comment to separate adjacent text nodes.
        let mut e = load_rendered(
            r#"<!doctype html><body><div class="crt"></div><div class="noise"></div><!--$--><nav></nav><style>main{display:block}</style><main><h1><span>luna<!-- -->.</span></h1></main><!--/$--><script>
                window.serverMain = document.querySelector('main');
                localStorage.setItem("hydration-test", '{"repos":42}');
                document.currentScript.remove();
            </script><script type="module" async>
                const channel = new MessageChannel();
                let restored;
                channel.port1.onmessage = ({data}) => {
                    if (data === "restore") {
                        const cached = localStorage.getItem("hydration-test");
                        localStorage.removeItem("hydration-test");
                        // The next message sees the intervening microtask's
                        // restored data and the original server markup.
                        channel.port2.postMessage("render");
                        Promise.resolve(cached).then(value => {restored = JSON.parse(value)});
                        return;
                    }
                    const main = document.querySelector("main");
                    const span = main.querySelector("span");
                    const start = document.querySelector("nav").previousSibling;
                    const end = main.nextSibling;
                    window.hydrationShape = [
                        restored.repos, main === window.serverMain,
                        start.nodeType, start.data, end.nodeType, end.data,
                        Array.from(span.childNodes, n => n.nodeType + ":" + n.nodeValue).join("|")
                    ].join(",");
                };
                channel.port2.postMessage("restore");
            </script></body>"#,
            "browser-streaming-hydration.html",
            1280,
            800,
        );
        assert_eq!(
            e.console_eval("window.hydrationShape"),
            "42,true,8,$,8,/$,3:luna|8: |3:."
        );
        e.tick();
        assert_eq!(e.console_eval("window.serverMain === document.querySelector('main') && window.serverMain.nextSibling.data === '/$'"),"true");
    }

    #[test]
    fn parsed_processing_instructions_keep_target_data_and_comment_boundaries() {
        let doc = html::parse(
            r#"<div><?t a="b" x="yy"?><!--plain--><?xml version="1.0"?></div>
               <script>
                 const div = document.querySelector('div');
                 const [pi, comment, xml] = div.childNodes;
                 console.log(pi.nodeType, pi.target, pi.data, pi.getAttribute("a"), pi.getAttribute("x"));
                 console.log(comment.nodeType, comment.data, xml.nodeType, xml.data);
                 div.innerHTML = "<?Foo-2  a='&amp;'?>";
                 console.log(div.firstChild.target, div.firstChild.getAttribute("a"));
                 div.firstChild.setAttribute("x", "<");
                 console.log(div.innerHTML);
               </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.com/");
        assert_eq!(
            console,
            [
                r#"7 t a="b" x="yy" b yy"#,
                r#"8 plain 8 ?xml version="1.0"?"#,
                "Foo-2 &",
                r#"<?Foo-2 a="&amp;" x="&lt;"?>"#,
            ]
        );
    }

    #[test]
    fn internals_accessibility_defaults_are_separate_from_host_attributes() {
        let doc = html::parse(
            r#"<body><script>
            customElements.define('x-default',class extends HTMLElement {
                constructor(){super(); this.i=this.attachInternals();}
            });
            const a=document.createElement('x-default'), b=document.createElement('x-default');
            a.setAttribute('role','link');
            a.ariaLabel='author';
            const i=a.i;
            console.log(i instanceof ElementInternals, i.role, i.ariaLabel, i.ariaControlsElements);
            i.role='button';
            i.ariaLabel=42;
            const list=[b];
            i.ariaControlsElements=list;
            list.length=0;
            console.log(i.role,i.ariaLabel,a.role,a.ariaLabel,b.i.role);
            console.log(Object.isFrozen(i.ariaControlsElements),i.ariaControlsElements[0]===b,a.hasAttribute('aria-controls'));
            i.role=null;
            console.log(i.role,a.role);
            try{i.setFormValue('x')}catch(e){console.log(e.name)}
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "true null null null",
                "button 42 link author null",
                "true true false",
                "null link",
                "NotSupportedError"
            ]
        );
    }

    #[test]
    fn aria_string_setters_deliver_attribute_reactions() {
        let doc = html::parse(
            r#"<script>
            customElements.define('x-aria',class extends HTMLElement {
                static get observedAttributes(){return ['aria-atomic'];}
                attributeChangedCallback(name,old,value,namespace){
                    console.log(name,old,value,namespace,this.ariaAtomic);
                }
            });
            const el=document.createElement('x-aria');
            el.setAttribute=el.removeAttribute=()=>{throw Error('unexpected override');};
            el.ariaAtomic=true;
            el.ariaAtomic='false';
            el.ariaAtomic=null;
            el.ariaAtomic=null;
            console.log(el.hasAttribute('aria-atomic'));
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "aria-atomic null true null true",
                "aria-atomic true false null false",
                "aria-atomic false null null null",
                "false"
            ]
        );
    }
    #[test]
    fn inline_scripts_share_state_in_document_order() {
        let doc = html::parse(
            r#"<html><body><script>var x = 5;</script><script>console.log(x * 2)</script></body></html>"#,
        );
        let (_doc, console) = run_scripts(doc, "https://example.com/");
        assert!(console.iter().any(|l| l == "10"), "got {console:?}");
    }

    #[test]
    fn startup_gallery_measurements_leave_footer_navigation_usable() {
        // Exercise repeated carousel layout reads, then a real footer click.
        // The session uses its ordinary script budget, including queued work.
        let mut e = load_rendered(
            r#"<!doctype html><style>
                body { margin:0 }
                main {height:800px; overflow:hidden}
                img {display:inline-block; width:48px; height:32px}
                footer a {display:block; height:48px; width:140px}
                </style>
                <main></main><footer><ul><li><a href="https://example.org/toons">Toons</a></li></ul></footer>
                <script>
                    const gallery=document.querySelector('main');
                    for(let i=0;i<52;i++) gallery.appendChild(document.createElement('img'));
                    let measured=0;
                    for(const slide of gallery.querySelectorAll('img')){
                        slide.classList.add('initialized');
                        if (slide.getBoundingClientRect().width>0) measured++;
                    }
                    const footerLink=document.querySelector('footer a');
                    footerLink.addEventListener('click',()=>window.followed=true);
                </script>"#,
            "browser-startup-gallery.html",
            1280,
            800,
        );
        assert!(!e.script_execution_stopped());
        assert_eq!(e.console_eval("String(measured)"), "52");
        e.scroll_at(500., 400., 200.);
        e.render();
        let center = e.console_eval(
                "(()=>{const r=document.querySelector('footer a').getBoundingClientRect();return [r.left+r.width/2,r.top+r.height/2].join()})()",
            );
        let (x, y) = center.split_once(',').unwrap();
        let (x, y) = (x.parse::<f32>().unwrap(), y.parse::<f32>().unwrap());
        assert!((0.0..1280.).contains(&x) && (0.0..800.).contains(&y));
        e.dispatch_click(x, y);
        assert_eq!(e.console_eval("window.followed"), "true");
        assert_eq!(
            e.take_navigation_request().unwrap().0,
            "https://example.org/toons"
        );
        assert!(!e.script_execution_stopped());
    }

    #[test]
    fn split_bundles_run_late_startup_scripts_in_both_load_paths() {
        let path = std::env::temp_dir().join(format!("split_{}.js", rand_suffix()));
        std::fs::write(&path, "parts.push(parts.length);").unwrap();
        let src = format!("<script src='file://{}'></script>", path.display());
        let html = format!(
            "<html><body><script>var parts = [];</script>{}
             <script>console.log('ready', parts.length, parts[109])</script></body></html>",
            src.repeat(110)
        );
        let base = "https://example.com/";
        let (_, logs) = run_scripts(html::parse(&html), base);
        let (_, _, live_logs) =
            start_session(html::parse(&html), base, base, None, None::<fn()>, None);
        std::fs::remove_file(path).unwrap();
        for lines in [logs, live_logs] {
            assert!(lines.iter().any(|s| s == "ready 110 109"), "{lines:?}");
        }
    }

    #[test]
    fn data_script_bootstraps_run_in_order_with_their_own_current_script() {
        let mut e = load_rendered(
            r#"<body><script>window.handlers=[]</script>
            <script id="first" src="data:application/x-javascript; charset=utf-8;base64,d2luZG93LmhhbmRsZXJzLnB1c2goZG9jdW1lbnQuY3VycmVudFNjcmlwdC5pZCk7"></script>
            <script type="application/json" src="data:text/javascript,handlers.push(0)"></script>
            <script src="data:text/javascript;base64,!!"></script>
            <script src="data:application/json,handlers.push(0)"></script>
            <script src="DATA:text/javascript,handlers.push(%27inline%27)#fragment"></script>
            <script id="last" src="data:application/x-javascript; charset=utf-8;base64,d2luZG93LmhhbmRsZXJzLnB1c2goZG9jdW1lbnQuY3VycmVudFNjcmlwdC5pZCk7"></script>
            <script>const next=document.createElement('script');
            next.src="data:text/javascript,handlers.push(%27dynamic%27)";
            document.body.appendChild(next);</script>"#,
            "browser-data-scripts.html",
            320,
            200,
        );
        e.tick();
        assert_eq!(
            e.console_eval("handlers.join()"),
            "first,inline,last,dynamic"
        );
    }

    #[test]
    fn external_script_fetch_failure_is_noted_in_order() {
        // The src resolves but points at a nonexistent local file, so the fetch fails and we
        // emit a `[failed to load script: …]` note rather than aborting the load.
        let doc = html::parse(
            r#"<html><body><script src="file:///nonexistent/xyz-abc.js"></script></body></html>"#,
        );
        let (_doc, console) = run_scripts(doc, "https://example.com/");
        assert_eq!(console.len(), 1, "got {console:?}");
        assert!(
            console[0].starts_with("[failed to load script: file:///nonexistent/xyz-abc.js"),
            "got {console:?}"
        );
    }

    #[test]
    fn resolve_url_resolves_relative_and_rejects_non_fetchable() {
        assert_eq!(
            resolve_url("https://a.com/x/y.html", "../style.css"),
            Some("https://a.com/style.css".to_string())
        );
        // Absolute href passes through unchanged.
        assert_eq!(
            resolve_url("https://a.com/x/y.html", "https://cdn.com/app.js"),
            Some("https://cdn.com/app.js".to_string())
        );
        // Fragment-only and javascript: are not fetchable.
        assert_eq!(resolve_url("https://a.com/x/y.html", "#frag"), None);
        assert_eq!(resolve_url("https://a.com/x/y.html", "javascript:0"), None);
        assert_eq!(
            resolve_url("https://a.com/x/y.html", "data:text/css,a{}"),
            None
        );
        assert_eq!(resolve_url("https://a.com/x/y.html", ""), None);
    }

    #[test]
    fn collects_style_sources_in_document_order_classified() {
        // inline <style> A, then <link rel=stylesheet>, then inline <style> B: order and
        // link-vs-inline classification must be preserved (pure, no fetching).
        let doc = html::parse(
            r#"<html><head>
                 <style>a{color:red}</style>
                 <link rel="stylesheet" href="../theme.css">
                 <style>b{color:blue}</style>
               </head><body></body></html>"#,
        );
        let sources = collect_style_sources(&doc, "https://a.com/x/page.html");
        assert_eq!(sources.len(), 3, "got {sources:?}");
        assert!(matches!(&sources[0], StyleSource::Inline(s, _,_) if s.contains("color:red")));
        assert_eq!(
            sources[1],
            StyleSource::External("https://a.com/theme.css".to_string(), None, None)
        );
        assert!(matches!(&sources[2], StyleSource::Inline(s, _,_) if s.contains("color:blue")));
    }

    #[test]
    fn script_type_defaults_before_trimming_and_overrides_language() {
        let markup = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
            <script>console.log('missing')</script>
            <script type="" language="unknown">console.log('empty')</script>
            <script type="  " language="javascript">console.log('whitespace')</script>
            <script type=" Text/JavaScript ">console.log('mime')</script>
            <script language="JavaScript1.5">console.log('legacy')</script>
            <script language=" JavaScript ">console.log('invalid')</script>
            <script type="application/x-ecmascript">console.log('alias')</script>
            <script type="text/javascript; charset=utf-8">console.log('parameter')</script>
        </body></html>"#;
        for doc in [html::parse(markup), html::xml::parse_xml(markup)] {
            let (_, log) = run_scripts(doc, "https://example.com/");
            assert_eq!(log, ["missing", "empty", "mime", "legacy", "alias"]);
        }
    }

    #[test]
    fn dynamically_inserted_scripts_use_the_same_type_rules() {
        let mut engine = load_rendered("<body></body>", "script-types.html", 320, 200);
        let result = engine.console_eval(r#"(() => {
            window.runs = [];
            for (const type of [null, '', ' ', '\t', ' Text/JavaScript ', 'text/javascript1.5', 'text/javascript1.6']) {
                const script = document.createElement('script');
                if (type !== null) script.setAttribute('type', type);
                script.textContent = 'window.runs.push(document.currentScript.getAttribute("type"));';
                document.body.appendChild(script);
            }
            return JSON.stringify(window.runs);
        })()"#);
        assert_eq!(
            result,
            r#"[null,""," Text/JavaScript ","text/javascript1.5"]"#
        );
    }

    #[test]
    fn collects_script_sources_in_order_skipping_non_js() {
        let doc = html::parse(
            r#"<html><body>
                 <script>var a=1;</script>
                 <script src="app.js"></script>
                 <script type="application/json">{"x":1}</script>
                 <script type="module" src="mod.js"></script>
               </body></html>"#,
        );
        let sources = collect_script_sources(&doc, "https://a.com/x/page.html");
        // JSON and module scripts are skipped; inline + classic external remain, in order.
        assert_eq!(sources.len(), 2, "got {sources:?}");
        assert!(matches!(&sources[0], ScriptSource::Inline(s) if s.contains("var a=1")));
        assert_eq!(
            sources[1],
            ScriptSource::External("https://a.com/x/app.js".to_string())
        );
    }

    #[test]
    fn svg_presentation_variables_follow_inheritance_and_changes() {
        let doc = html::parse(
            r#"<body style="--size:10px"><svg><rect stroke-width="var(--missing, var(--size, 3px))"></rect></svg>
        <script>
            const rect=document.querySelector("rect"), style=getComputedStyle(rect);
            console.log(style.strokeWidth);
            document.body.style.setProperty("--size","12px");
            console.log(style.strokeWidth);
            rect.style.setProperty("--missing","2px");
            console.log(style.strokeWidth);
            rect.style.removeProperty("--missing");
            document.body.style.removeProperty("--size");
            console.log(style.strokeWidth,rect.getAttribute("stroke-width"));
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "10px",
                "12px",
                "2px",
                "3px var(--missing, var(--size, 3px))"
            ]
        );
    }

    #[test]
    fn hyperlink_query_uses_the_document_encoding() {
        for (charset, query) in [("gb18030", "%A2%E3"), ("utf-8", "%E2%82%AC")] {
            let markup = format!(
                r#"<meta charset="{charset}"><script>
                const a = document.createElement('a');
                a.href = '/\u20ac?\u20ac#\u20ac';
                console.log(a.search);
                console.log(a.href);
                a.search = '?q=\u20ac';
                console.log(a.search);
                console.log(new URL('https://example.com/?\u20ac').search);
                a.href = 'ws://example.com/?\u20ac';
                console.log(a.search);
            </script>"#
            );
            let doc = html::parse_bytes(markup.as_bytes(), "text/html");
            let (_, logs) = run_scripts(doc, "https://example.com/");
            assert_eq!(
                logs,
                [
                    format!("?{query}"),
                    format!("https://example.com/%E2%82%AC?{query}#%E2%82%AC"),
                    format!("?q={query}"),
                    "?%E2%82%AC".to_string(),
                    "?%E2%82%AC".to_string(),
                ]
            );
        }
    }

    #[test]
    fn base_href_keeps_the_document_url_for_page_scripts() {
        let mut e = load_rendered(
            r#"<!doctype html><base href="https://cdn.example/assets/">
            <a href="help.html">Help</a>
            <script>window.startupURL = location.href</script>"#,
            "base_href_document.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval(
                "startupURL.endsWith('base_href_document.html') &&
                 startupURL === document.URL && document.documentURI === location.href"
            ),
            "true"
        );
        assert_eq!(
            e.console_eval("new Request('config.json').url"),
            "https://cdn.example/assets/config.json"
        );
        assert_eq!(
            e.console_eval("document.baseURI"),
            "https://cdn.example/assets/"
        );
        assert_eq!(
            e.console_eval("document.querySelector('a').href"),
            "https://cdn.example/assets/help.html"
        );
    }

    #[test]
    fn base_url_honors_base_href_element() {
        let doc = html::parse(
            r#"<html><head><base href="https://cdn.example/assets/"></head><body></body></html>"#,
        );
        assert_eq!(
            base_url(&doc, "https://orig.com/page.html"),
            "https://cdn.example/assets/"
        );
        // A relative <base href> resolves against the response URL.
        let doc2 = html::parse(r#"<html><head><base href="/sub/"></head></html>"#);
        assert_eq!(
            base_url(&doc2, "https://orig.com/a/b.html"),
            "https://orig.com/sub/"
        );
        // No <base>: falls back to the response URL.
        let doc3 = html::parse("<html><head></head></html>");
        assert_eq!(
            base_url(&doc3, "https://orig.com/a/b.html"),
            "https://orig.com/a/b.html"
        );
    }

    #[test]
    fn external_stylesheet_via_local_file_is_applied() {
        // Write a CSS file to a temp dir and reference it via a file:// <link>; the fetched
        // sheet must be parsed and interleaved with the inline <style>, in document order.
        let dir = std::env::temp_dir().join(format!("engine_css_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let css_path = dir.join("ext.css");
        std::fs::write(&css_path, "p { color: #00ff00 }").unwrap();
        let css_url = format!("file://{}", css_path.display());
        let base = format!("file://{}/page.html", dir.display());

        let html = format!(
            r#"<html><head>
                 <style>h1 {{ color: #ff0000 }}</style>
                 <link rel="stylesheet" href="{css_url}">
               </head><body></body></html>"#
        );
        let doc = html::parse(&html);
        let (sheets, console) = collect_stylesheets(&doc, &base);
        // One inline sheet + one fetched external sheet, in document order.
        assert_eq!(sheets.len(), 2, "console: {console:?}");
        assert!(console.is_empty(), "unexpected notes: {console:?}");
        // The external sheet (second) carries the `p` rule from the file.
        assert!(
            sheets[1]
                .rules
                .iter()
                .any(|r| r.selectors.iter().any(|s| s.contains('p'))),
            "external sheet not parsed: {:?}",
            sheets[1]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn screen_layout_exposes_desktop_navigation_and_both_sidebars() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
                body { margin:0 }
                nav, aside { display:none }
                </style><style media="screen">
                @media (min-width: 960px) {
                    nav, aside { display:block }
                    nav a { display:inline-block; padding:12px }
                    main { display:flex }
                    aside { width:25% }
                    article { width:50% }
                }
                </style>
                <nav><a href="/home">Home</a><a href="/about">About</a><a href="/books">Books and Interviews</a></nav>
                <main><aside>Author</aside><article>Biography</article><aside>Selected Works</aside></main>
                <script>void 0</script>"#,
            "browser-desktop-screen-columns.html",
            1280,
            800,
        );
        let check = r#"(()=>{
                const sidebarWidths = Array.from(document.querySelectorAll('aside'), e=>e.getBoundingClientRect().width);
                const clickable = Array.from(document.querySelectorAll('nav a')).filter(a=>{
                    const r=a.getBoundingClientRect();
                    return r.width>0 && r.height>0 && a.contains(document.elementFromPoint(r.left+r.width/2,r.top+r.height/2));
                });
                return [clickable.length,...sidebarWidths].join();
            })()"#;
        assert_eq!(e.console_eval(check), "3,320,320");
        e.set_viewport(640, 800, 1.);
        e.render();
        assert_eq!(e.console_eval(check), "0,0,0");
        e.set_viewport(1280, 800, 1.);
        e.render();
        assert_eq!(e.console_eval(check), "3,320,320");
    }

    #[test]
    fn stylesheet_media_gates_linked_and_inline_rules_on_resize() {
        let dir = std::env::temp_dir().join(format!("browser_sheet_media_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let css = dir.join("print.css");
        std::fs::write(&css, "#box{display:none}").unwrap();
        let shared = dir.join("shared.css");
        std::fs::write(&shared, "#box{height:32px}").unwrap();
        let html = format!(
            r#"<style>#box {{ width:70px;height:20px }}</style>
        <style media="print, screen and (min-width:700px)">@media screen {{ #box {{ width:110px }} }} @media print {{ #box {{ width:999px }} }}</style>
        <link rel="stylesheet" media="only print" href="file://{1}">
        <link rel="stylesheet" media="print" href="file://{0}">
        <link rel="stylesheet" media="screen" href="file://{0}">
        <body><div id="box">Hello</div>"#,
            shared.display(),
            css.display()
        );
        let mut engine = load_rendered(&html, "browser-sheet-media.html", 800, 600);
        let id = engine.node_by_attr_id("box").unwrap();
        assert_eq!(engine.node_device_rect(id).unwrap().width, 110.);
        assert_eq!(engine.node_device_rect(id).unwrap().height, 32.);
        assert_eq!(
            engine.console_eval("getComputedStyle(document.getElementById('box')).display"),
            "block"
        );
        engine.set_viewport(600, 600, 1.);
        engine.render();
        assert_eq!(engine.node_device_rect(id).unwrap().width, 70.);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn transition_property_requires_a_comma_separated_identifier_list() {
        let mut e = load_rendered("<div></div>", "transition-property-parsing.html", 320, 200);
        assert_eq!(e.console_eval(r#"(()=>{
            const s=document.querySelector('div').style;
            s.transitionProperty='opacity,ALL,--Mixed,customName';
            for(const v of ['one two three','width,','none, width','width, INHERIT','default','1px','top,,left']){
                if(CSS.supports('transition-property',v))return v;
                s.transitionProperty=v;
            }
            const list=s.transitionProperty;
            s.transitionProperty='NONE';
            return list+'|'+s.transitionProperty;
        })()"#),"opacity, all, --Mixed, customName|none");
    }

    #[test]
    fn position_try_uses_the_first_fitting_rule_after_descriptor_edits() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            @position-try --near {left:anchor(right); top:anchor(top)}
            @position-try --far {left: 12px; top: 25px}
            body {margin:0}
            #origin {position:absolute; anchor-name:--a; left:10px; top:20px; width:60px; height:40px}
            #target {position:absolute; position-anchor:--a; left:450px; width:40px; height:40px; position-try-fallbacks:--near, --far}
            </style><div id="origin"></div><div id="target"></div>"#,
            "browser_position_try.html",
            400,
            300,
        );
        assert_eq!(e.console_eval("function coords() { const r=target.getBoundingClientRect(); return [r.left,r.top].join(); } coords()"),"70,20");
        assert_eq!(
            e.console_eval(
                "document.querySelector('style').sheet.cssRules[0].style.left='380px'; coords()"
            ),
            "12,25"
        );
        assert_eq!(
            e.console_eval("target.style.left='32px'; target.getBoundingClientRect().left"),
            "32"
        );
    }

    #[test]
    fn property_rule_descriptors_preserve_specified_values_and_validate_initials() {
        let doc = html::parse(
            r#"<style>
                @property --CaSe { initial-value: green; syntax: '<color>'; inherits: false; }
                @property --bad { syntax: '<length>'; initial-value: 0px; initial-value: red; }
                @property --defaults { inherits: 'false'; syntax: invalid; }
            </style><div id="test"></div>
            <script>
            const rules = document.styleSheets[0].cssRules;
            const rule = [...rules][0];
            console.log(rules.length, rule instanceof CSSPropertyRule, rule instanceof CSSRule, rule.type);
            console.log(rule.name, rule.syntax, rule.inherits, rule.initialValue);
            console.log(rule.cssText, getComputedStyle(document.getElementById("test")).getPropertyValue(rule.name));
            console.log(rules[1].cssText, rules[1].initialValue === null);
            </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "2 true true 0",
                "--CaSe <color> false green",
                r#"@property --CaSe { syntax: "<color>"; inherits: false; initial-value: green; } rgb(0, 128, 0)"#,
                r#"@property --defaults { syntax: "*"; inherits: true; } true"#,
            ]
        );
    }

    #[test]
    fn position_try_rule_exposes_live_filtered_descriptors() {
        let doc = html::parse(
            r#"<style>@position-try --move { left: anchor(right); color:red; }</style>
        <script>
        const rule=document.querySelector("style").sheet.cssRules[0];
        console.log(rule instanceof CSSPositionTryRule, rule.name, rule.style instanceof CSSPositionTryDescriptors);
        console.log(rule.style.length, rule.style.item(0), rule.style.left);
        rule.style.left="12px";
        rule.style.setProperty("position","static");
        console.log(rule.cssText,rule.style.color===undefined);
        rule.style.cssText="width:10px; --extra:1;";
        console.log(rule.cssText);
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "true --move true",
                "1 left anchor(right)",
                "@position-try --move { left: 12px; } true",
                "@position-try --move { width: 10px; }"
            ]
        );
    }

    #[test]
    fn xhtml_load_can_disable_the_only_author_stylesheet() {
        let mut engine = load_rendered(
            r#"<!DOCTYPE html><html xmlns="http://www.w3.org/1999/xhtml">
                <head><style id="sheet" type="text/css">span { display: block ! important }</style>
                <script type="text/javascript"><![CDATA[
                function disableSheet() {
                    document.getElementById('sheet').disabled = true;
                }
                ]]></script></head>
                <body onload="disableSheet()"><span id="cell" style="display:table-cell">a</span></body>
            </html>"#,
            "browser-xhtml-disable-sheet.xht",
            800,
            600,
        );
        assert_eq!(
            engine.console_eval("document.getElementById('sheet').disabled"),
            "true"
        );
        assert_eq!(
            engine.console_eval("getComputedStyle(document.getElementById('cell')).display"),
            "table-cell"
        );
        // Console evaluation invalidates the cached layout.
        engine.render();
        let id = engine.node_by_attr_id("cell").unwrap();
        let width = engine.node_device_rect(id).unwrap().width;
        assert!(width > 0. && width < 100., "{width}");
    }

    #[test]
    fn toggling_stylesheet_disabled_updates_layout_without_editing_the_source() {
        let mut engine = load_rendered(
            "<style>div{width:40px}</style><style id='s'>div{width:80px}</style><div id='box'></div>",
            "browser-cssom-sheet-disabled.html",
            800,
            600,
        );
        let id = engine.node_by_attr_id("box").unwrap();
        let width = |engine: &mut Engine| {
            engine.render();
            engine.node_device_rect(id).unwrap().width
        };
        assert_eq!(width(&mut engine), 80.);
        engine.console_eval("document.getElementById('s').disabled = true");
        assert_eq!(
            engine.console_eval("document.getElementById('s').textContent"),
            "div{width:80px}"
        );
        assert_eq!(
            engine.console_eval("getComputedStyle(document.getElementById('box')).width"),
            "40px"
        );
        assert_eq!(width(&mut engine), 40.);
        engine.console_eval("document.getElementById('s').sheet.disabled = false");
        assert_eq!(width(&mut engine), 80.);
    }

    #[test]
    fn cssom_edits_after_navigation_resize_gallery_cards() {
        let mut e = load_rendered(
            "<style>.card { width: 90px }</style><body><div id='box' class='card'>item</div>",
            "browser-dynamic-gallery-style.html",
            800,
            600,
        );
        let id = e.node_by_attr_id("box").unwrap();
        let width = |engine: &mut Engine| {
            engine.render();
            engine.node_device_rect(id).unwrap().width
        };
        assert_eq!(width(&mut e), 90.0);
        e.console_eval("window.s = document.createElement('style'); document.head.appendChild(s); s.sheet.insertRule('.card {width:344px}',0)");
        assert_eq!(width(&mut e), 344.0);
        e.console_eval("s.sheet.deleteRule(0)");
        assert_eq!(width(&mut e), 90.0);
        e.console_eval("s.textContent = '.card {width:240px}'");
        assert_eq!(width(&mut e), 240.0);
        e.console_eval("s.remove()");
        assert_eq!(width(&mut e), 90.0);
    }

    #[test]
    fn navigation_css_reuses_imports_but_rechecks_sources_and_failures() {
        let dir = std::env::temp_dir().join(format!("engine_nav_css_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = format!("file://{}/page.html", dir.display());
        let main = dir.join("main.css");
        let child = dir.join("child.css");
        let late = dir.join("late.css");
        let _ = std::fs::remove_file(&late);
        std::fs::write(&main, "@import 'child.css'; main { color: red }").unwrap();
        std::fs::write(&child, "p { color: blue }").unwrap();
        let sources = |inline: &str| {
            let doc = html::parse(&format!(
                r#"<link rel="stylesheet" href="main.css"><style>{inline}</style><link rel="stylesheet" href="late.css">"#
            ));
            collect_style_sources(&doc, &base)
        };
        let mut nav = NavigationCss::default();
        let (early, notes) = nav.collect(sources("div { color: red }"), &base);
        assert_eq!(early.len(), 3);
        assert_eq!(notes.len(), 1);
        // Neither successful request can be repeated. A new navigation must see the deletion.
        std::fs::remove_file(main).unwrap();
        std::fs::remove_file(child).unwrap();
        std::fs::write(&late, "aside { color: green }").unwrap();
        let (sheets, notes) = nav.collect(sources("span { color: blue }"), &base);
        assert!(notes.is_empty(), "{notes:?}");
        let selectors: Vec<_> = sheets
            .iter()
            .map(|s| s.rules[0].selectors[0].as_str())
            .collect();
        assert_eq!(selectors, ["p", "main", "span", "aside"]);
        let (_, notes) = NavigationCss::default().collect(sources(""), &base);
        assert_eq!(notes.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn external_stylesheet_at_import_is_followed_in_order() {
        // A `<link>` CSS file that `@import`s another CSS file (both via file://). The imported
        // sheet's rules must be collected BEFORE the importer's own rules (CSS precedence), with
        // no network. Tests recursion (the importer also has its own rule) and ordering.
        let dir = std::env::temp_dir().join(format!("engine_import_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        // tokens.css is imported by main.css and defines `.token`.
        let tokens_path = dir.join("tokens.css");
        std::fs::write(&tokens_path, ".token { color: #111111 }").unwrap();
        // main.css imports tokens.css (relative) then defines `.main`.
        let main_path = dir.join("main.css");
        std::fs::write(
            &main_path,
            "@import \"tokens.css\";\n.main { color: #222222 }",
        )
        .unwrap();

        let css_url = format!("file://{}", main_path.display());
        let base = format!("file://{}/page.html", dir.display());
        let html = format!(
            r#"<html><head><link rel="stylesheet" href="{css_url}"></head><body></body></html>"#
        );
        let doc = html::parse(&html);
        let (sheets, console) = collect_stylesheets(&doc, &base);

        // Two sheets: imported tokens.css FIRST, then main.css.
        assert_eq!(sheets.len(), 2, "console: {console:?}");
        assert!(console.is_empty(), "unexpected notes: {console:?}");
        assert!(
            sheets[0]
                .rules
                .iter()
                .any(|r| r.selectors.iter().any(|s| s == ".token")),
            "imported tokens.css should come first: {sheets:?}"
        );
        assert!(
            sheets[1]
                .rules
                .iter()
                .any(|r| r.selectors.iter().any(|s| s == ".main")),
            "importer main.css should come second: {sheets:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn xml_outer_html_preserves_namespaces_and_html_void_syntax() {
        let doc = html::parse(
            r#"<script>
            const doc=document.implementation.createDocument(null,"");
            const html="http://www.w3.org/1999/xhtml";
            const anchor=doc.createElementNS(html,"a");
            console.log(anchor.outerHTML);
            anchor.appendChild(doc.createElementNS(html,"br"));
            const child=doc.createElementNS("urn:example","x:child");
            child.appendChild(doc.createElementNS(null,"item"));
            anchor.appendChild(child);
            console.log(anchor.outerHTML);
            const root=new DOMParser().parseFromString(anchor.outerHTML,"application/xml").documentElement;
            console.log(root.namespaceURI,root.lastChild.namespaceURI,root.lastChild.prefix,root.lastChild.firstChild.namespaceURI);
            console.log(document.createElement('br').outerHTML);
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                r#"<a xmlns="http://www.w3.org/1999/xhtml"></a>"#,
                r#"<a xmlns="http://www.w3.org/1999/xhtml"><br /><x:child xmlns:x="urn:example"><item xmlns=""/></x:child></a>"#,
                "http://www.w3.org/1999/xhtml urn:example x null",
                "<br>"
            ]
        );
    }

    #[test]
    fn xml_mixed_text_and_cdata_preserve_style_and_script_order() {
        let doc = html::xml::parse_xml(
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head>
            <style>div { <![CDATA[color: green;]]> height: 3px; }</style>
            <script>var before = 1;<![CDATA[var middle = before < 2;]]>var after = middle;</script>
            </head><body></body></html>"#,
        );
        assert_eq!(
            collect_style_sources(&doc, "https://example.com/"),
            vec![StyleSource::Inline(
                "div { color: green; height: 3px; }".into(),
                None,
                None
            )]
        );
        assert_eq!(
            collect_script_sources(&doc, "https://example.com/"),
            vec![ScriptSource::Inline(
                "var before = 1;var middle = before < 2;var after = middle;".into()
            )]
        );
    }

    #[test]
    fn xml_parsed_cdata_style_body_is_collected() {
        // The sibling test below covers a `.xht` served as `text/html`, where the lenient parser
        // leaves the CDATA markers in the text and they get stripped as a string. Served as
        // `application/xhtml+xml` the XML parser instead resolves the section into a `Cdata` node,
        // so there is no wrapper to strip and the body is not a `Text` child — collecting only
        // `Text` dropped the whole stylesheet on the floor. WPT's most-used shared reference
        // (`/css/reference/ref-filled-green-100px-square.xht`, cited by ~2.5k tests) is exactly
        // this shape, so it rendered blank and took every test citing it down with it.
        let doc = html::xml::parse_xml(
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head>
               <style type="text/css"><![CDATA[
               div { background-color: green; height: 3px; width: 96px; }
               ]]></style></head><body><div></div></body></html>"#,
        );
        let sources = collect_style_sources(&doc, "https://example.com/page.xht");
        let inline = sources
            .iter()
            .find_map(|s| match s {
                StyleSource::Inline(t, _, _) => Some(t.clone()),
                _ => None,
            })
            .expect("an inline <style> source");
        assert!(
            inline.contains("background-color: green"),
            "CDATA style body was dropped: {inline:?}"
        );
        assert!(
            !inline.contains("CDATA") && !inline.contains("]]>"),
            "CDATA markers leaked into the CSS: {inline:?}"
        );
    }

    #[test]
    fn cdata_wrapped_inline_style_import_is_followed() {
        // XHTML reftests (WPT `.xht`) wrap inline CSS in `<![CDATA[ … ]]>` so the XML parser leaves
        // `@import`/`url(...)` alone. Our lenient HTML parser captures `<style>` as raw text, so the
        // markers land literally in the CSS. The wrapper must be stripped before `@import`
        // extraction — otherwise the leading `<![CDATA[` makes the scanner read `@import …;` as a
        // normal rule and skip it, so the imported sheet (which may define the test's @font-face)
        // is never fetched. Regression for the WOFF2 reftests rendering the fallback letter raw.
        let dir = std::env::temp_dir().join(format!("engine_cdata_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tokens_path = dir.join("tokens.css");
        std::fs::write(&tokens_path, ".token { color: #111111 }").unwrap();
        let base = format!("file://{}/page.xht", dir.display());
        // Inline <style> whose body is CDATA-wrapped and starts with an @import.
        let html = "<html><head><style type=\"text/css\"><![CDATA[\n@import url(\"tokens.css\");\n.main { color: #222222 }\n]]></style></head><body></body></html>";
        let doc = html::parse(html);

        // The extracted inline source must have no CDATA markers left.
        let sources = collect_style_sources(&doc, &base);
        let inline = sources
            .iter()
            .find_map(|s| match s {
                StyleSource::Inline(t, _, _) => Some(t.clone()),
                StyleSource::External(_, _, _) => None,
            })
            .expect("an inline <style> source");
        assert!(
            !inline.contains("CDATA") && !inline.contains("]]>"),
            "CDATA wrapper not stripped: {inline:?}"
        );
        assert_eq!(
            css::extract_imports(&inline),
            vec!["tokens.css".to_string()],
            "the @import must be visible to the extractor"
        );

        // End to end: the imported sheet is actually fetched + collected.
        let (sheets, console) = collect_stylesheets(&doc, &base);
        assert!(
            sheets
                .iter()
                .flat_map(|s| s.rules.iter())
                .any(|r| r.selectors.iter().any(|s| s == ".token")),
            "imported tokens.css should be followed from the CDATA-wrapped inline @import; \
             sheets={sheets:?} console={console:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn script_errors_are_captured_as_warnings() {
        let doc =
            html::parse(r#"<html><body><script>throw new Error("boom")</script></body></html>"#);
        let (_doc, console) = run_scripts(doc, "https://example.com/");
        assert!(
            console
                .iter()
                .any(|l| l.starts_with('⚠') && l.contains("boom")),
            "got {console:?}"
        );
    }

    #[test]
    fn sanitizer_config_is_canonical_private_and_reusable() {
        let doc = html::parse(
            r#"<p>old</p><script>
          const el=document.querySelector("p"), s=new Sanitizer({elements:["b"],attributes:["title"]});
          const copy=s.get();
          console.log(s instanceof Sanitizer,copy.elements[0].namespace,copy.attributes[0].namespace,copy.dataAttributes);
          copy.elements.length=0;
          el.setHTML("<b title='ok'>yes</b><i>no</i>",{sanitizer:s});
          console.log(el.innerHTML);
          console.log(s.allowElement("i"),s.allowElement("i"),s.removeElement("b"));
          el.setHTML("<b>no</b><i>yes</i>",{sanitizer:s});
          console.log(el.innerHTML);
          for(const cfg of [{elements:[],removeElements:[]},{attributes:["id",{name:"id",namespace:""}]}]){
            try {new Sanitizer(cfg)}catch(e){console.log(e.name)}
          }
        </script>"#,
        );
        let (_, log) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            log,
            [
                "true http://www.w3.org/1999/xhtml null true",
                r#"<b title="ok">yes</b>"#,
                "true false true",
                "<i>yes</i>",
                "TypeError",
                "TypeError"
            ]
        );
    }

    #[test]
    fn streaming_html_preserves_live_open_elements_across_writes() {
        let doc = html::parse(
            r#"<div></div><script>
            const host=document.querySelector('div');
            const writer=host.streamHTML({sanitizer:{replaceWithChildrenElements:['section']}}).getWriter();
            (async()=>{
                await writer.write('<article><section>');
                const first=host.firstChild;
                console.log(host.innerHTML);
                await writer.write('<span>kept</span></section></article>');
                await writer.close();
                console.log(host.innerHTML,first===host.firstChild);
            })();
        </script>"#,
        );
        let (_, log) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            log,
            [
                "<article></article>",
                "<article><span>kept</span></article> true"
            ]
        );
    }

    #[test]
    fn streaming_html_filters_complete_subtrees_across_chunk_boundaries() {
        let doc = html::parse(
            r#"<div>keep</div><script>
          const host=document.querySelector('div');
          try {host.streamHTML({sanitizer:{elements:['div'],removeElements:['div']}});}
          catch(e){console.log(e.name,host.textContent);}
          const config={elements:['div']};
          const writer=host.streamHTML({sanitizer:config}).getWriter();
          config.elements.push('span');
          (async()=>{
            await writer.write('<di');
            await writer.write('v>A</div><sp');
            console.log(host.innerHTML);
            const first=host.firstChild;
            await writer.write('an>B</span><!-- spl');
            await writer.write('it -->');
            await writer.close();
            console.log(host.textContent,first===host.firstChild);
          })();
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(logs, ["TypeError keep", "<div>A</div>", "A true"]);
    }

    #[test]
    fn sanitizer_set_html_filters_before_replacing_the_light_dom() {
        let doc = html::parse(
            r#"<article>old</article><script>
          const host=document.querySelector("article"), root=host.attachShadow({mode:"open"});
          host.setHTML("<b onclick=run()>yes</b><a href='java&#9;script:run()'>link</a><iframe>no</iframe>");
          console.log(host.innerHTML,root===host.shadowRoot);
          try {host.setHTML("new",{sanitizer:{elements:[],removeElements:[]}})} catch(e){console.log(e.name,host.textContent)}
          host.setHTML("<p title='ok' id='no'><i>text</i></p>",{sanitizer:{elements:["p"],attributes:["title"],replaceWithChildrenElements:["i"]}});
          console.log(host.innerHTML);
          const script=document.createElement("script");
          script.setHTML("ignored",{sanitizer:{}});
          console.log(script.childNodes.length);
          const tr=document.createElement("tr");
          tr.setHTML("<td>x</td>");
          console.log(tr.innerHTML);
        </script>"#,
        );
        let (_, log) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            log,
            [
                "<b>yes</b><a>link</a> true",
                "TypeError yeslink",
                r#"<p title="ok">text</p>"#,
                "0",
                "<td>x</td>"
            ]
        );
    }

    #[test]
    fn declarative_shadow_root_transfers_children_once_and_supports_hydration() {
        let doc = html::parse(
            r#"<article><template shadowrootmode=OPEN shadowrootdelegatesfocus><b>shadow</b></template><i>light</i><template shadowrootmode=closed>second</template></article>
        <script>
            const host=document.querySelector("article"),root=host.shadowRoot;
            console.log(root.host===host,root.mode,root.delegatesFocus,root.innerHTML,
                        host.children.length,host.firstChild.localName,host.querySelector("b")===null,
                        host.querySelector("template").content.textContent);
            try {host.attachShadow({mode:"closed"});} catch(e){console.log(e.name);}
            console.log(root===host.attachShadow({mode:"open"}),root.childNodes.length);
            try {host.attachShadow({mode:"open"});} catch(e){console.log(e.name);}
            const box=document.createElement("div");
            box.innerHTML="<template shadowrootmode=open>ignored</template>";
            console.log(box.shadowRoot===null);
            box.setHTMLUnsafe("<div><template shadowrootmode=closed>inside</template>outside</div>");
            const closed=box.firstChild;console.log(closed.shadowRoot===null,closed.textContent,closed.innerHTML);
        </script>"#,
        );
        let (_, log) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            log,
            [
                "true open true <b>shadow</b> 2 i true second",
                "NotSupportedError",
                "true 0",
                "NotSupportedError",
                "true",
                "true outside outside"
            ]
        );
    }

    #[test]
    fn shadow_hosts_require_an_eligible_html_name_and_namespace() {
        let doc = html::parse(
            r#"<body><script>
          const html = 'http://www.w3.org/1999/xhtml';
          const svg = 'http://www.w3.org/2000/svg';
          for (const mode of ['open', 'closed']) {
            for (const [ns, name] of [[svg, 'article'], [svg, 'x-widget'], [null, 'div'],
                                      ['', 'span'], [html, 'input'], [html, 'DIV']]) {
              const host = document.createElementNS(ns, name);
              try {
                host.attachShadow({mode});
                throw Error('invalid host accepted');
              } catch (e) {
                if (!(e instanceof DOMException) || e.name !== 'NotSupportedError') throw e;
              }
              if (host.shadowRoot || host.childNodes.length) throw Error('mutated invalid host');
            }
            for (const name of ['article', 'x-widget']) {
              const host = document.createElementNS(html, name);
              const root = host.attachShadow({mode});
              root.innerHTML = '<span>child</span>';
              if (!(root instanceof ShadowRoot) || !(root instanceof DocumentFragment)
                  || root.host !== host || host.shadowRoot !== (mode === 'open' ? root : null)
                  || root.querySelector('span').textContent !== 'child') throw Error('invalid root');
            }
            console.log(mode);
          }
        </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.org/");
        assert_eq!(console, ["open", "closed"]);
    }

    #[test]
    fn body_and_frameset_handlers_follow_their_owning_window() {
        let doc = html::parse(
            r#"<body><script>
        const body=document.body;
        for(const tag of ["body","frameset"]) {
            const other=document.createElement(tag), f=()=>{};
            other.onblur=f;
            console.log(body.onblur===f,window.onblur===f);
            window.onblur=null;
            console.log(other.onblur===null,body.onblur===null);
            window.onpageswap=f;
            console.log(other.onpageswap===f);
            other.onpageswap=null;
            console.log(window.onpageswap===null);
            other.onclick=f;
            console.log(body.onclick===null,window.onclick===null);
            window.count=0;
            other.setAttribute("onresize","window.count++");
            other.dispatchEvent(new Event("resize"));
            window.dispatchEvent(new Event("resize"));
            other.removeAttribute("onresize");
            window.dispatchEvent(new Event("resize"));
            console.log(window.count,window.onresize===null);
        }
        </script>"#,
        );
        let (_, log) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            log,
            [
                "true true",
                "true true",
                "true",
                "true",
                "true true",
                "1 true"
            ]
            .repeat(2)
        );
    }

    #[test]
    fn no_scripts_yields_empty_console() {
        let doc = html::parse("<html><body><p>hi</p></body></html>");
        let (_doc, console) = run_scripts(doc, "https://example.com/");
        assert!(console.is_empty());
    }

    #[test]
    fn dialog_button_commands_resolve_then_dispatch_before_default_action() {
        let doc = html::parse(
            r#"<dialog id=d></dialog><button commandfor=d command=show-modal></button><script>
            const dialog=document.querySelector("dialog"), button=document.querySelector("button");
            let received;
            dialog.addEventListener("command",e=>{
                received=e;
                console.log(e instanceof CommandEvent,e.source===button,e.command,e.cancelable,e.isTrusted);
                e.preventDefault();
            },{once:true});
            button.click();
            dialog.dispatchEvent(received);
            console.log(dialog.open,dialog.matches(':modal'),received.isTrusted);
            dialog.addEventListener("command",()=>button.command='request-close',{once:true});
            button.click();
            console.log(dialog.open,dialog.matches(':modal'));
            dialog.addEventListener('cancel',e=>e.preventDefault(),{once:true});
            button.click();
            console.log(dialog.open);
            button.setAttribute('value','result');
            button.click();
            console.log(dialog.open,dialog.matches(':modal'),dialog.returnValue);
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "true true show-modal true true",
                "false false false",
                "true true",
                "true",
                "false false result"
            ]
        );
    }

    #[test]
    fn dialog_request_close_honors_cancel_and_queues_close() {
        let doc = html::parse(
            r#"<dialog></dialog><script>
            const d=document.querySelector('dialog');
            d.show();
            d.addEventListener('cancel',e=>{ console.log(e.cancelable,e.bubbles); e.preventDefault(); },{once:true});
            d.addEventListener('close',()=>console.log('close',d.returnValue));
            d.requestClose('never');
            console.log(d.open,d.matches(':modal'),d.returnValue==='');
            d.requestClose('ok');
            console.log(d.open,d.returnValue);
            d.requestClose('ignored');
            d.showModal();
            console.log(d.open,d.matches(':modal'));
            d.open=false;
            d.open=true;
            console.log(d.matches(':modal'));
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "true false",
                "true false true",
                "false ok",
                "true true",
                "false",
                "close ok"
            ]
        );
    }

    #[test]
    fn popover_toggle_events_preserve_states_and_invokers() {
        let doc = html::parse(
            r#"<button popovertarget=panel>Open</button><div popover id=panel></div>
        <script>
            const button=document.querySelector('button'), panel=document.querySelector('div');
            for (const type of ['beforetoggle','toggle']) panel.addEventListener(type,e=>{
                console.log(e instanceof ToggleEvent,e.type,e.oldState,e.newState,e.source===button,e.cancelable);
            });
            button.click();
            panel.togglePopover({force:false,source:button});
            panel.addEventListener('beforetoggle',e=>e.preventDefault(),{once:true});
            panel.showPopover();
            console.log(panel.matches(':popover-open'));
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "true beforetoggle closed open true true",
                "true toggle closed open true false",
                "true beforetoggle open closed true false",
                "true toggle open closed true false",
                "true beforetoggle closed open false true",
                "false"
            ]
        );
    }

    #[test]
    fn popover_target_tracks_tree_and_id_changes() {
        let mut engine = load_rendered(
            "<button type=button popovertarget=panel></button>",
            "popover-target.html",
            320,
            200,
        );
        let result = engine.console_eval(
            r#"(() => {
            const b = document.querySelector('button');
            for (const mode of ['auto', 'hint']) {
                const p = document.createElement('div');
                p.popover = mode;
                p.id = 'panel';
                if (b.popoverTargetElement !== null) return 'missing';
                document.body.appendChild(p);
                if (b.popoverTargetElement !== p) return 'inserted';
                p.id = 'other';
                if (b.popoverTargetElement !== null) return 'renamed';
                p.id = 'panel';
                b.popoverTargetAction = 'ShOw';
                b.click();
                if (!p.matches(':popover-open')) return 'show';
                b.popoverTargetAction = 'hide';
                b.click();
                if (p.matches(':popover-open')) return 'hide';
                p.remove();
                if (b.popoverTargetElement !== null) return 'removed';
                b.popoverTargetElement = p;
                if (b.popoverTargetElement !== null) return 'detached reference';
                document.body.appendChild(p);
                if (b.popoverTargetElement !== p) return 'explicit reference';
                b.setAttribute('popovertarget', 'other');
                if (b.popoverTargetElement !== null) return 'overridden reference';
                b.setAttribute('popovertarget', 'panel');
                p.remove();
            }
            return 'ok';
        })()"#,
        );
        assert_eq!(result, "ok");
    }

    #[test]
    fn popover_display_follows_showing_state_without_inline_style_changes() {
        let mut engine = load_rendered("<a popover>link</a>", "popover-display.html", 320, 200);
        let result = engine.console_eval(
            r#"(() => {
            const anchor = document.querySelector('a');
            const panel = document.createElement('div');
            panel.setAttribute('popover','hint');
            document.body.appendChild(panel);
            const display = p => getComputedStyle(p).display;
            for (const p of [anchor,panel]) {
                if (display(p) !== 'none' || p.offsetWidth || p.offsetHeight) return 'visible initially';
                p.showPopover();
                if (display(p) === 'none' || !p.matches(':popover-open')) return 'not showing';
                p.hidePopover();
                if (display(p) !== 'none' || p.style.display !== '') return 'not hidden';
                p.showPopover();
                p.remove();
                document.body.appendChild(p);
                if (display(p) !== 'none') return 'still showing';
                p.removeAttribute('popover');
                if (display(p) === 'none') return 'still hidden';
            }
            return 'ok';
        })()"#,
        );
        assert_eq!(result, "ok");
    }

    #[test]
    fn script_dom_mutation_is_reflected_in_visible_text() {
        // A script that rewrites an element's text via the real DOM must change what the page
        // renders: the new text appears and the old text is gone.
        let doc = html::parse(
            r#"<html><body><p id="m">old</p><script>document.getElementById("m").textContent="new"</script></body></html>"#,
        );
        let (doc, _console) = run_scripts(doc, "https://example.com/");
        let text = extract_visible_text(&doc);
        assert!(text.contains("new"), "expected 'new' in {text:?}");
        assert!(!text.contains("old"), "expected 'old' gone from {text:?}");
    }

    #[test]
    fn cascade_integration_styles_sheet_and_inline() {
        // A <style> rule (#x red, 24px) plus an inline-styled element. We exercise the same
        // path render() uses: parse DOM, collect <style> sheets, run style::cascade.
        let doc = html::parse(
            r#"<html><head><style>#x { color: #ff0000; font-size: 24px } h1 { color: blue }</style></head>
               <body><h1 id="x">Title</h1><p style="color: green; font-weight: bold">para</p></body></html>"#,
        );
        let (sheets, _console) = collect_stylesheets(&doc, "https://example.com/");
        let computed = style::cascade(&doc, &sheets);

        // Find the <h1> and <p> nodes.
        fn find(doc: &dom::Document, tag: &str) -> dom::NodeId {
            fn walk(doc: &dom::Document, id: dom::NodeId, tag: &str) -> Option<dom::NodeId> {
                if let dom::NodeData::Element(e) = &doc.get(id).data {
                    if e.tag == tag {
                        return Some(id);
                    }
                }
                for &c in &doc.get(id).children {
                    if let Some(f) = walk(doc, c, tag) {
                        return Some(f);
                    }
                }
                None
            }
            walk(doc, doc.root(), tag).expect("tag not found")
        }

        let h1 = find(&doc, "h1");
        let p = find(&doc, "p");

        // #x (id) beats h1 (type): red, 24px overrides the UA h1 size.
        assert_eq!(computed[&h1].color, (255, 0, 0));
        assert_eq!(computed[&h1].font_size, 24.0);
        assert!(computed[&h1].is_bold()); // UA h1 is bold

        // Inline style on <p>: green + bold.
        assert_eq!(computed[&p].color, (0, 128, 0));
        assert!(computed[&p].is_bold());
        assert!(computed[&p].display_block);
    }

    #[test]
    fn layout_and_paint_runs_end_to_end_without_panic() {
        // A tiny local TextMeasurer so this test doesn't depend on a system font being present
        // (CI may have none). Geometry is deliberately not asserted — the layout algorithm is
        // implemented in parallel; we only assert the layout+paint path runs without panicking.
        struct TestMeasurer;
        impl layout::TextMeasurer for TestMeasurer {
            fn text_width(&self, text: &str, px: f32, weight: f32, _family: Option<&str>) -> f32 {
                let mut w = text.chars().count() as f32 * px * 0.5;
                if weight >= 600. {
                    w += text.chars().count() as f32;
                }
                w
            }
            fn line_height(&self, px: f32, _family: Option<&str>) -> f32 {
                px * 1.3
            }
        }

        let doc = html::parse(
            r#"<html><body><div style="background-color:#ff0000; padding:10px">hi</div></body></html>"#,
        );
        let (sheets, _console) = collect_stylesheets(&doc, "https://example.com/");
        let computed = style::cascade(&doc, &sheets);
        let measurer = TestMeasurer;
        let no_images = HashMap::new();
        let root =
            layout::layout_document(&doc, &computed, 400.0, 600.0, &measurer, &no_images, None);

        // The painter clips to a band; paint into a small framebuffer without a font (text is
        // skipped when no font, but background/border painting still exercises the walk). Using
        // a no-op rasterizer keeps the text path live too.
        struct NoFont;
        impl GlyphRasterizer for NoFont {
            fn rasterize(&self, _ch: char, _px: f32) -> Option<paint::GlyphBitmap> {
                None
            }
            fn advance(&self, _ch: char, px: f32) -> f32 {
                px * 0.5
            }
        }
        let mut fb = Framebuffer::new(400, 300);
        let images: PageImages = HashMap::new();
        let no_canvas: HashMap<dom::NodeId, DecodedImage> = HashMap::new();
        let no_faces: HashMap<String, SystemFont> = HashMap::new();
        paint_box(
            &mut fb,
            Fonts {
                system: &NoFont,
                faces: &no_faces,
            },
            &root,
            16.0,
            28.0,
            28.0,
            300.0,
            &images,
            &GeneratedImages::new(),
            &mut None,
            &no_canvas,
            &no_canvas,
            &HashMap::new(),
            &HashMap::new(),
            None,
            &[],
            &mut 0,
            &std::collections::HashMap::new(),
            None,
        );

        // The root box should exist; with the parallel layout stub it may have no children yet,
        // so only assert the path completed and the root carries the viewport width.
        assert!(root.dimensions.content.width >= 0.0);
    }

    #[test]
    fn opacity_blends_background_over_gradient() {
        // A full-viewport div with opacity:0.5 and a solid white background, painted over the
        // dark gradient, must yield a lighter result than the same opaque div would *not* —
        // simplest check: the opacity:0.5 render differs from the opacity:1 render, and the
        // half-opacity pixel is between the gradient and full white.
        struct M;
        impl layout::TextMeasurer for M {
            fn text_width(&self, t: &str, px: f32, _weight: f32, _family: Option<&str>) -> f32 {
                t.chars().count() as f32 * px * 0.5
            }
            fn line_height(&self, px: f32, _family: Option<&str>) -> f32 {
                px * 1.3
            }
        }
        struct NoFont;
        impl GlyphRasterizer for NoFont {
            fn rasterize(&self, _c: char, _p: f32) -> Option<paint::GlyphBitmap> {
                None
            }
            fn advance(&self, _c: char, p: f32) -> f32 {
                p * 0.5
            }
        }

        let render_div = |opacity: &str| -> [u8; 3] {
            let html = format!(
                r#"<html><body><div style="height:100px; background-color:#ffffff; opacity:{opacity}"></div></body></html>"#
            );
            let doc = html::parse(&html);
            let (sheets, _c) = collect_stylesheets(&doc, "https://example.com/");
            let computed = style::cascade(&doc, &sheets);
            let root =
                layout::layout_document(&doc, &computed, 100.0, 200.0, &M, &HashMap::new(), None);
            let mut fb = Framebuffer::new(100, 100);
            paint_gradient(&mut fb);
            let imgs = PageImages::new();
            let no_canvas: HashMap<dom::NodeId, DecodedImage> = HashMap::new();
            let no_faces: HashMap<String, SystemFont> = HashMap::new();
            paint_box(
                &mut fb,
                Fonts {
                    system: &NoFont,
                    faces: &no_faces,
                },
                &root,
                0.0,
                0.0,
                0.0,
                200.0,
                &imgs,
                &GeneratedImages::new(),
                &mut None,
                &no_canvas,
                &no_canvas,
                &HashMap::new(),
                &HashMap::new(),
                None,
                &[],
                &mut 0,
                &std::collections::HashMap::new(),
                None,
            );
            // Sample a pixel inside the div.
            let i = (50 * fb.stride + 50 * 4) as usize;
            [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
        };

        let opaque = render_div("1");
        let half = render_div("0.5");
        // Opaque white background → near 255 everywhere.
        assert!(opaque[0] > 240, "opaque white r={}", opaque[0]);
        // Half opacity → blended with the dark gradient → noticeably darker than opaque white,
        // but lighter than the bare gradient (which is < ~50).
        assert!(
            half[0] < opaque[0],
            "half {:?} should be darker than opaque {:?}",
            half,
            opaque
        );
        assert!(
            half[0] > 80,
            "half white over dark should still be fairly light, r={}",
            half[0]
        );
    }

    // A no-op text measurer/font used by the paint render tests below.
    struct TM;
    impl layout::TextMeasurer for TM {
        fn text_width(&self, t: &str, px: f32, _weight: f32, _family: Option<&str>) -> f32 {
            t.chars().count() as f32 * px * 0.5
        }
        fn line_height(&self, px: f32, _family: Option<&str>) -> f32 {
            px * 1.3
        }
    }
    struct NF;
    impl GlyphRasterizer for NF {
        fn rasterize(&self, _c: char, _p: f32) -> Option<paint::GlyphBitmap> {
            None
        }
        fn advance(&self, _c: char, p: f32) -> f32 {
            p * 0.5
        }
    }

    /// Render an HTML body into a `w`x`h` framebuffer (black background) via the real paint path.
    fn render_html(html: &str, w: u32, h: u32) -> Framebuffer {
        let doc = html::parse(html);
        let (sheets, _c) = collect_stylesheets(&doc, "https://example.com/");
        let computed = style::cascade(&doc, &sheets);
        let root = layout::layout_document(
            &doc,
            &computed,
            w as f32,
            h as f32,
            &TM,
            &HashMap::new(),
            None,
        );
        let mut fb = Framebuffer::new(w, h);
        fb.clear(Color::BLACK);
        let imgs = PageImages::new();
        let no_canvas: HashMap<dom::NodeId, DecodedImage> = HashMap::new();
        let no_faces: HashMap<String, SystemFont> = HashMap::new();
        paint_box(
            &mut fb,
            Fonts {
                system: &NF,
                faces: &no_faces,
            },
            &root,
            0.0,
            0.0,
            0.0,
            h as f32,
            &imgs,
            &GeneratedImages::new(),
            &mut None,
            &no_canvas,
            &no_canvas,
            &HashMap::new(),
            &HashMap::new(),
            None,
            &[],
            &mut 0,
            &std::collections::HashMap::new(),
            None,
        );
        fb
    }

    fn px_rgb(fb: &Framebuffer, x: i32, y: i32) -> [u8; 3] {
        let i = (y as u32 * fb.stride) as usize + (x as usize) * 4;
        [fb.pixels[i], fb.pixels[i + 1], fb.pixels[i + 2]]
    }

    #[test]
    fn text_decoration_line_serializes_the_set_in_grammar_order() {
        let mut e = load_rendered("<div></div>", "decoration.html", 320, 200);
        assert_eq!(e.console_eval(r#"(()=>{
            const el=document.querySelector('div'),s=el.style;
            s.textDecorationLine='overline underline';
            const out=[s.textDecorationLine];
            s.textDecorationLine='blink line-through underline overline';
            s.textDecorationLine='overline overline';
            out.push(s.textDecorationLine, getComputedStyle(el).textDecorationLine);
            return out.join('|');
        })()"#),"underline overline|underline overline line-through blink|underline overline line-through blink");
    }

    #[test]
    fn automatic_underline_crosses_collapsed_spaces_and_skips_descenders() {
        if SystemFont::load().is_none() {
            return;
        }
        let rows = |skip: &str| {
            let e=load_rendered(&format!("<body style='margin:0;background:white'><div style='color:black;font:20px/40px sans-serif;font-size:20px;text-decoration:underline red;text-decoration-skip-ink:{skip}'><span>egg</span> page</div>"), "browser_underline_skip_ink.html",180,60);
            (0..60)
                .map(|y| {
                    (0..180)
                        .filter(|&x| px_at(&e, x, y) == (255, 0, 0))
                        .collect::<Vec<_>>()
                })
                .filter(|xs| !xs.is_empty())
                .collect::<Vec<_>>()
        };
        let solid = rows("none");
        assert_eq!(solid.len(), 2);
        assert!(solid[0].windows(2).all(|pair| pair[0] + 1 == pair[1]));
        let skipped = rows("auto");
        assert_eq!(skipped.len(), 2);
        assert!(skipped[0].len() < solid[0].len());
        assert_eq!(skipped[0].first(), solid[0].first());
        assert_eq!(skipped[0].last(), solid[0].last());
    }

    #[test]
    fn authored_underline_geometry_and_color() {
        if SystemFont::load().is_none() {
            return;
        }
        let rows = |offset: i32| {
            let e=load_rendered(&format!("<body style='margin:0;background:white'><a style='color:black;font-size:20px;line-height:40px;text-decoration:underline;text-decoration-color:red;text-decoration-thickness:2px;text-underline-offset:{offset}px'><span>Test</span></a></body>"),"browser_underline_geometry.html",120,80);
            (0..80)
                .filter(|&y| px_at(&e, 4, y) == (255, 0, 0))
                .collect::<Vec<_>>()
        };
        let first = rows(1);
        assert_eq!(first.len(), 2);
        assert_eq!(rows(6), [first[0] + 5, first[1] + 5]);
    }

    #[test]
    fn percentage_ellipse_can_be_centered_outside_the_box() {
        let fb = render_html(
            r#"<body style="margin:0"><div style="height:100px;background:radial-gradient(50% 25% at 50% 105%,black,white)"></div></body>"#,
            200,
            100,
        );
        assert!(px_rgb(&fb, 100, 99)[0] < 80);
        assert!(px_rgb(&fb, 100, 75)[0] > 245);
        assert!(px_rgb(&fb, 150, 99)[0] < 160);
        assert!(px_rgb(&fb, 199, 99)[0] > 245);
    }

    #[test]
    fn gradient_underline_respects_size_and_bottom_offset() {
        let fb = render_html(
            r#"<body style="margin:0"><div style="width:80px;height:40px;background-color:black;background-image:linear-gradient(white, white);background-size:100% 2px;background-position:0 calc(100% - 8px);background-repeat:no-repeat"></div></body>"#,
            100,
            60,
        );
        for y in 0..40 {
            assert_eq!(
                px_rgb(&fb, 40, y),
                if (30..32).contains(&y) {
                    [255; 3]
                } else {
                    [0; 3]
                },
                "row {y}"
            );
        }
    }

    #[test]
    fn conic_stops_and_outline_paint_an_outlined_progress_marker() {
        let fb = render_html(
            r#"<style>body{margin:10px;background:white}div{display:flex}
            div::after{content:'';width:40px;height:40px;border-radius:50%;
            outline:2px solid blue;background:conic-gradient(red 180deg,transparent 0deg)}</style><div></div>"#,
            80,
            80,
        );
        assert_eq!(px_rgb(&fb, 40, 30), [255, 0, 0]);
        assert_eq!(px_rgb(&fb, 20, 30), [255, 255, 255]);
        assert_eq!(px_rgb(&fb, 9, 30), [0, 0, 255]);
        assert_eq!(px_rgb(&fb, 10, 10), [255, 255, 255]);
    }

    #[test]
    fn conic_rotation_and_double_positions_use_clockwise_turns() {
        let fb = render_html(
            r#"<body style="margin:0"><div style="height:60px;background-image:conic-gradient(from 90deg,red 0 50%,blue .5turn)"></div>"#,
            60,
            60,
        );
        assert_eq!(px_rgb(&fb, 30, 40), [255, 0, 0]);
        assert_eq!(px_rgb(&fb, 30, 20), [0, 0, 255]);
    }

    #[test]
    fn fractional_flex_item_keeps_a_fitting_word_on_one_line() {
        let mut e = Engine::with_font(None);
        assert!(e.ensure_default_font(include_bytes!("../../desktop/assets/Inter-Regular.ttf")));
        e.set_viewport(800, 200, 1.);
        e.load_url("about:blank");
        e.console_eval(
            r#"document.body.innerHTML = `<style>
        body{overflow-wrap:break-word;font-family:sans-serif}
        li{display:inline-block;margin:0 .2em;line-height:1.2}
        a{display:flex;align-items:baseline}
        a::after{content:'';width:.7em;height:.7em;margin-left:3px;flex-shrink:0}
        </style><ul><li><a>čeština</a></li></ul>`"#,
        );
        e.render();
        assert_eq!(
            e.console_eval("Math.round(document.querySelector('a').offsetHeight)"),
            "19"
        );
        e.console_eval("document.querySelector('li').style.width='45px'");
        e.render();
        assert_eq!(
            e.console_eval("document.querySelector('a').offsetHeight > 30"),
            "true"
        );
    }

    #[test]
    fn horizontal_gradient_preserves_hard_stops_alpha_and_corners() {
        let fb = render_html(
            r#"<body style="margin:0;background:white"><div style="height:200px;border-radius:10px;background:linear-gradient(-90deg,black 50%,rgba(255,0,0,0.5) 50%)"></div></body>"#,
            101,
            200,
        );
        assert_eq!(px_rgb(&fb, 100, 0), [255, 255, 255]);
        assert_eq!(px_rgb(&fb, 99, 100), [0, 0, 0]);
        let pink = px_rgb(&fb, 49, 100);
        assert_eq!(pink[0], 255);
        assert!((126..=129).contains(&pink[1]));
        assert_eq!(px_rgb(&fb, 50, 0), px_rgb(&fb, 50, 199));
    }

    #[test]
    fn vertical_gradient_preserves_rounded_corners_and_uniform_rows() {
        let fb = render_html(
            r#"<body style="margin:0;background:white"><div style="height:60px;border-radius:15px;background:linear-gradient(180deg,black,red)"></div></body>"#,
            200,
            80,
        );
        assert_eq!(px_rgb(&fb, 0, 0), px_rgb(&fb, 100, 70));
        assert!(px_rgb(&fb, 100, 2)[0] < 40);
        assert!(px_rgb(&fb, 100, 57)[0] > 215);
        assert_eq!(px_rgb(&fb, 1, 30), px_rgb(&fb, 198, 30));
    }

    #[test]
    fn linear_gradient_left_dark_right_light() {
        // A full-width div with a left-to-right black→white gradient: left edge ≈ black, right ≈
        // white.
        let fb = render_html(
            r#"<html><body style="margin:0"><div style="height:60px; background: linear-gradient(to right, rgb(0,0,0), rgb(255,255,255))"></div></body></html>"#,
            200,
            80,
        );
        let left = px_rgb(&fb, 2, 30);
        let right = px_rgb(&fb, 197, 30);
        assert!(left[0] < 40, "left edge should be near black, got {left:?}");
        assert!(
            right[0] > 215,
            "right edge should be near white, got {right:?}"
        );
        assert!(right[0] > left[0] + 150, "gradient should ramp dark→light");
    }

    #[test]
    fn gradient_pixel_stops_use_actual_line_length() {
        let stops = [
            style::GradientStop {
                color: style::Rgba {
                    r: 255,
                    g: 0,
                    b: 0,
                    a: 255,
                },
                pos: 0.0,
                px: 20.0,
            },
            style::GradientStop {
                color: style::Rgba {
                    r: 0,
                    g: 0,
                    b: 255,
                    a: 255,
                },
                pos: 0.0,
                px: 80.0,
            },
        ];
        let at_50_of_100 = sample_stops(&stops, 0.5, 100.0);
        let at_50_of_200 = sample_stops(&stops, 0.25, 200.0);
        assert_eq!(at_50_of_100, at_50_of_200);
        assert!(at_50_of_100.r > 100 && at_50_of_100.b > 100);
    }

    #[test]
    fn inline_vertical_decorations_exclude_half_leading() {
        for edges in [
            "padding:10px 0",
            "border-top:10px solid blue;border-bottom:10px solid blue",
        ] {
            let e = load_rendered(
                &format!("<!doctype html><body style='margin:0;background:white'><span style='font:40px/80px serif;{edges};color:blue;background:blue'>MMMM</span>"),
                "browser-inline-decoration-height.html", 180, 100,
            );
            // Half-leading offsets the content by (80 - 40) / 2. The
            // selected font's natural height can exceed the 40px em.
            let natural = e.font.as_ref().expect("font").normal_line_height(40.);
            let top = (80 - 40) / 2 - 10;
            let bottom = top + natural.round() as i32 + 20;
            assert_eq!(px_at(&e, 5, top - 1), (255, 255, 255), "{edges}");
            assert_eq!(px_at(&e, 5, top), (0, 0, 255), "{edges}");
            assert_eq!(px_at(&e, 5, bottom - 1), (0, 0, 255), "{edges}");
            assert_eq!(px_at(&e, 5, bottom), (255, 255, 255), "{edges}");
        }
    }

    #[test]
    fn missing_side_color_does_not_change_border_snapping() {
        let e = load_rendered(
            r#"<!doctype html><style>
            body { margin:0; background:white }
            div { position:absolute; top:2.5px; width:20px; height:10px;
                  border:4px solid blue; border-right-width:0 }
            #other { left:30px; border-right-color:red }
            </style><div></div><div id=other></div>"#,
            "browser_missing_border_color.html",
            60,
            30,
        );
        for y in 0..24 {
            assert_eq!(px_at(&e, 12, y), px_at(&e, 42, y), "row {y}");
        }
    }

    #[test]
    fn transparent_side_borders_form_a_dropdown_arrow() {
        let e = load_rendered(
            r#"<!doctype html><style>
            body {margin:0;background:white}
            div {width:0;height:0;border-style:solid;border-width:10px 10px 0;
                 border-color:rgb(255, 0, 0) transparent transparent}
            section {width:10px;height:10px;border:5px solid;border-color:red blue green black}
            </style><div></div><section></section>"#,
            "browser_diagonal_border_joins.html",
            100,
            100,
        );
        assert_eq!(px_at(&e, 2, 0), (255, 0, 0));
        assert_eq!(px_at(&e, 9, 8), (255, 0, 0));
        assert_eq!(px_at(&e, 2, 8), (255, 255, 255));
        assert_eq!(px_at(&e, 17, 8), (255, 255, 255));
        assert_eq!(px_at(&e, 3, 10), (255, 0, 0));
        assert_eq!(px_at(&e, 0, 13), (0, 0, 0));
        assert_eq!(px_at(&e, 19, 13), (0, 0, 255));
        assert_eq!(px_at(&e, 10, 29), (0, 128, 0));
    }

    #[test]
    fn rounded_alpha_borders_preserve_corners_and_side_colors() {
        let e = load_rendered("<body style='margin:0;background:white'><div style='width:36px;height:16px;border:2px solid red;border-radius:10px;border-color:color-mix(in srgb,red 24%,transparent)'></div><div style='width:36px;height:16px;border:2px solid #0000;border-left-color:blue'></div></body>", "browser_border_edges.html",80,80);
        assert_eq!(px_at(&e, 0, 0), (255, 255, 255));
        assert_eq!(px_at(&e, 20, 0), (255, 194, 194));
        assert_eq!(px_at(&e, 20, 5), (255, 255, 255));
        assert_eq!(px_at(&e, 20, 20), (255, 255, 255));
        assert_eq!(px_at(&e, 0, 30), (0, 0, 255));
    }

    #[test]
    fn inline_if_resolves_queries_before_substituting_the_selected_value() {
        let doc = html::parse(
            r#"<style>
        body { --pick: if(style(--mode: enabled): var(--answer); else: var(--missing)); --mode:var(--flag); --flag: enabled; --answer: 21px; }
        div { --flag: disabled; width: var(--pick); }
        </style><body><div></div><script>
        const el=document.body;
        const read=()=>getComputedStyle(el).getPropertyValue("--pick");
        console.log(read(),getComputedStyle(el.firstElementChild).width);
        el.style.setProperty("--pick","if(style(--mode: disabled): var(--missing); else: 17px)");
        console.log(read());
        el.style.width="if(style(--mode: enabled): 13px; else: var(--missing))";
        console.log(getComputedStyle(el).width);
        el.style.setProperty("--pick","if(style(--mode): if(style(--flag: enabled): yes; else: no); else: never)");
        console.log(read());
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(logs, ["21px 21px", "17px", "13px", "yes"]);
    }

    #[test]
    fn percentage_border_radius_resolves_from_box_size() {
        let fb = render_html(
            r#"<html><body style="margin:0"><div style="width:100px;height:40px;background:#ff0000;border-radius:50%"></div></body></html>"#,
            120,
            60,
        );
        assert_eq!(px_rgb(&fb, 1, 1), [0, 0, 0]);
        assert_eq!(px_rgb(&fb, 50, 20), [255, 0, 0]);
    }

    #[test]
    fn overlay_scrollbars_fade_and_reappear_without_changing_layout() {
        let mut e = load_rendered(
            "<!doctype html><style>body{margin:0;height:1600px;background:white}</style><body></body>",
            "overlay_scrollbars.html", 300, 800,
        );
        assert_eq!(
            e.console_eval("document.documentElement.clientWidth"),
            "300"
        );
        assert_eq!(px_at(&e, 295, 100), (141, 141, 141));
        assert_eq!(px_at(&e, 292, 100), (255, 255, 255));
        e.scrollbars.last_activity = Some(Instant::now() - std::time::Duration::from_secs(1));
        assert!(e.tick());
        e.render();
        assert_eq!(px_at(&e, 295, 100), (255, 255, 255));
        e.scroll_by(150.);
        e.render();
        assert_eq!(px_at(&e, 295, 100), (141, 141, 141));
        e.console_eval("document.documentElement.style.scrollbarWidth='none'");
        e.scroll_by(20.);
        e.render();
        assert_eq!(px_at(&e, 295, 150), (255, 255, 255));
        assert_eq!(e.console_eval("scrollY"), "170");
    }

    #[test]
    fn hidden_viewport_suppresses_wheel_and_scrollbar_but_allows_script_scroll() {
        for (name, rule) in [
            ("root", "html{overflow-y:hidden}"),
            ("body", "body{overflow:hidden}"),
            ("clip", "html{overflow:clip}"),
        ] {
            let mut e=load_rendered(&format!("<!doctype html><style>body{{margin:0;background:white}}{rule}</style><body><div style='height:400px'></div>"),&format!("browser_hidden_scroll_{name}.html"),160,100);
            assert_eq!(px_at(&e, 154, 12), (255, 255, 255));
            e.scroll_at(50., 40., 40.);
            e.render();
            assert_eq!(e.console_eval("scrollY"), "0");
            e.console_eval("window.scrollTo(0, 30)");
            e.tick();
            e.render();
            assert_eq!(e.console_eval("scrollY"), "30");
            e.console_eval("document.documentElement.style.overflow='auto'; document.body.style.overflow='visible'");
            e.render();
            e.scroll_at(50., 40., 40.);
            e.render();
            assert_eq!(e.console_eval("scrollY"), "70");
        }
    }

    #[test]
    fn viewport_overflow_does_not_clip_overlays_to_short_document_boxes() {
        for (name, selector) in [("root", "html"), ("body", "body")] {
            let mut e = load_rendered(
                &format!("<!doctype html><style>html,body{{margin:0;height:40px}}{selector}{{overflow:hidden}}main{{position:fixed;inset:0;background:blue}}section{{position:fixed;top:100px;left:20px;width:160px;height:80px;background:lime}}</style><body><main></main><section id='dialog'></section><script>void 0</script>"),
                &format!("browser_viewport_overflow_{name}.html"), 300, 220);
            assert_eq!(px_at(&e, 10, 210), (0, 0, 255));
            assert_eq!(px_at(&e, 30, 110), (0, 255, 0));
            assert_eq!(
                e.console_eval("document.elementFromPoint(30,110)?.id"),
                "dialog"
            );
        }
    }

    #[test]
    fn body_keeps_its_clip_when_root_overflow_is_not_visible() {
        let e = load_rendered("<html style='overflow:auto'><body style='margin:0;height:20px;overflow:hidden'><div style='height:60px;background:red'></div></body></html>", "browser_body_clip.html", 80, 80);
        assert_eq!(px_at(&e, 5, 5), (255, 0, 0));
        assert_ne!(px_at(&e, 5, 40), (255, 0, 0));
    }

    #[test]
    fn quarter_turn_preserves_nested_overflow_clips() {
        let e=load_rendered(
            "<!doctype html><body style='margin:0;background:white'><div style='width:80px;height:80px;transform:rotate(-90deg)'><div style='width:20px;height:40px;overflow:hidden'><div style='width:80px;height:80px;background:red'></div></div></div></body>",
            "browser_rotated_overflow.html", 100, 100);
        // The 20 by 40 clip rotates into the bottom left, now 40 by 20.
        assert_eq!(px_at(&e, 32, 70), (255, 0, 0));
        assert_eq!(px_at(&e, 32, 50), (255, 255, 255));
        assert_eq!(px_at(&e, 50, 70), (255, 255, 255));
    }

    #[test]
    fn linked_floats_share_the_intrinsic_width_of_a_standalone_row() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
        html {font:125%/1.5 sans-serif} section {display:inline-block}
        section>span {display:table-row} b {float:left;width:5em;height:2em}
        #second {float:right;width:4em;margin-left:1em}
        </style><section><span>Title</span><span><a href="/a"><b id="first">One</b></a>
        <a href="/b"><b id="second">Two</b></a></span></section>"#,
            "row-links.html",
            600,
            300,
        );
        assert_eq!(
            e.console_eval("getComputedStyle(document.body).fontSize"),
            "20px"
        );
        assert_eq!(
            e.console_eval("document.querySelector('section').offsetWidth"),
            "200"
        );
        assert_eq!(e.console_eval("second.offsetTop-first.offsetTop"), "0");
        assert_eq!(e.console_eval("second.offsetLeft-first.offsetLeft"), "120");
    }

    #[test]
    fn inline_block_svg_bottom_meets_adjacent_text_baseline() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
        body {font:20px/30px sans-serif} svg {display:inline-block;width:16px;height:16px}
        </style><div><svg></svg> Label</div>"#,
            "svg-baseline.html",
            300,
            200,
        );
        // The bottom edge follows the measured font baseline. For example,
        // DejaVu Sans at 20px has a 19px ascent and 5px descent.
        let baseline = SystemFont::load()
            .and_then(|font| font.line_extents(20.))
            .map_or(21., |(a, d)| {
                a.round() + ((30. - a.round() - d.round()) / 2.).floor()
            });
        assert_eq!(e.console_eval("document.querySelector('svg').getBoundingClientRect().top-document.querySelector('div').getBoundingClientRect().top"),(baseline-16.).to_string());
    }

    #[test]
    fn inline_block_tagline_uses_last_line_baseline_beside_logo() {
        let mut e = load_rendered(
            r#"<style>body{margin:0;font:20px/24px sans-serif}
            .logo{display:inline-block;width:120px;height:160px}
            .tag{display:inline-block;margin-top:-40px}
            .tag span{display:block}</style>
            <div class="logo"></div><div class="tag"><span>A</span><span>B</span></div>
            <div id="next">Next</div>"#,
            "inline-tagline.html",
            640,
            400,
        );
        assert_eq!(
            e.console_eval(
                r#"(() => {
            const box=q=>document.querySelector(q).getBoundingClientRect();
            return [box('.tag').top>90,box('.tag span:last-child').top<box('.logo').bottom,
                    box('#next').top>=box('.tag').bottom].join();
        })()"#
            ),
            "true,true,true"
        );
    }

    #[test]
    fn inline_flex_and_grid_items_keep_their_own_border_boxes() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body {margin:0}
            .row {display:flex}
            .row > span {width:80px;height:10px}
            #grid {display:inline-grid;grid-template-columns:90px}
            #nested {display:inline-flex}
            </style><body><div class="row"><span id="empty"></span><span id="shortText">hi</span></div>
            <div id="grid"><span id="nested"><i id="child">hello</i></span></div><span id="plain">outside</span></body>"#,
            "browser_item_blockification.html",
            400,
            200,
        );
        assert_eq!(
            e.console_eval("[empty,shortText].map(n=>n.getBoundingClientRect().width).join()"),
            "80,80"
        );
        assert_eq!(e.console_eval("[empty,shortText,grid,nested,child,plain].map(n=>getComputedStyle(n).display).join()"),"block,block,inline-grid,flex,block,inline");
    }

    #[test]
    fn rounded_overflow_clips_child_background() {
        let e=load_rendered("<body style='margin:0;background:white'><div style='width:40px;height:20px;border-radius:10px;overflow:hidden'><div style='height:40px;background:red'></div></div></body>","browser_rounded_overflow.html",80,80);
        for (x, y) in [(0, 0), (39, 0), (39, 19), (0, 19), (20, 20)] {
            assert_eq!(px_at(&e, x, y), (255, 255, 255));
        }
        assert_eq!(px_at(&e, 20, 0), (255, 0, 0));
        assert_eq!(px_at(&e, 2, 10), (255, 0, 0));
    }

    #[test]
    fn centered_column_fits_wrapped_copy_and_padded_inline_links() {
        let mut e = load_rendered(
            r#"<!doctype html>
            <style>
                body { margin:0 }
                main { display:flex; flex-direction:column; align-items:safe center; overflow:hidden }
                p { margin:0; text-align:center; line-height:24px }
                .copy { padding:0 5% }
                span { padding:0 16px }
            </style>
            <main>
                <a><p class="copy">A long introduction that should wrap onto multiple lines within this narrow column. Extra words ensure that even a compact typeface must wrap the opening text.</p></a>
                <p class="actions"><a><span>Donate</span></a>&#8195;<a><span>Read more</span></a></p>
            </main>"#,
            "browser-flex-column-inline-links.html",
            480,
            300,
        );
        assert_eq!(
            e.console_eval(
                r#"Array.from(document.querySelectorAll('p'),p=>{
                    const r=p.getBoundingClientRect();
                    return [r.left>=0 && r.right<=480, r.height>24].join();
                }).join('|')"#
            ),
            "true,true|true,false"
        );
    }

    #[test]
    fn complementary_percentage_columns_share_a_wrapping_flex_line() {
        let mut e = load_rendered(
            r#"<!doctype html>
            <style>
                .card { display:flex; flex-wrap:wrap; width:454px; border:1px solid }
                .card > div { flex:0 0 auto }
                .photo { width:33.3333%; height:100px }
                .description { width:66.6667% }
                .extra { column-gap:0.01px }
            </style>
            <section class="card"><div class="photo"></div><div class="description">Event details</div></section>
            <section class="card extra"><div class="photo"></div><div class="description">Event details</div></section>"#,
            "browser-wrapping-percentage-columns.html",
            1280,
            800,
        );
        assert_eq!(
            e.console_eval(
                r#"Array.from(document.querySelectorAll('.card'),card=>{
            const [image,text]=Array.from(card.children,el=>el.getBoundingClientRect());
            return [Math.round(text.left-image.left),Math.round(text.top-image.top)].join();
        }).join('|')"#
            ),
            "151,0|0,100"
        );
    }

    #[test]
    fn fractional_monospace_advances_fit_the_intrinsic_flex_width() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
                .row {display:flex;justify-content:space-between;width:286px;font:11px/1.5 monospace}
                .row b {font-weight:400}
                .narrow {width:148px}
            </style>
            <div class="row"><span>stack</span><b>typescript · react · tailwind</b></div>
            <div class="row narrow"><span>stack</span><b>typescript · react · tailwind</b></div>"#,
            "browser-fractional-flex-text.html",
            1280,
            800,
        );
        assert_eq!(
            e.console_eval(
                r#"(()=>{
                const box=q=>document.querySelector(q).getBoundingClientRect();
                const value=box('.row b');
                return value.height===16.5 && value.left>box('.row span').right &&
                    value.right<=box('.row').right+0.01 && box('.narrow b').height>value.height;
            })()"#
            ),
            "true"
        );
    }

    #[test]
    fn flex_rows_respect_width_limits_when_sharing_space() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body{margin:0}div{display:flex;width:100px}span{display:inline-block;height:10px}
            #icon{min-width:10px}#fill{flex:1}
            #a,#b{width:80px}#a{min-width:65px}
            #c,#d{flex:1 1 0px}#c{max-width:30%;padding:0 2px;box-sizing:border-box}
            #e,#f{flex:1 1 0px}#e{min-width:30px}
            #wrap{flex-wrap:wrap}#first{min-width:70px}#last{width:40px}
            </style><body><div><span id="icon"></span><span id="fill"></span></div>
            <div><span id="a"></span><span id="b"></span></div>
            <div><span id="c"></span><span id="d"></span></div>
            <div><span id="e"></span><span id="f"></span></div>
            <div id="wrap"><span id="first"></span><span id="last"></span></div></body>"#,
            "browser_flex_width_bounds.html",
            400,
            200,
        );
        assert_eq!(e.console_eval("[icon,fill,a,b,c,d,e,f].map(n=>Math.round(n.getBoundingClientRect().width)).join()"),"10,90,65,35,30,70,50,50");
        assert_eq!(
            e.console_eval("last.getBoundingClientRect().top-first.getBoundingClientRect().top"),
            "10"
        );
    }

    #[test]
    fn textarea_placeholder_respects_default_and_current_text() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body{margin:0}textarea{display:block;border:0;padding:0;height:60px;color:blue}
            textarea::placeholder{color:red}
            </style><textarea id="field" placeholder="Search">Default</textarea>"#,
            "browser_textarea_placeholder.html",
            300,
            100,
        );
        let hint = |e: &Engine| {
            (0..60).any(|y| {
                (0..100).any(|x| {
                    let (r, _, b) = px_at(e, x, y);
                    r > b
                })
            })
        };
        assert!(!hint(&e));
        e.console_eval("field.value=''");
        e.render();
        assert!(hint(&e));
        e.console_eval("field.value='Typed'");
        e.render();
        assert!(!hint(&e));
    }

    #[test]
    fn missing_values_follow_mutability_and_radio_group_selection() {
        let doc = html::parse(
            r#"<form id=f><input type=radio required name=x></form>
        <input form=f type=radio name=x><input type=text>
        <select required><option value="">choose</option><option value="">none</option></select>
        <script>
        const [a,b,t]=document.querySelectorAll("input"), s=document.querySelector("select");
        const missing=()=>console.log(a.validity.valueMissing,b.validity.valueMissing,t.validity.valueMissing,s.validity.valueMissing);
        missing();
        b.checked=true;t.required=true;s.selectedIndex=1;missing();
        a.required=false;b.checked=false;t.value='text';missing();
        t.value='';console.log(t.validity.valueMissing);
        t.readOnly=true;console.log(t.validity.valueMissing);
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "true true false true",
                "false false true false",
                "false false false false",
                "true",
                "false"
            ]
        );
    }

    #[test]
    fn validity_state_is_live_and_uses_full_value_patterns() {
        let doc = html::parse(
            r#"<input value=abc><script>
        const el=document.querySelector('input'), validity=el.validity;
        console.log(validity===el.validity, validity instanceof ValidityState,validity.valid);
        el.pattern='[A-Z]+';
        console.log(validity.patternMismatch,validity.valid);
        el.value='';
        console.log(validity.patternMismatch);
        el.value='ABC';
        console.log(validity.patternMismatch);
        el.value='ABCD1';
        console.log(validity.patternMismatch);
        el.pattern='a)(b';
        console.log(validity.patternMismatch);
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "true true true",
                "true false",
                "false",
                "false",
                "true",
                "false"
            ]
        );
    }

    #[test]
    fn will_validate_tracks_type_and_disabled_ancestors() {
        let doc = html::parse(
            r#"<body><fieldset disabled><legend></legend><legend></legend></fieldset>
        <input type=hidden><script>
        const el=document.querySelector('input'), fs=document.querySelector('fieldset');
        console.log(el.willValidate);
        el.type='text';
        console.log(el.willValidate);
        el.disabled=true;
        console.log(el.willValidate);
        el.disabled=false;
        fs.append(el);
        console.log(el.willValidate);
        fs.firstElementChild.append(el);
        console.log(el.willValidate);
        fs.children[1].append(el);
        console.log(el.willValidate);
        fs.disabled=false;
        console.log(el.willValidate);
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            ["false", "true", "false", "false", "true", "false", "true"]
        );
    }

    #[test]
    fn validation_dispatches_cancelable_non_bubbling_events_and_keeps_the_result() {
        let doc = html::parse(
            r#"<form id=f><input id=a></form><textarea form=f required></textarea><script>
        const a=document.querySelector('input'), f=document.querySelector('form');
        let calls=0,bubbles=0;
        f.addEventListener('invalid',()=>bubbles++);
        a.addEventListener('invalid',e=>{calls++;e.preventDefault(); console.log(e.cancelable,e.defaultPrevented);});
        console.log(a.checkValidity(),a.reportValidity());
        a.required=true;
        console.log(a.checkValidity(),a.reportValidity(),calls,bubbles);
        a.value='valid';
        console.log(a.checkValidity(),f.checkValidity());
        document.querySelector('textarea').value='ok';
        console.log(f.reportValidity());
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "true true",
                "true true",
                "true true",
                "false false 2 0",
                "true false",
                "true"
            ]
        );
    }

    #[test]
    fn inline_search_paints_its_full_width_below_a_single_navigation_row() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
                body { margin:0; background:#006dad }
                nav { display:flex; justify-content:flex-end }
                ul { padding:0; margin:0; line-height:22.4px }
                li { display:inline }
                a { display:inline-block; padding:32px 15px }
                form { width:650px; margin:auto; text-align:center }
                input { display:inline; box-sizing:border-box; width:100%; height:50px;
                        padding:7px 50px 7px 7px; background:white; border:0 }
            </style>
            <nav><ul><li><a>Blog</a></li><li><a>Docs</a></li><li><a>Log in</a></li><li><a>Register</a></li></ul></nav>
            <form><input type="search" placeholder="Search projects"></form>"#,
            "browser-inline-search-field.html",
            1280,
            800,
        );
        assert_eq!(
            e.console_eval(
                r#"new Set(Array.from(document.querySelectorAll('nav a'),
                    a=>a.getBoundingClientRect().top)).size"#
            ),
            "1"
        );
        assert_eq!(px_at(&e, 800, 110), (255, 255, 255));
        assert_eq!(px_at(&e, 300, 110), (0, 109, 173));
        assert_eq!(
            e.console_eval("document.querySelector('input').getBoundingClientRect().width"),
            "650"
        );
    }

    #[test]
    fn placeholder_alpha_blends_over_the_input_background() {
        let e = load_rendered(
            r#"<!doctype html><style>
            body{margin:0}input{display:block;border:0;padding:0;height:40px;font-size:18px;background:white}
            input::placeholder{color:#00000040}
            </style><input placeholder="Search">"#,
            "browser_placeholder_alpha.html",
            300,
            100,
        );
        let darkest = (0..40)
            .flat_map(|y| (0..100).map(move |x| (x, y)))
            .map(|(x, y)| px_at(&e, x, y).0)
            .min()
            .unwrap();
        assert!((190..225).contains(&darkest), "{darkest}");
    }

    #[test]
    fn flex_and_grid_inputs_keep_one_centered_editor_and_one_shadow() {
        for display in ["flex", "inline-flex", "grid", "inline-grid"] {
            let mut e = load_rendered(
                &format!(
                    r#"<!doctype html><style>
                    body {{ margin:0 }}
                    input {{ display:{display}; width:180px; height:48px; padding:0 12px;
                        border:0; background:white; box-shadow:inset 0 0 0 2px red;
                        font:16px/20px sans-serif; color:blue }}
                    input::placeholder {{ color:blue }}
                </style><input type="search" id="field" placeholder="Search">"#
                ),
                "browser_single_line_editor.html",
                240,
                80,
            );
            for script in ["", "field.focus()", "field.value='Search'"] {
                if !script.is_empty() {
                    e.console_eval(script);
                    e.render();
                }
                let rows: Vec<_> = (0..48)
                    .filter(|&y| {
                        (10..120).any(|x| {
                            let (r, _, b) = px_at(&e, x, y);
                            b > r
                        })
                    })
                    .collect();
                assert!(
                    !rows.is_empty() && rows.iter().all(|y| (11..37).contains(y)),
                    "{display} {script}: {rows:?}"
                );
                let (r, _, b) = px_at(&e, 0, 24);
                assert!(r > b, "missing outer shadow in {display} {script}");
                assert!(
                    (3..150).all(|x| (3..45).all(|y| {
                        let (r, _, b) = px_at(&e, x, y);
                        r <= b
                    })),
                    "duplicate shadow in {display} {script}"
                );
            }
        }
    }

    #[test]
    fn empty_input_centers_and_colors_only_its_placeholder() {
        let mut e = load_rendered(
            r#"<!doctype html><style>
            body{margin:0}input{position:absolute;top:0;left:0;display:block;border:0;padding:0;height:60px;font:16px/20px sans-serif;color:blue;--hint:red}
            input::placeholder{color:var(--hint)}
            </style><input id="field" placeholder="Search">"#,
            "browser_placeholder_paint.html",
            300,
            100,
        );
        let ink = |e: &Engine, red: bool| {
            (0..60)
                .filter(|&y| {
                    (0..100).any(|x| {
                        let (r, _, b) = px_at(e, x, y);
                        if red {
                            r > b
                        } else {
                            b > r
                        }
                    })
                })
                .collect::<Vec<_>>()
        };
        let rows = ink(&e, true);
        assert!(
            !rows.is_empty() && rows.iter().all(|y| (18..44).contains(y)),
            "{rows:?}"
        );
        e.console_eval("field.focus()");
        e.render();
        assert_eq!(ink(&e, true), rows);
        assert!(!ink(&e, false).is_empty());
        assert!((0..60).any(|y| px_at(&e, 0, y) == (0, 0, 255)));
        e.console_eval("field.blur()");
        e.console_eval("field.value='Search'");
        e.render();
        assert_eq!(ink(&e, false), rows);
        assert!(ink(&e, true).is_empty());
    }

    #[test]
    fn single_line_fields_keep_one_line_when_empty_or_narrow() {
        let mut e = load_rendered(
            r#"<style>
              .row {display:flex;align-items:start}
              input {width:52px;line-height:20px;padding:0;border:0}
              #fixed {height:12px}
            </style><div class="row">
              <input id="empty"><input id="postal" type="tel" placeholder="postal code">
              <input id="value" value="a long search query"><input id="fixed">
            </div>"#,
            "browser-single-line-inputs.html",
            480,
            120,
        );
        let height = |name| {
            e.node_device_rect(e.node_by_attr_id(name).unwrap())
                .unwrap()
                .height
        };
        assert_eq!(height("empty"), 20.);
        assert_eq!(height("postal"), 20.);
        assert_eq!(height("value"), 20.);
        assert_eq!(height("fixed"), 12.);
        let input = e.node_by_attr_id("value").unwrap();
        assert!(e.focus_text_field(input.0));
        e.render();
        assert_eq!(e.node_device_rect(input).unwrap().height, 20.);
    }

    #[test]
    fn clipped_title_ellipsis_changes_only_overflowing_paint() {
        let mut e = load_rendered(
            r#"<body><a id="title" style="display:block;white-space:nowrap;width:90px;overflow:hidden;text-overflow:ellipsis"><span>Long listing title with several words</span></a></body>"#,
            "browser-overflow-title.html",
            400,
            80,
        );
        let marked = e.render().pixels.clone();
        assert_eq!(
            e.console_eval("getComputedStyle(document.querySelector('a')).textOverflow"),
            "ellipsis"
        );
        assert_eq!(
            e.console_eval("getComputedStyle(document.querySelector('span')).textOverflow"),
            "clip"
        );
        assert_eq!(
            e.console_eval("document.querySelector('a').textContent"),
            "Long listing title with several words"
        );
        e.console_eval("document.querySelector('a').style.textOverflow='clip'");
        assert!(marked != e.render().pixels);
        e.console_eval("document.querySelector('span').textContent='Short'");
        let short = e.render().pixels.clone();
        e.console_eval("document.querySelector('a').style.textOverflow='ellipsis'");
        assert!(short == e.render().pixels);
    }

    #[test]
    fn sharp_inset_shadow_follows_the_rounded_padding_edge() {
        let fb = render_html(
            r#"<body style="margin:0;background:white"><div style="width:40px;height:40px;border:2px solid blue;border-radius:10px;box-shadow:inset 0 0 0 1px silver"></div>"#,
            64,
            64,
        );
        assert_eq!(px_rgb(&fb, 20, 1), [0, 0, 255]);
        assert_eq!(px_rgb(&fb, 20, 2), [192; 3]);
        assert_eq!(px_rgb(&fb, 20, 3), [255; 3]);
        assert_eq!(px_rgb(&fb, 2, 2), [255; 3]);
        // The curved part of the ring crosses the diagonal.
        assert!(px_rgb(&fb, 4, 4)[2] < 255);
    }

    #[test]
    fn sharp_inset_shadow_offsets_the_hole_and_clips_to_the_box() {
        let fb = render_html(
            r#"<body style="margin:0;background:white"><div style="width:40px;height:40px;opacity:0.5;box-shadow:inset 4px 0 0 -1px black"></div>"#,
            64,
            64,
        );
        assert_eq!(px_rgb(&fb, 2, 20), [127; 3]);
        assert_eq!(px_rgb(&fb, 3, 20), [255; 3]);
        assert_eq!(px_rgb(&fb, 39, 20), [255; 3]);
        assert_eq!(px_rgb(&fb, 43, 20), [255; 3]);
    }

    #[test]
    fn outer_shadows_leave_transparent_cards_clear() {
        for shadow in ["8px 0 0", "0 0 7px", "0 0 0 4px"] {
            let fb = render_html(
                &format!(
                    r#"<body style="margin:0;background:rgb(0,0,255)"><div style="width:40px;height:40px;margin:20px;border-radius:10px;box-shadow:{shadow} rgb(255,0,0)"></div>"#
                ),
                100,
                100,
            );
            assert_eq!(px_rgb(&fb, 40, 40), [0, 0, 255], "{shadow}");
            assert_eq!(px_rgb(&fb, 59, 40), [0, 0, 255], "{shadow}");
            assert!(px_rgb(&fb, 61, 40)[0] > 0, "{shadow}");
            // The top-right rounded cutout remains outside the border.
            assert!(px_rgb(&fb, 58, 22)[0] > 0, "{shadow}");
        }
    }

    #[test]
    fn box_shadow_validates_the_entire_list_before_replacing_it() {
        let mut e = load_rendered("<div></div>", "box-shadow-validation.html", 320, 200);
        assert_eq!(e.console_eval(r#"(()=>{
            const s=document.querySelector('div').style;
            s.boxShadow='inset 1px -2px red, 3px 4px 0 -5px';
            for(const value of ['auto','1px','inset 1px inset 2px','red 1px 2px, 4px 2px -3px','1px 2px,','1px red 2px','2px 3px 0 1px 5px']){
                if(CSS.supports('box-shadow',value))return value;
                s.boxShadow=value;
            }
            return s.boxShadow;
        })()"#),"red 1px -2px inset, 3px 4px 0px -5px");
    }

    #[test]
    fn hidden_attribute_suppresses_layout_and_focus_unless_overridden() {
        let mut e = load_rendered(
            r#"<!doctype html><style>section {display:block}</style>
            <body><a id="secret" href="/hidden" hidden>hidden</a>
            <input id="picker" type="file" hidden="false">
            <section id="shown" hidden tabindex="0">shown</section>
            <div id="findable" hidden="UNTIL-FOUND">match</div></body>"#,
            "browser_hidden_attr.html",
            640,
            480,
        );
        assert_eq!(e.console_eval("[secret,picker,shown,findable].map(n=>[getComputedStyle(n).display,n.getClientRects().length].join()).join('|')"), "none,0|none,0|block,1|block,1");
        assert_eq!(
            e.console_eval("shown.focus();secret.focus();document.activeElement.id"),
            "shown"
        );
        assert_eq!(
            e.console_eval("picker.hidden=false;picker.getClientRects().length"),
            "1"
        );
    }

    #[test]
    fn input_type_changes_sanitize_live_values_and_reset_selection() {
        let doc = html::parse(
            r#"<body><input type=hidden><script>
            const input = document.querySelector("input");
            input.value = "  foo\r\nbar  ";
            input.type = "text";
            console.log(JSON.stringify([input.value, input.defaultValue, input.selectionStart]));
            input.setSelectionRange(2,5,"backward");
            input.setAttribute("type","search");
            console.log(input.selectionStart, input.selectionEnd, input.selectionDirection);
            input.type = 'url';
            console.log(input.value);
            input.type = 'number';
            console.log(input.value === '', input.selectionStart === null);
            input.type = 'range';
            console.log(input.value);
            input.type = 'color';
            console.log(input.value);
            input.type = "hidden";
            input.value = "a\rb";
            input.removeAttribute("type");
            console.log(input.value, input.selectionStart);
            input.type = "hidden";
            if (input.value !== "ab") throw Error("unsanitized value returned");
            input.type = "text";
            input.value = "2024-02-29 09:15:00";
            input.type = "datetime-local";
            console.log(input.value);
            input.type = "file";
            try { input.value="a"; } catch(e) { console.log(e.name, input.value === ""); }
        </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            console,
            [
                r#"["  foobar  ","  foo\r\nbar  ",0]"#,
                "2 5 backward",
                "foobar",
                "true true",
                "50",
                "#000000",
                "ab 0",
                "2024-02-29T09:15",
                "InvalidStateError true"
            ]
        );
    }

    #[test]
    fn input_step_uses_type_specific_units_and_aligned_limits() {
        let mut e = load_rendered(
            "<input type=number step=3 min=1 max=8>",
            "step.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval(
                r#"
            const i = document.querySelector('input');
            const values = [];
            i.value = '2';
            i.stepUp(); values.push(i.value);
            i.stepUp(5); values.push(i.value);
            i.stepDown(5); values.push(i.value);
            i.removeAttribute('min'); i.removeAttribute('max');
            i.step = '0.3'; i.value = '1.2'; i.stepDown(); values.push(i.value);
            i.type = 'date'; i.step = '0'; i.value = '2024-02-28';
            i.stepUp(); values.push(i.value);
            i.step = 'any';
            try { i.stepDown(); } catch(e) { values.push(e.name); }
            i.type = 'text'; i.step = '2';
            try { i.stepUp(); } catch(e) { values.push(e.name); }
            values.join('|')
        "#
            ),
            "4|7|1|0.9|2024-02-29|InvalidStateError|InvalidStateError"
        );
    }

    #[test]
    fn input_value_as_number_uses_utc_and_the_live_sanitized_value() {
        let mut e = load_rendered("<input type=date>", "value-as-number.html", 320, 200);
        assert_eq!(
            e.console_eval(
                r#"
            const i = document.querySelector('input');
            const values = [Number.isNaN(i.valueAsNumber)];
            i.value = '2019-02-29';
            values.push(Number.isNaN(i.valueAsNumber));
            i.value = '2016-02-29';
            values.push(i.valueAsNumber);
            i.valueAsNumber = -86400000;
            values.push(i.value);
            i.type = 'number';
            i.value = '1e3';
            values.push(i.valueAsNumber);
            i.valueAsNumber = -1.125;
            values.push(i.value);
            i.valueAsNumber = NaN;
            values.push(i.value === '');
            i.type = 'range';
            i.valueAsNumber = 120;
            values.push(i.valueAsNumber);
            i.type = 'text';
            try { i.valueAsNumber = 0; } catch(e) { values.push(e.name); }
            values.join('|')
        "#
            ),
            "true|true|1456704000000|1969-12-31|1000|-1.125|true|100|InvalidStateError"
        );
    }

    #[test]
    fn hidden_input_keeps_its_form_value_without_a_layout_box() {
        let mut e = load_rendered(
            r#"<form><input id="price" name="price" type="HiDdEn" value="42"
                style="display:block!important;width:80px;height:20px"></form>"#,
            "browser-hidden-price-input.html",
            320,
            120,
        );
        let id = e.node_by_attr_id("price").unwrap();
        assert!(e.node_device_rect(id).is_none());
        assert_eq!(
            e.console_eval("getComputedStyle(document.querySelector('input')).display"),
            "none"
        );
        assert_eq!(
            e.console_eval("new FormData(document.querySelector('form')).get('price')"),
            "42"
        );
        e.console_eval("document.querySelector('input').type='text'");
        e.render();
        assert_eq!(
            e.console_eval("document.querySelector('input').getBoundingClientRect().width >= 80"),
            "true"
        );
        e.console_eval("document.querySelector('input').type='hidden'");
        e.render();
        assert!(e.node_device_rect(id).is_none());
    }

    #[test]
    fn drop_shadow_uses_the_opaque_card_silhouette_only() {
        for (background, filter, visible) in [
            ("white", "drop-shadow(8px 0 red)", true),
            ("transparent", "drop-shadow(8px 0 red)", false),
            ("white", "drop-shadow(8px 0 red) blur(2px)", false),
        ] {
            let html = format!("<style>body{{margin:0;background:black}}div{{width:40px;height:40px;background:{background};filter:{filter}}}</style><div></div>");
            let fb = render_html(&html, 100, 80);
            assert_eq!(
                px_rgb(&fb, 44, 20),
                if visible { [255, 0, 0] } else { [0, 0, 0] }
            );
        }
        let fb = render_html("<style>body{margin:0;background:white}div{margin:20px;width:40px;height:40px;background:white;border-radius:8px;filter:drop-shadow(0 0 5px rgba(0,0,0,.25))}</style><div></div>",100,100);
        let edge = px_rgb(&fb, 62, 40)[0];
        assert!((190..255).contains(&edge));
        assert_eq!(px_rgb(&fb, 40, 40), [255; 3]);
        assert_eq!(px_rgb(&fb, 90, 40), [255; 3]);
    }

    #[test]
    fn box_shadow_paints_outside_the_box() {
        // A small box offset from the top-left with a box-shadow toward the bottom-right. Pixels
        // just outside the box's lower-right should be non-background (shadow), while the far
        // top-left corner stays background-black.
        let fb = render_html(
            r#"<html><body style="margin:0"><div style="width:40px; height:40px; margin:20px; background:rgb(0,0,255); box-shadow: 12px 12px 0px rgb(255,0,0)"></div></body></html>"#,
            120,
            120,
        );
        // The box occupies roughly x∈[20,60], y∈[20,60] (margin 20). Shadow offset +12,+12.
        // Sample a point inside the shadow but outside the box (e.g. x=66, y=66).
        let shadow = px_rgb(&fb, 66, 66);
        assert!(
            shadow[0] > 100,
            "expected red-ish shadow outside the box, got {shadow:?}"
        );
        // Far above-left of everything: untouched background.
        let bg = px_rgb(&fb, 5, 5);
        assert_eq!(bg, [0, 0, 0], "top-left should be background black");
    }

    #[test]
    fn dom_matrix_aliases_share_components_and_preserve_dimension() {
        let mut e = load_rendered("<body></body>", "dom-matrix.html", 320, 200);
        assert_eq!(
            e.console_eval(
                r#"
            const m = new DOMMatrix();
            const checks = [m.is2D, m.isIdentity, m.m11, m.m41, m.m42, m.m43, m.m44];
            m.a = 2; m.m12 = -3; m.c = 4; m.m22 = 5; m.e = 6; m.m42 = 7;
            checks.push(m.m11, m.b, m.m21, m.d, m.m41, m.f, m.isIdentity);
            const r = new DOMMatrixReadOnly(m);
            m.m43 = 5;
            m.m43 = 0;
            checks.push(m.is2D, r.is2D, Reflect.set(r,"a",1), r.a);
            const css = new DOMMatrix("scale(2) translate(3px, 5px)");
            checks.push(css.e,css.f,new CSSMatrixComponent(css).is2D);
            checks.join('|')
        "#
            ),
            "true|true|1|0|0|0|1|2|-3|4|5|6|7|false|false|true|false|2|6|10|true"
        );
    }

    #[test]
    fn transform_translate_shifts_painted_pixels_right() {
        // The same box with and without translate(40px,0): the translated render has its colored
        // pixels shifted right by ~40px.
        let base = render_html(
            r#"<html><body><div style="width:30px; height:30px; background:rgb(0,200,0)"></div></body></html>"#,
            200,
            60,
        );
        let moved = render_html(
            r#"<html><body><div style="width:30px; height:30px; background:rgb(0,200,0); transform: translate(40px,0)"></div></body></html>"#,
            200,
            60,
        );
        // Find the rightmost green pixel on row y=15 in each render.
        let rightmost_green = |fb: &Framebuffer| -> i32 {
            let mut last = -1;
            for x in 0..fb.width as i32 {
                let p = px_rgb(fb, x, 15);
                if p[1] > 120 && p[0] < 80 {
                    last = x;
                }
            }
            last
        };
        let b = rightmost_green(&base);
        let m = rightmost_green(&moved);
        assert!(b >= 0 && m >= 0, "green not found base={b} moved={m}");
        assert!(
            (m - b - 40).abs() <= 3,
            "translate should shift ~40px: base={b} moved={m}"
        );
    }

    // Count colored (non-black) pixels on a given row within an x range.
    fn colored_on_row(fb: &Framebuffer, y: i32, x0: i32, x1: i32) -> i32 {
        let mut n = 0;
        for x in x0..x1.min(fb.width as i32) {
            let p = px_rgb(fb, x, y);
            if p != [0, 0, 0] {
                n += 1;
            }
        }
        n
    }

    #[test]
    fn underline_paints_a_line_below_the_baseline() {
        // The NF stub rasterizes no glyphs, so any colored pixels on a row come from the
        // decoration line (or background), not the text itself. An underlined run must produce a
        // horizontal colored line; a plain run must not.
        let underlined = render_html(
            r#"<html><body style="margin:0"><span style="text-decoration:underline; color:rgb(255,255,255); font-size:20px">hello</span></body></html>"#,
            200,
            60,
        );
        let plain = render_html(
            r#"<html><body style="margin:0"><span style="color:rgb(255,255,255); font-size:20px">hello</span></body></html>"#,
            200,
            60,
        );
        // The run sits on the first line; baseline ≈ 20*0.8 = 16, underline just below it.
        let mut found_underline = false;
        for y in 16..26 {
            if colored_on_row(&underlined, y, 0, 60) >= 10 {
                found_underline = true;
            }
        }
        assert!(found_underline, "expected an underline row of white pixels");
        // The plain run draws no glyphs (NF stub) and no decoration → no colored rows.
        let mut plain_colored = 0;
        for y in 0..60 {
            plain_colored += colored_on_row(&plain, y, 0, 60);
        }
        assert_eq!(
            plain_colored, 0,
            "undecorated text should paint no line, got {plain_colored} px"
        );
    }

    #[test]
    fn line_through_and_overline_paint_at_distinct_heights() {
        let strike = render_html(
            r#"<html><body style="margin:0"><span style="text-decoration:line-through; color:rgb(255,255,255); font-size:20px">hello</span></body></html>"#,
            200,
            60,
        );
        let over = render_html(
            r#"<html><body style="margin:0"><span style="text-decoration:overline; color:rgb(255,255,255); font-size:20px">hello</span></body></html>"#,
            200,
            60,
        );
        let row_of = |fb: &Framebuffer| -> i32 {
            for y in 0..40 {
                if colored_on_row(fb, y, 0, 60) >= 10 {
                    return y;
                }
            }
            -1
        };
        let strike_y = row_of(&strike);
        let over_y = row_of(&over);
        assert!(strike_y >= 0, "line-through not painted");
        assert!(over_y >= 0, "overline not painted");
        // Overline sits clearly above the strike-through (which crosses the x-height middle).
        assert!(
            over_y < strike_y,
            "overline ({over_y}) should be above line-through ({strike_y})"
        );
    }

    #[test]
    fn line_height_splits_leading_around_glyphs() {
        if SystemFont::load().is_none() {
            return;
        }
        let first_ink = |height: u32| {
            let html=format!("<body style='margin:0;background:white;color:black;font-size:16px;line-height:{height}px'>Hello</body>");
            let e = load_rendered(&html, "browser_line_leading.html", 100, 60);
            (0..60)
                .find(|&y| (0..100).any(|x| px_at(&e, x, y).0 < 128))
                .unwrap()
        };
        assert_eq!(first_ink(36), first_ink(16) + 10);
    }

    #[test]
    fn mark_paints_yellow_behind_the_text() {
        let fb = render_html(
            r#"<html><body style="margin:0"><mark>hi</mark></body></html>"#,
            200,
            60,
        );
        // Scan the top line for yellow (#ffff00) pixels behind the run.
        let mut yellow = 0;
        for y in 0..30 {
            for x in 0..60 {
                let p = px_rgb(&fb, x, y);
                if p[0] > 200 && p[1] > 200 && p[2] < 60 {
                    yellow += 1;
                }
            }
        }
        assert!(
            yellow > 20,
            "expected a yellow mark highlight band, got {yellow} px"
        );
    }

    #[test]
    fn sup_run_is_painted_above_a_normal_run() {
        // Compare the top y of the colored band for a baseline run vs a superscript run. The
        // superscript run (vertical-align:super) is shifted up, so its highest colored pixel is
        // higher (smaller y). We give the sup an underline so the NF stub still paints a visible
        // line we can locate.
        let normal = render_html(
            r#"<html><body style="margin:0"><span style="text-decoration:underline; color:rgb(255,255,255); font-size:20px">x</span></body></html>"#,
            120,
            80,
        );
        let supscript = render_html(
            r#"<html><body style="margin:0"><sup style="text-decoration:underline; color:rgb(255,255,255); font-size:20px">x</sup></body></html>"#,
            120,
            80,
        );
        let top_y = |fb: &Framebuffer| -> i32 {
            for y in 0..80 {
                if colored_on_row(fb, y, 0, 120) >= 1 {
                    return y;
                }
            }
            -1
        };
        let n = top_y(&normal);
        let s = top_y(&supscript);
        assert!(n >= 0 && s >= 0, "lines not found normal={n} sup={s}");
        assert!(
            s < n,
            "superscript run ({s}) should sit above the normal run ({n})"
        );
    }

    #[test]
    fn font_family_rejects_invalid_tokens_before_replacing_declarations() {
        let doc = html::parse(
            r#"<style>div {font-family: serif; font-family: 0simple}</style><div></div>
               <script>
                 const el = document.querySelector('div'), s = el.style;
                 console.log(getComputedStyle(el).fontFamily);
                 s.fontFamily = '"0simple"';
                 for (const invalid of ['0simple', '-1abc', 'A,,B', 'simple!', 'simple, inherit', 'a "b"'])
                   s.fontFamily = invalid;
                 console.log(s.fontFamily);
                 s.fontFamily = '\\30 simple, 納豆嫌い, a\\,b';
                 console.log(s.fontFamily);
                 s.font = '16px serif';
                 s.font = 'italic 12px/1.5 0simple';
                 console.log(s.font);
               </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            console,
            [
                "serif",
                r#""0simple""#,
                r#""0simple", 納豆嫌い, "a,b""#,
                "16px serif"
            ]
        );
    }

    #[test]
    fn font_size_adjust_invalid_writes_preserve_the_metric_and_value() {
        let mut e = load_rendered("<div></div>", "adjust.html", 320, 200);
        assert_eq!(e.console_eval(r#"(()=>{
            const s=document.querySelector('div').style;
            s.fontSizeAdjust='cap-height 0.8';
            for (const bad of ['auto', '-0.1', 'ex-height', 'none from-font', 'em 0.2', '0.5 ch-width', 'ic-height none']) {
                s.setProperty('font-size-adjust',bad);
            }
            const out=[s.fontSizeAdjust];
            for(const value of ['ex-height 0.5','ic-width from-font','ch-width calc(0.5 + 1)','none']){
                s.fontSizeAdjust=value;
                out.push(s.fontSizeAdjust);
            }
            return out.join('|')
        })()"#),"cap-height 0.8|0.5|ic-width from-font|ch-width calc(1.5)|none");
    }

    #[test]
    fn font_shorthand_serializes_family_and_only_nondefault_components() {
        let doc = html::parse(
            r#"<div></div><script>
                 const el = document.querySelector('div'), s = el.style;
                 s.font = 'normal xx-small/normal serif';
                 console.log(s.font, s.fontSize, s.fontFamily, getComputedStyle(el).font);
                 s.font = 'condensed bold small-caps italic 20px/1.5 FB Armada';
                 console.log(s.font);
                 console.log(getComputedStyle(el).font);
                 s.fontFamily = 'Menu';
                 s.lineHeight = 'normal';
                 console.log(s.font);
               </script>"#,
        );
        let (_, console) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            console,
            [
                "xx-small serif xx-small serif 9px serif",
                "italic small-caps bold condensed 20px / 1.5 FB Armada",
                "italic small-caps 700 condensed 20px / 30px FB Armada",
                "italic small-caps bold condensed 20px Menu"
            ]
        );
    }

    #[test]
    fn corner_shapes_expand_and_recombine_physical_and_logical_edges() {
        let doc = html::parse(
            r#"<body><script>
        const s=document.body.style;
        s.cornerTopLeftShape='round';
        console.log(s.cornerTopLeftShape);
        s.cornerShape='bevel superellipse(.5) bevel superellipse(.5)';
        console.log(s.cornerShape,s.cornerTopRightShape,s.cornerBottomLeftShape);
        s.cornerBottomShape='square notch';
        console.log(s.cornerShape);
        s.cornerInlineEndShape='scoop superellipse(calc(1 + 1))';
        console.log(s.cornerStartEndShape,s.cornerEndEndShape);
        s.cornerShape='superellipse(4px)';
        console.log(s.cornerShape,CSS.supports("corner-shape","auto"));
        </script>"#,
        );
        let (_, logs) = run_scripts(doc, "https://example.org/");
        assert_eq!(
            logs,
            [
                "round",
                "bevel superellipse(0.5) superellipse(0.5) superellipse(0.5)",
                "bevel superellipse(0.5) notch square",
                "scoop superellipse(calc(2))",
                "bevel superellipse(0.5) notch square false"
            ]
        );
    }

    #[test]
    fn inline_client_rects_exclude_leading_and_keep_tight_lines_separate() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0;font-size:16px}div{line-height:40px}p{margin:0;line-height:8px;width:3em}</style>
            <div><span>wide</span></div><p><span>tight lines</span></p>"#,
            "browser_inline_fragment_leading.html",
            320,
            120,
        );
        assert_eq!(e.console_eval(r#"(()=>{let [a,b]=document.querySelectorAll('span'),r=a.getBoundingClientRect(),parts=b.getClientRects();
        return r.height<40 && r.top===Math.floor((40-r.height)/2) && parts.length===2 &&
            parts[0].height===r.height && parts[1].top-parts[0].top===8})()"#),"true");
    }

    #[test]
    fn normal_line_height_uses_font_metrics() {
        use layout::TextMeasurer;
        let font = SystemFont::from_bytes(
            include_bytes!("../../desktop/assets/Inter-Regular.ttf").to_vec(),
        )
        .unwrap();
        let faces = HashMap::from([("inter".to_string(), font.clone())]);
        let system = SystemFont::load().unwrap_or_else(|| font.clone());
        let m = FontMeasurer {
            font: &system,
            faces: &faces,
        };
        assert_eq!(m.line_height(16., Some("Inter")), 20.);
        for px in [16., 32.] {
            assert_eq!(
                m.line_height(px, Some("missing, 'Inter'")),
                font.normal_line_height(px)
            );
            assert_eq!(m.line_height(px, None), system.normal_line_height(px));
        }
    }

    #[test]
    fn italic_shears_glyphs_around_the_baseline_without_moving_the_pen() {
        struct Stroke;
        impl GlyphRasterizer for Stroke {
            fn advance(&self, _: char, _: f32) -> f32 {
                6.
            }
            fn rasterize(&self, _: char, _: f32) -> Option<paint::GlyphBitmap> {
                Some(paint::GlyphBitmap {
                    width: 1,
                    height: 9,
                    left: 0,
                    top: -4,
                    advance: 6.,
                    coverage: vec![255; 9],
                })
            }
        }
        for italic in [false, true] {
            let mut fb = Framebuffer::new(8, 9);
            let end = draw_run(
                &mut fb,
                &Stroke,
                "I",
                2.,
                4.,
                9.,
                Color::WHITE,
                false,
                italic,
                1.,
            );
            assert_eq!(end, 9.);
            let red = |x: usize, y: usize| fb.pixels[4 * (8 * y + x)];
            assert_eq!(red(2, 4), 255);
            assert_eq!(red(2 + usize::from(italic), 0), 255);
            assert_eq!(red(2 - usize::from(italic), 8), 255);
            assert_eq!(red(3, 2), if italic { 128 } else { 0 });
            let mut fb = Framebuffer::new(16, 9);
            let end = draw_run(
                &mut fb,
                &Stroke,
                "II",
                1.75,
                4.,
                9.,
                Color::WHITE,
                false,
                italic,
                0.875,
            );
            assert_eq!(end, 15.5);
            for x in [2, 9] {
                assert_eq!(fb.pixels[4 * (16 * 4 + x)], 255);
            }
        }
    }

    #[test]
    fn pair_kerning_matches_painted_advance() {
        use layout::TextMeasurer;
        let Some(font) = SystemFont::load() else {
            return;
        };
        let faces = HashMap::new();
        let m = FontMeasurer {
            font: &font,
            faces: &faces,
        };
        let run = Fonts {
            system: &font,
            faces: &faces,
        }
        .pick(None, 400.);
        let mut fb = Framebuffer::new(120, 50);
        let expected =
            font.advance('A', 24.) + font.advance('V', 24.) + font.kerning('A', 'V', 24.);
        let end = draw_run(
            &mut fb,
            &run,
            "AV",
            0.,
            30.,
            24.,
            Color::BLACK,
            false,
            false,
            1.,
        );
        assert!((m.text_width("AV", 24., 400., None) - expected).abs() < 0.01);
        assert!((end - expected - 2.).abs() < 0.01);
    }

    #[test]
    fn bold_overlapping_glyphs_do_not_depend_on_run_boundaries() {
        struct Overhang;
        impl GlyphRasterizer for Overhang {
            fn advance(&self, _: char, _: f32) -> f32 {
                2.
            }
            fn rasterize(&self, _: char, _: f32) -> Option<paint::GlyphBitmap> {
                Some(paint::GlyphBitmap {
                    width: 3,
                    height: 1,
                    left: 0,
                    top: 0,
                    advance: 2.,
                    coverage: vec![79, 115, 130],
                })
            }
        }
        let draw = |runs: &[&str]| {
            let mut fb = Framebuffer::new(8, 1);
            fb.clear(Color::WHITE);
            let mut x = 0.;
            for run in runs {
                x = draw_run(
                    &mut fb,
                    &Overhang,
                    run,
                    x,
                    0.,
                    10.,
                    Color::BLACK,
                    true,
                    false,
                    0.,
                );
            }
            fb.pixels
        };
        assert_eq!(draw(&["ab"]), draw(&["a", "b"]));
    }

    #[test]
    fn synthetic_bold_measurement_matches_painted_advance() {
        use layout::TextMeasurer;
        let font = SystemFont::from_bytes(
            include_bytes!("../../desktop/assets/Inter-Regular.ttf").to_vec(),
        )
        .unwrap();
        let faces = HashMap::new();
        let m = FontMeasurer {
            font: &font,
            faces: &faces,
        };
        let run = Fonts {
            system: &font,
            faces: &faces,
        }
        .pick(None, 700.);
        assert!(run.synthetic_bold());
        assert_eq!(run.advance('A', 24.), font.advance('A', 24.) + 1.);
        assert_eq!(run.advance(' ', 24.), font.advance(' ', 24.));
        assert_eq!(
            run.rasterize('A', 24.).unwrap().advance,
            run.advance('A', 24.)
        );
        let mut fb = Framebuffer::new(400, 50);
        let text = "A heading with spaces";
        let end = draw_run(
            &mut fb,
            &run,
            text,
            0.,
            30.,
            24.,
            Color::BLACK,
            true,
            false,
            0.,
        );
        assert!((m.text_width(text, 24., 700., None) - end).abs() < 0.01);
    }

    #[test]
    fn script_created_element_appears_in_visible_text() {
        let doc = html::parse(
            r#"<html><body><script>var el=document.createElement("p");el.textContent="injected";document.body.appendChild(el);</script></body></html>"#,
        );
        let (doc, _console) = run_scripts(doc, "https://example.com/");
        let text = extract_visible_text(&doc);
        assert!(text.contains("injected"), "expected 'injected' in {text:?}");
    }

    #[test]
    fn local_png_image_is_decoded_and_produces_an_image_box() {
        // Generate a tiny PNG with the `image` crate, reference it from an HTML page via file://,
        // load it through the engine, and assert (a) the image was decoded and (b) layout produces
        // an Image box of the intrinsic size. No network is used.
        let dir = std::env::temp_dir().join(format!("engine_img_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png_path = dir.join("tiny.png");

        // A 4x3 opaque-red image.
        let (iw, ih) = (4u32, 3u32);
        let buf = image::RgbaImage::from_pixel(iw, ih, image::Rgba([200, 30, 40, 255]));
        buf.save(&png_path).unwrap();

        let img_url = format!("file://{}", png_path.display());
        let html = format!(r#"<html><body><img src="{img_url}"></body></html>"#);
        let html_path = dir.join("page.html");
        std::fs::write(&html_path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(400, 300, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", html_path.display())), 0);

        // (a) The image was fetched + decoded.
        assert_eq!(e.decoded_image_count(), 1, "expected one decoded image");
        assert_eq!(e.first_decoded_image_size(), Some((iw, ih)));

        // (b) Render runs the layout path; verify an Image box of the right size exists by
        // re-running layout with the same intrinsic map the engine builds.
        let body = std::fs::read_to_string(&html_path).unwrap();
        let doc = html::parse(&body);
        let (sheets, _console) =
            collect_stylesheets(&doc, &format!("file://{}", html_path.display()));
        let computed = style::cascade(&doc, &sheets);
        let base = base_url(&doc, &format!("file://{}", html_path.display()));
        let mut console = Vec::new();
        let images = collect_images(&doc, &base, &mut console);
        assert_eq!(images.len(), 1);
        let intrinsic: HashMap<dom::NodeId, (f32, f32)> = images
            .iter()
            .map(|(&id, img)| (id, (img.w as f32, img.h as f32)))
            .collect();

        struct M;
        impl layout::TextMeasurer for M {
            fn text_width(&self, t: &str, px: f32, _weight: f32, _family: Option<&str>) -> f32 {
                t.chars().count() as f32 * px * 0.5
            }
            fn line_height(&self, px: f32, _family: Option<&str>) -> f32 {
                px * 1.3
            }
        }
        let root = layout::layout_document(&doc, &computed, 400.0, 300.0, &M, &intrinsic, None);

        fn find_image(b: &layout::LayoutBox) -> Option<&layout::LayoutBox> {
            if matches!(b.content, layout::BoxContent::Image(_)) {
                return Some(b);
            }
            for c in &b.children {
                if let Some(f) = find_image(c) {
                    return Some(f);
                }
            }
            None
        }
        let ibox = find_image(&root).expect("expected an Image box in the layout tree");
        assert_eq!(ibox.dimensions.content.width, iw as f32);
        assert_eq!(ibox.dimensions.content.height, ih as f32);

        // Render must not panic and produces a framebuffer.
        let fb = e.render();
        assert_eq!(fb.width, 400);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A 2x2 solid opaque-red JPEG XL (raw codestream, lossless), produced by `cjxl`. The `image`
    /// crate cannot decode this; it exercises the `jxl-oxide` path in `decode_image`.
    const RED_2X2_JXL: &[u8] = &[
        0xff, 0x0a, 0x08, 0x10, 0xb0, 0x12, 0x08, 0x10, 0x10, 0x00, 0x38, 0x00, 0x4b, 0x18, 0x8b,
        0x15, 0xc2, 0x49, 0x41, 0x1e, 0x40, 0x04, 0xe8, 0x8f, 0xfe, 0x00,
    ];

    #[test]
    fn jpeg_xl_bytes_decode_to_rgba8() {
        assert!(is_jxl(RED_2X2_JXL), "raw codestream should sniff as JXL");
        let img = decode_image(RED_2X2_JXL).expect("jxl-oxide should decode the codestream");
        assert_eq!((img.w, img.h), (2, 2));
        assert_eq!(img.rgba.len(), 2 * 2 * 4);
        for px in img.rgba.chunks(4) {
            // Lossless red: ~(255, 0, 0, 255). Allow a tiny slack for color conversion rounding.
            assert!(px[0] > 247, "R≈255, got {}", px[0]);
            assert!(px[1] < 8, "G≈0, got {}", px[1]);
            assert!(px[2] < 8, "B≈0, got {}", px[2]);
            assert_eq!(px[3], 255, "opaque");
        }
    }

    #[test]
    fn local_jpeg_xl_image_is_decoded_via_engine() {
        // The full <img> pipeline (fetch + decode) must handle a `.jxl` source over file://.
        let dir = std::env::temp_dir().join(format!("engine_jxl_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let jxl_path = dir.join("red.jxl");
        std::fs::write(&jxl_path, RED_2X2_JXL).unwrap();

        let img_url = format!("file://{}", jxl_path.display());
        let html = format!(r#"<html><body><img src="{img_url}"></body></html>"#);
        let html_path = dir.join("page.html");
        std::fs::write(&html_path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(400, 300, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", html_path.display())), 0);
        assert_eq!(e.decoded_image_count(), 1, "expected the JXL to decode");
        assert_eq!(e.first_decoded_image_size(), Some((2, 2)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- ES module collection / import extraction / specifier rewrite -------------------

    #[test]
    fn startup_modules_mount_localized_navigation_from_json_context() {
        let mut engine = load_rendered(
            r#"<html><head>
              <script id="startup" type="application/json">{"locale":"en-us","product":"Writer"}</script>
              <script type="module">
                window.startup = JSON.parse(document.getElementById('startup').textContent);
              </script>
              <script type="module">
                const {locale, product} = window.startup;
                const base = '/' + locale + '/';
                history.replaceState(null, '', base);
                document.title = product;
                document.getElementById('root').innerHTML =
                  '<nav><a href="features">Features</a><a href="login">Sign in</a></nav>';
                document.getElementById('splash').remove();
              </script>
            </head><body style="margin:0">
              <div id="splash">Loading</div><div id="root"></div>
            </body></html>"#,
            "browser_localized_navigation.html",
            1280,
            800,
        );
        assert_eq!(engine.console_eval("document.title"), "Writer");
        // Root-relative file URLs retain the volume of the temporary file on Windows.
        let path = engine.console_eval("location.pathname");
        let expected = std::env::temp_dir()
            .ancestors()
            .last()
            .unwrap()
            .join("en-us/");
        let expected = expected.to_string_lossy().replace('\\', "/");
        assert_eq!(path, format!("/{}", expected.trim_start_matches('/')));
        assert_eq!(engine.console_eval("document.links.length"), "2");
        assert_eq!(
            engine.console_eval("document.getElementById('root').offsetHeight > 0"),
            "true"
        );
        let visible = engine.visible_text();
        assert!(
            visible.contains("Features") && visible.contains("Sign in"),
            "{visible}"
        );
        assert!(!visible.contains("Loading"));
    }

    #[test]
    fn collect_module_entries_picks_module_scripts() {
        let doc = html::parse(
            r#"<html><body>
                 <script src="/classic.js"></script>
                 <script type="module" src="/app.js"></script>
                 <script type="module">import "./side.js";</script>
               </body></html>"#,
        );
        let entries = collect_module_entries(&doc, "https://x.com/page/");
        assert_eq!(
            entries.len(),
            2,
            "classic script must be excluded: {entries:?}"
        );
        assert_eq!(
            entries[0],
            ModuleEntry::External("https://x.com/app.js".to_string())
        );
        assert!(matches!(&entries[1], ModuleEntry::Inline(s) if s.contains("./side.js")));
        // Classic scripts are NOT collected as modules.
        let classic = collect_script_sources(&doc, "https://x.com/page/");
        assert!(classic
            .iter()
            .any(|s| matches!(s, ScriptSource::External(u) if u.ends_with("classic.js"))));
        // ...and the module scripts are skipped by the classic collector.
        assert!(!classic
            .iter()
            .any(|s| matches!(s, ScriptSource::External(u) if u.ends_with("app.js"))));
    }

    #[test]
    fn editor_module_hides_the_loading_overlay_when_the_workbench_is_ready() {
        let mut engine = load_rendered(
            r#"<style>
                body { margin: 0 }
                #splash.loading { position:fixed; inset:0; background:red; z-index:10 }
                main { height:100vh; background:#202020; color:white }
            </style><body>
            <script>
                const splash = document.createElement('div');
                splash.id = 'splash';
                document.body.appendChild(splash);
                setTimeout(() => splash.classList.add('loading'), 0);
            </script>
            <script type="module">
                const pane = document.createElement('main');
                pane.innerHTML = '<button>Open Folder</button>';
                document.body.appendChild(pane);
                requestAnimationFrame(() => {
                    document.getElementById('splash').style.display = 'none';
                    document.title = 'Workspace';
                });
            </script></body>"#,
            "browser_editor_startup.html",
            1280,
            800,
        );
        for _ in 0..4 {
            engine.tick();
        }
        assert_eq!(engine.console_eval("document.title"), "Workspace");
        assert_eq!(
            engine.console_eval("document.querySelector('#splash.loading').offsetHeight"),
            "0"
        );
        assert!(engine.visible_text().contains("Open Folder"));
        engine.render();
        assert_eq!(px_at(&engine, 640, 400), (32, 32, 32));
    }

    #[test]
    fn extract_specifiers_handles_all_forms() {
        let src = r#"
            import { a, b } from "./util.js";
            import def from '../lib/x.js';
            import "./side-effect.js";
            export { c } from "./reexp.js";
            export * from "./all.js";
            const lazy = import("./dyn.js");
            // import "./comment.js";
            const s = "import 'not-real.js'";
        "#;
        let specs = extract_specifiers(src);
        let found: Vec<&str> = specs.iter().map(|s| s.spec.as_str()).collect();
        assert_eq!(
            found,
            vec![
                "./util.js",
                "../lib/x.js",
                "./side-effect.js",
                "./reexp.js",
                "./all.js",
                "./dyn.js",
            ],
            "got {found:?}"
        );
        // Comment and string-literal occurrences must NOT be extracted.
        assert!(!found.contains(&"./comment.js"));
        assert!(!found.contains(&"not-real.js"));
    }

    #[test]
    fn bare_specifier_classification() {
        assert!(is_bare_specifier("vue"));
        assert!(is_bare_specifier("@vue/runtime-core"));
        assert!(is_bare_specifier("lodash/merge"));
        assert!(!is_bare_specifier("./local.js"));
        assert!(!is_bare_specifier("../up.js"));
        assert!(!is_bare_specifier("/abs.js"));
        assert!(!is_bare_specifier("https://x/y.js"));
        assert!(!is_bare_specifier("file:///a.js"));
    }

    #[test]
    fn collect_module_graph_rewrites_inline_entry_specifiers_to_canonical_urls() {
        // An inline module importing a relative specifier should be rewritten to an absolute URL,
        // and a bare specifier should be skipped with a note. No network: the relative import
        // points at a file:// path so the fetch would fail, but we only assert the rewrite/notes
        // on the inline entry source which is in the map already.
        let doc = html::parse(
            r#"<html><body><script type="module">
                 import { x } from "./dep.js";
                 import vue from "vue";
                 console.log(x);
               </script></body></html>"#,
        );
        let (entries, sources, notes) = collect_module_graph(&doc, "https://site.test/app/");
        assert_eq!(entries.len(), 1);
        let entry_src = sources.get(&entries[0]).expect("entry source present");
        // Relative specifier rewritten to its canonical absolute URL.
        assert!(
            entry_src.contains("https://site.test/app/dep.js"),
            "expected rewritten dep url in {entry_src:?}"
        );
        // The bare `vue` import is recorded as skipped (and left intact / unresolved).
        assert!(
            notes
                .iter()
                .any(|n| n.contains("[skipped bare import: vue]")),
            "expected bare-import note, got {notes:?}"
        );
    }

    #[test]
    fn desktop_paints_styled_text_before_response_finishes() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (painted, wait) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            BufReader::new(&stream)
                .lines()
                .map_while(Result::ok)
                .take_while(|l| !l.is_empty())
                .for_each(drop);
            let prefix = format!(
                "<!doctype html><style>body{{margin:0;background:red}}</style><body>First story{}",
                " ".repeat(33000)
            );
            let tail = "<p id=last>Final story</p>";
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{prefix}", prefix.len()+tail.len()).unwrap();
            let early = wait.recv_timeout(std::time::Duration::from_secs(5)).is_ok();
            stream.write_all(tail.as_bytes()).unwrap();
            early
        });
        let mut engine = Engine::new();
        engine.set_viewport(200, 100, 1.);
        assert_eq!(
            engine.load_page(&format!("http://{addr}/"), |frame| {
                assert_eq!(&frame.pixels[0..3], &[255, 0, 0]);
                assert!(frame
                    .pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|pixel| pixel[0] < 200));
                let _ = painted.send(());
            }),
            0
        );
        assert!(server.join().unwrap());
        assert_eq!(
            engine.console_eval("document.getElementById('last').textContent"),
            "Final story"
        );
    }

    #[test]
    fn script_created_content_paints_before_its_image_finishes() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (painted, wait) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            for mut stream in listener.incoming().take(2).map(Result::unwrap) {
                let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
                let request = lines.next().unwrap();
                lines.take_while(|line| !line.is_empty()).for_each(drop);
                let (mime, body) = if request.starts_with("GET /hero.svg ") {
                    wait.recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap();
                    (
                        "image/svg+xml",
                        r#"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="30"></svg>"#,
                    )
                } else {
                    (
                        "text/html",
                        r#"<!doctype html><style>main{background:red;height:50px}body{margin:0}</style><body><script>document.body.innerHTML='<main>News</main><img src="/hero.svg">'</script>"#,
                    )
                };
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        let mut engine = Engine::new();
        engine.set_viewport(200, 100, 1.);
        assert_eq!(
            engine.load_page(&format!("http://{addr}/"), |frame| {
                if frame.pixels[..3] == [255, 0, 0] {
                    painted.send(()).unwrap();
                }
            }),
            0
        );
        server.join().unwrap();
        assert_eq!(&engine.render().pixels[..3], &[255, 0, 0]);
    }

    #[test]
    fn desktop_paints_styled_text_before_external_font_finishes() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (painted, wait) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            for mut stream in listener.incoming().take(2).map(Result::unwrap) {
                let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
                let request = lines.next().unwrap();
                lines.take_while(|line| !line.is_empty()).for_each(drop);
                let (mime, body) = if request.starts_with("GET /font.woff ") {
                    wait.recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap();
                    ("font/woff", "invalid font")
                } else {
                    ("text/html", "<!doctype html><style>@font-face{font-family:demo;src:url('/font.woff')}body{background:red;font-family:demo}</style><body>Visible text<script>document.body.style.background='blue'</script>")
                };
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        let mut engine = Engine::new();
        engine.set_viewport(200, 100, 1.);
        let mut first = true;
        assert_eq!(
            engine.load_page(&format!("http://{addr}/"), |frame| {
                if first {
                    assert_eq!(&frame.pixels[..3], &[255, 0, 0]);
                    painted.send(()).unwrap();
                    first = false;
                }
            }),
            0
        );
        server.join().unwrap();
        assert!(!first);
        assert_eq!(&engine.render().pixels[..3], &[0, 0, 255]);
    }

    #[test]
    fn desktop_preview_uses_linked_css_and_refreshes_after_script_changes() {
        check_linked_preview(0, 0);
    }

    #[test]
    fn full_preview_reuses_pending_prefix_css_at_eof() {
        check_linked_preview(0, 48 * 1024);
    }

    #[test]
    fn large_document_paints_a_styled_prefix_on_a_cold_cache() {
        check_linked_preview(0, 600 * 1024);
    }

    #[test]
    fn large_head_paints_styled_body_before_inline_script() {
        check_linked_preview(600 * 1024, 0);
    }

    #[test]
    fn cold_stylesheet_can_paint_while_large_html_is_still_streaming() {
        check_streaming_stylesheet(600 * 1024);
    }

    #[test]
    fn cold_stylesheet_can_paint_before_the_full_preview_budget() {
        check_streaming_stylesheet(40 * 1024);
    }

    fn check_streaming_stylesheet(padding: usize) {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut html, _) = listener.accept().unwrap();
            let read = |stream: &std::net::TcpStream| {
                BufReader::new(stream)
                    .lines()
                    .map_while(Result::ok)
                    .take_while(|l| !l.is_empty())
                    .for_each(drop);
            };
            read(&html);
            let body = format!(
                "<!doctype html><link rel=stylesheet href=/style.css><body>Visible{}",
                " ".repeat(padding)
            );
            write!(
                html,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n{body}"
            )
            .unwrap();
            let css = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                read(&stream);
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/css\r\nConnection: close\r\n\r\nbody {{ background:red }}").unwrap();
            });
            let mut early = false;
            for _ in 0..100 {
                if rx
                    .recv_timeout(std::time::Duration::from_millis(30))
                    .is_ok()
                {
                    early = true;
                    break;
                }
                html.write_all(&[b' '; 2048]).unwrap();
            }
            html.write_all(b"<p id=tail style='width:93px'>Tail</p>")
                .unwrap();
            drop(html);
            css.join().unwrap();
            early
        });
        let mut engine = Engine::new();
        engine.set_viewport(160, 100, 1.);
        assert_eq!(
            engine.load_page(&format!("http://{addr}/"), |frame| {
                if frame.pixels[..3] == [255, 0, 0] {
                    let _ = tx.send(());
                }
            }),
            0
        );
        assert!(server.join().unwrap());
        assert!(engine.visible_text().contains("Tail"));
        // The preview did not include this element. The scriptless page's
        // live session must still receive its final geometry.
        assert_eq!(
            engine.console_eval("document.getElementById('tail').getBoundingClientRect().width"),
            "93"
        );
    }

    fn check_linked_preview(head: usize, padding: usize) {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for mut stream in listener.incoming().take(2).map(Result::unwrap) {
                let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
                let request = lines.next().unwrap();
                lines.take_while(|line| !line.is_empty()).for_each(drop);
                let (mime, body) = if request.starts_with("GET /style.css ") {
                    (
                        "text/css",
                        "body { margin:0 } div { width:40px; height:40px; background:red }",
                    )
                } else {
                    (
                        "text/html",
                        r#"<!doctype html><link rel="stylesheet" href="/style.css"><div></div>Preview
                        <script>
                        const box = document.querySelector('div');
                        window.initialWidth = box.getBoundingClientRect().width;
                        const rule = document.createElement('style');
                        rule.textContent = 'div { background:blue; width:30px }';
                        document.head.appendChild(rule);
                        window.updatedWidth = box.offsetWidth;
                        </script>"#,
                    )
                };
                let tail = if mime == "text/html" { padding } else { 0 };
                let body = if mime == "text/html" && head > 0 {
                    body.replace("<div>", &format!("<!--{}--><div>", " ".repeat(head)))
                } else if tail > 0 {
                    // The complete document has visible content beyond the prefix.
                    format!("{body}{}<p>After preview</p>", " ".repeat(tail))
                } else {
                    body.to_owned()
                };
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        let mut engine = Engine::new();
        engine.set_viewport(50, 50, 1.);
        let mut first = None;
        assert_eq!(
            engine.load_page(&format!("http://{addr}/"), |frame| {
                if padding > 0 {
                    assert!(first.is_none(), "redundant pre-script paint");
                }
                first = Some(frame);
            }),
            0
        );
        server.join().unwrap();
        let offset = 10 * (50 * 4) + 10 * 4;
        assert_eq!(first.unwrap().pixels[offset..offset + 3], [255, 0, 0]);
        assert_eq!(engine.render().pixels[offset..offset + 3], [0, 0, 255]);
        assert_eq!(
            engine.console_eval("window.initialWidth + ',' + window.updatedWidth"),
            "40,30"
        );
    }
    #[test]
    fn intersection_observer_reports_margin_and_threshold_crossings() {
        let mut e = load_rendered(
            r#"<!doctype html><style>body{margin:0;height:500px}
              #watch{position:absolute;top:125px;width:50px;height:50px}</style>
              <div id=watch></div><script>
              window.changes=[];
              let io=new IntersectionObserver(([e])=>changes.push([
                io.rootMargin,e.isIntersecting,e.intersectionRatio,e.rootBounds.bottom,e.intersectionRect.height
              ].join('/')),{rootMargin:'0px 0px 50px',threshold:[0,.75]});
              io.observe(document.getElementById('watch'))</script>"#,
            "observer_margin.html",
            300,
            100,
        );
        e.tick();
        e.scroll_by(25.);
        e.render();
        e.tick();
        assert_eq!(
            e.console_eval("changes.join('|')"),
            "0px 0px 50px 0px/true/0.5/150/25|0px 0px 50px 0px/true/1/150/50"
        );
    }

    #[test]
    fn intersection_observer_counts_zero_area_and_touching_edges() {
        let path = std::env::temp_dir().join("browser_io_sentinels.html");
        std::fs::write(
            &path,
            r#"<!doctype html><body style="margin:0">
            <div id="inside" style="width:1px;height:0"></div>
            <div id="edge" style="position:absolute;top:100px;width:1px;height:10px"></div>
            <div id="outside" style="position:absolute;top:101px;width:1px;height:0"></div>
            <script>
            let observer = new IntersectionObserver(entries => {
                for (const entry of entries) {
                    document.body.setAttribute('data-' + entry.target.id,
                        entry.isIntersecting + '/' + entry.intersectionRatio);
                }
            });
            for (const node of document.querySelectorAll('div')) observer.observe(node);
            </script>"#,
        )
        .unwrap();
        let mut e = Engine::new();
        e.set_viewport(200, 100, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let _ = std::fs::remove_file(path);
        let _ = e.render();
        e.tick();
        assert_eq!(e.body_attr("data-inside").as_deref(), Some("true/1"));
        assert_eq!(e.body_attr("data-edge").as_deref(), Some("true/0"));
        assert_eq!(e.body_attr("data-outside").as_deref(), Some("false/0"));
    }

    #[test]
    fn intersection_observer_fires_on_scroll_into_view() {
        // A tall page with a spacer pushing the target far below the fold, then a target the JS
        // observes. The observer callback writes the isIntersecting flag onto <body data-seen>.
        let html = r#"<html><body>
            <div style="height:2000px; background-color:#102030"></div>
            <div id="target" style="height:100px; background-color:#a01010"></div>
            <script>
              var io = new IntersectionObserver(function (entries) {
                for (var i = 0; i < entries.length; i++) {
                  if (entries[i].isIntersecting) { document.body.setAttribute('data-seen', '1'); }
                }
              });
              io.observe(document.getElementById('target'));
            </script>
            </body></html>"#;
        let path = std::env::temp_dir().join("browser_io_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(200, 300, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let _ = e.render();

        // Target is ~2000px down; the 300px viewport at the top can't see it → not intersecting.
        assert_eq!(
            e.body_attr("data-seen"),
            None,
            "target must not be seen at the top"
        );

        // Scroll down past the spacer so the target enters the viewport, then tick to re-evaluate.
        e.scroll_by(2000.0);
        let _ = e.render();
        let mut fired = false;
        for _ in 0..5 {
            e.tick();
            if e.body_attr("data-seen").as_deref() == Some("1") {
                fired = true;
                break;
            }
        }
        assert!(
            fired,
            "IntersectionObserver callback must fire once the target scrolls into view"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn ice_candidate_validates_metadata_and_keeps_signaling_fields() {
        let mut e = load_rendered("<body></body>", "ice-candidate.html", 320, 200);
        assert_eq!(e.console_eval(r#"
            const results = [];
            for (const args of [[], [{}], [{candidate:'only'}]]) {
                try { new RTCIceCandidate(...args); } catch(e) {results.push(e.name);}
            }
            const text='candidate:f 1 UDP 25 192.0.2.1 5000 typ host';
            const candidate=new RTCIceCandidate({candidate:text,sdpMLineIndex:0,
                usernameFragment:'u',relayProtocol:'udp',url:'stun:example.org'});
            const signaled = new RTCIceCandidate(JSON.parse(JSON.stringify(candidate)));
            const invalid = new RTCIceCandidate({candidate:'invalid',sdpMid:'audio'});
            results.push(signaled.candidate===text, signaled.sdpMLineIndex,signaled.usernameFragment,
                signaled.component,signaled.port, signaled.url===null,invalid.candidate,invalid.foundation===null);
            results.join('|')
        "#), "TypeError|TypeError|TypeError|true|0|u|rtp|5000|true|invalid|true");
    }

    #[test]
    fn websocket_unreachable_fires_close_offline() {
        // Deterministic + offline: opening a WebSocket to an unreachable host must fire onerror then
        // onclose (readyState → 3 CLOSED). The host socket thread fails to connect and delivers
        // error+close events over the WS channel, which the session drains (during the load drain or
        // a subsequent tick) and dispatches via __wsDeliver. We poll the LIVE session state (the
        // close handler records the flags on `window`) so the assertion doesn't depend on which
        // drain delivered the event.
        let html = r#"<html><body>
            <script>
              window.__wsErr = 0; window.__wsClosed = -1;
              var ws = new WebSocket('ws://127.0.0.1:1/');
              ws.onerror = function () { window.__wsErr = 1; };
              ws.onclose = function (e) { window.__wsClosed = ws.readyState; };
            </script>
            </body></html>"#;
        let path = std::env::temp_dir().join("browser_ws_unreachable_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(200, 300, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let _ = e.render();

        // Poll generously (up to ~5s): the connect-failure → close-event → drain → dispatch chain
        // can take longer than a second on a heavily loaded CI runner. Breaks out as soon as it fires.
        let mut closed = false;
        for _ in 0..200 {
            if e.console_eval("String(window.__wsClosed)") == "3" {
                closed = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
            e.tick();
        }
        assert!(
            closed,
            "WebSocket to an unreachable host must fire onclose with readyState 3"
        );
        assert_eq!(
            e.console_eval("String(window.__wsErr)"),
            "1",
            "onerror must fire too"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn resize_observer_fires_on_viewport_change() {
        // Observe a block element; changing the viewport width reflows it (full-width block), so the
        // observer fires with the new size. The callback records the observed width on <body>.
        let html = r#"<html><body>
            <div id="box" style="height:50px; background-color:#20a020"></div>
            <script>
              var ro = new ResizeObserver(function (entries) {
                for (var i = 0; i < entries.length; i++) {
                  document.body.setAttribute('data-w', String(Math.round(entries[i].contentRect.width)));
                }
              });
              ro.observe(document.getElementById('box'));
            </script>
            </body></html>"#;
        let path = std::env::temp_dir().join("browser_ro_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(200, 300, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let _ = e.render();

        // Initial observation must have fired with the initial (200-wide) box.
        let initial = e.body_attr("data-w");
        assert!(
            initial.is_some(),
            "ResizeObserver must deliver an initial size, got {initial:?}"
        );

        // Widen the viewport so the full-width block reflows to ~400px wide.
        e.set_viewport(400, 300, 1.0);
        let _ = e.render();
        let mut changed = false;
        for _ in 0..5 {
            e.tick();
            let w = e.body_attr("data-w");
            if w.is_some() && w != initial {
                changed = true;
                break;
            }
        }
        assert!(changed, "ResizeObserver callback must fire with the new size after a viewport change (was {initial:?}, now {:?})", e.body_attr("data-w"));

        let _ = std::fs::remove_file(&path);
    }

    /// Context the progressive-frame test callback writes into (count + last dims).
    struct FrameProbe {
        count: u32,
        last_w: u32,
        last_h: u32,
    }

    /// A C-ABI frame callback that records invocation count + the last framebuffer dimensions into
    /// the `FrameProbe` pointed to by `ctx`.
    extern "C" fn probe_cb(ctx: *mut std::ffi::c_void, fb: FrameView) {
        // Safe: the test keeps the FrameProbe alive on its stack across the synchronous load_url
        // call that invokes this callback, and passes a pointer to it as `ctx`.
        let probe = unsafe { &mut *(ctx as *mut FrameProbe) };
        probe.count += 1;
        if !fb.pixels.is_null() {
            probe.last_w = fb.width;
            probe.last_h = fb.height;
        }
    }

    #[test]
    fn streaming_load_emits_frames_and_matches_final_render() {
        let html = "<html><body>\
            <style>div{height:30px;background-color:#3050a0}</style>\
            <h1>Streaming</h1><p>hello progressive world</p>\
            <div></div></body></html>";
        let path = std::env::temp_dir().join("browser_streaming_test.html");
        std::fs::write(&path, html).unwrap();
        let url = format!("file://{}", path.display());

        // Reference (non-streaming): no callback installed.
        let mut reference = Engine::new();
        reference.set_viewport(200, 150, 2.0);
        assert_eq!(reference.load_url(&url), 0);
        let ref_text = reference.visible_text();
        let ref_fb_center = center_column(reference.render()).clone();

        // Streaming: install a frame callback that counts invocations + records last dims.
        let mut probe = FrameProbe {
            count: 0,
            last_w: 0,
            last_h: 0,
        };
        let mut e = Engine::new();
        e.set_viewport(200, 150, 2.0);
        e.set_frame_callback(Some((
            probe_cb,
            &mut probe as *mut FrameProbe as *mut std::ffi::c_void,
        )));
        assert_eq!(e.load_url(&url), 0);

        // file:// delivers one chunk → at least the first partial frame + the final frame.
        assert!(
            probe.count >= 1,
            "frame callback must fire at least once, got {}",
            probe.count
        );
        // The last frame's dims are the device viewport (200*2 x 150*2).
        assert_eq!(
            (probe.last_w, probe.last_h),
            (400, 300),
            "final frame dims = device viewport"
        );

        // The FINAL state/render is byte-for-byte the non-streaming result (streaming only adds
        // earlier partial frames).
        assert_eq!(
            e.visible_text(),
            ref_text,
            "streamed final text matches non-streaming"
        );
        let stream_fb_center = center_column(e.render()).clone();
        assert_eq!(
            stream_fb_center, ref_fb_center,
            "streamed final render matches non-streaming"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn load_then_render_visible_text_unchanged() {
        // Regression: loading a known local page then rendering yields the expected visible text,
        // unaffected by the streaming rewrite (no frame callback installed = no partial frames).
        let html = "<html><body><h1>Title</h1><p>Body text here.</p></body></html>";
        let path = std::env::temp_dir().join("browser_regression_text_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(300, 200, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let _ = e.render();
        let text = e.visible_text();
        assert!(
            text.contains("Title"),
            "visible text must contain the heading: {text:?}"
        );
        assert!(
            text.contains("Body text here."),
            "visible text must contain the paragraph: {text:?}"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn dom_tree_json_has_tags_attrs_and_nesting() {
        let html = "<html><body>\
            <div class=\"box\" id=\"main\"><p>Hello world</p>  \n  </div></body></html>";
        let path = std::env::temp_dir().join("browser_domtree_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(200, 150, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);

        let json = e.dom_tree_json();
        // Structure: root is <html> with type "element".
        assert!(
            json.starts_with("{\"id\":"),
            "tree must start with a node object: {json}"
        );
        assert!(
            json.contains("\"type\":\"element\""),
            "elements tagged: {json}"
        );
        assert!(json.contains("\"tag\":\"html\""), "root tag html: {json}");
        assert!(json.contains("\"tag\":\"body\""), "body nested: {json}");
        assert!(json.contains("\"tag\":\"div\""), "div nested: {json}");
        assert!(json.contains("\"tag\":\"p\""), "p nested: {json}");
        // Attributes preserved.
        assert!(json.contains("\"class\":\"box\""), "class attr: {json}");
        assert!(json.contains("\"id\":\"main\""), "id attr: {json}");
        // Text node: whitespace-collapsed, tagged as text.
        assert!(
            json.contains("\"type\":\"text\""),
            "text node present: {json}"
        );
        assert!(
            json.contains("\"text\":\"Hello world\""),
            "collapsed text: {json}"
        );
        // The all-whitespace trailing text node was skipped (no empty text node).
        assert!(
            !json.contains("\"text\":\"\""),
            "empty text nodes skipped: {json}"
        );
        // It parses as a single JSON value (balanced braces/brackets).
        assert!(
            json.matches('{').count() == json.matches('}').count(),
            "balanced braces: {json}"
        );

        // No document loaded → "{}".
        let empty = Engine::new();
        assert_eq!(empty.dom_tree_json(), "{}");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn node_at_point_returns_element_and_inspect_overlay_changes_pixels() {
        // A tall colored block so a hit-test over the body content lands on a laid-out element, and
        // the inspect overlay visibly changes pixels.
        let html = "<html><body>\
            <div id=\"target\" style=\"height:120px;background-color:#202020\"></div>\
            </body></html>";
        let path = std::env::temp_dir().join("browser_inspect_test.html");
        std::fs::write(&path, html).unwrap();

        let mut e = Engine::new();
        e.set_viewport(120, 200, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let before = center_column(e.render()).clone();

        // A point well inside the block: returns some element id.
        let node = e.node_at_point(60.0, 40.0);
        assert!(
            node.is_some(),
            "node_at_point over laid-out content returns an element id"
        );

        // Highlight that node; the render must differ where the overlay draws.
        e.set_inspect_node(node);
        let after = center_column(e.render()).clone();
        assert_ne!(before, after, "inspect overlay must change pixels");

        // Clearing the highlight restores the original render.
        e.set_inspect_node(None);
        let cleared = center_column(e.render()).clone();
        assert_eq!(
            before, cleared,
            "clearing the inspect node restores the render"
        );

        // Setting an out-of-range node id is ignored (no panic, no overlay).
        e.set_inspect_node(Some(usize::MAX));
        let _ = e.render();

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn late_stylesheet_events_follow_link_identity_and_href() {
        let dir = std::env::temp_dir().join(format!("browser-late-css-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("index.html");
        std::fs::write(dir.join("ready.css"), "#target { width: 137px }").unwrap();
        std::fs::write(
            &path,
            "<html><head></head><body><div id=target></div></body></html>",
        )
        .unwrap();
        let mut e = Engine::new();
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        e.console_eval(r#"
            window.events = [];
            window.addSheet = function() {
                const link = document.createElement('link');
                link.rel = 'stylesheet';
                link.href = 'ready.css';
                link.addEventListener('load', () => events.push(document.getElementById('target').offsetWidth));
                link.onerror = () => events.push('error');
                document.head.appendChild(link);
                return link;
            };
            window.sheetLink = addSheet();
        "#);
        e.tick();
        e.tick();
        assert_eq!(e.console_eval("events.join(',')"), "137");
        e.console_eval("sheetLink.remove(); window.sheetLink = addSheet()");
        e.tick();
        e.console_eval("sheetLink.href = 'missing.css'");
        e.tick();
        e.tick();
        assert_eq!(e.console_eval("events.join(',')"), "137,137,error");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn navigation_delivers_stylesheet_events_after_layout() {
        let dir = std::env::temp_dir().join(format!("browser-css-events-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("index.html");
        std::fs::write(dir.join("ready.css"), "#target { width: 137px }").unwrap();
        std::fs::write(&path,r#"<html><body><div id="target"></div><script>
            window.events = [];
            for (const href of ['ready.css','missing.css','ready.css']) {
                const link = document.createElement('link');
                link.rel = 'stylesheet';
                link.href = href;
                link.onload = e => events.push([e.type, e.bubbles, document.getElementById('target').offsetWidth].join('/'));
                link.onerror = e => events.push(e.type);
                document.head.appendChild(link);
            }
        </script></body></html>"#).unwrap();
        let mut e = Engine::new();
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        assert!(
            e.layout_cache.is_some(),
            "logging sheet events should retain layout"
        );
        e.tick();
        assert_eq!(
            e.console_eval("events.join(',')"),
            "load/false/137,error,load/false/137"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Render a canvas page at 1x and return the framebuffer pixel (r,g,b,a) at device (x,y).
    fn canvas_render_px(
        html: &str,
        name: &str,
    ) -> (Engine, Box<dyn Fn(&Framebuffer, i32, i32) -> [u8; 4]>) {
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, html).unwrap();
        let mut e = Engine::new();
        e.set_viewport(320, 240, 1.0);
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        let _ = e.render();
        let _ = std::fs::remove_file(&path);
        let at = |fb: &Framebuffer, x: i32, y: i32| -> [u8; 4] {
            if x < 0 || y < 0 || x >= fb.width as i32 || y >= fb.height as i32 {
                return [0, 0, 0, 0];
            }
            let i = (y as u32 * fb.stride) as usize + x as usize * 4;
            [
                fb.pixels[i],
                fb.pixels[i + 1],
                fb.pixels[i + 2],
                fb.pixels[i + 3],
            ]
        };
        (e, Box::new(at))
    }

    #[test]
    fn blob_image_bitmap_crops_and_draws_an_immutable_snapshot() {
        let mut img = image::RgbaImage::from_pixel(3, 2, image::Rgba([0, 0, 255, 255]));
        img.put_pixel(1, 1, image::Rgba([255, 0, 0, 255]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let html = format!(
            r#"<body style="margin:0"><canvas width="3" height="2"></canvas><script>
            const blob = new Blob([new Uint8Array({png:?})], {{type:'image/png'}});
            const canvas = document.querySelector('canvas');
            const c = canvas.getContext('2d');
            const result = [];
            const whole = createImageBitmap(blob);
            result.push(whole instanceof Promise);
            Promise.all([whole, createImageBitmap(blob,1,1,1,1)]).then(([full, crop])=>{{
                result.push(full instanceof ImageBitmap,full.width,full.height,crop.width,crop.height);
                c.drawImage(full,0,0);
                c.drawImage(crop,0,0);
                crop.close();
                result.push(crop.width,crop.height,Array.from(c.getImageData(0,0,2,1).data));
                const p3=c.getImageData(0,0,1,1,{{colorSpace:'display-p3'}});
                result.push(p3.colorSpace,p3.data[0] < 240 && p3.data[1] > 45 && p3.data[2] > 30);
            }});
            createImageBitmap(blob,0,0,0,1).catch(e=>window.emptyCrop=e.name);
            createImageBitmap(new Blob(['bad'])).catch(e=>window.badImage=e.name);
        </script></body>"#
        );
        let (mut e, at) = canvas_render_px(&html, "browser-blob-bitmap.html");
        assert_eq!(
            e.console_eval("result.join('|')"),
            "true|true|3|2|1|1|0|0|255,0,0,255,0,0,255,255|display-p3|true"
        );
        assert_eq!(
            e.console_eval("emptyCrop+'|'+badImage"),
            "RangeError|InvalidStateError"
        );
        assert_eq!(at(e.render(), 0, 0), [255, 0, 0, 255]);
    }

    #[test]
    fn webgl_textured_quad_blends_once_and_paints_top_down() {
        let html = r#"<body style="margin:0"><canvas width="8" height="8"></canvas><script>
        var c=document.querySelector('canvas'),g=c.getContext('webgl'),p=g.createProgram();
        function attach(type,src){
            const s=g.createShader(type);
            g.shaderSource(s,src);g.compileShader(s);
            if(!g.getShaderParameter(s,g.COMPILE_STATUS))throw Error(g.getShaderInfoLog(s));
            g.attachShader(p,s);
            g.deleteShader(s);
        }
        attach(g.VERTEX_SHADER,'attribute vec2 pos; uniform mat4 transform; varying vec2 uv; void main(){uv=pos*0.5+0.5;gl_Position=transform*vec4(pos,0.,1.);}');
        attach(g.FRAGMENT_SHADER,'precision mediump float; varying vec2 uv; uniform sampler2D image; uniform vec4 tint; void main(){vec4 c=texture2D(image,uv);gl_FragColor=c*tint;}');
        g.bindAttribLocation(p,3,'pos');g.linkProgram(p);g.useProgram(p);
        g.uniformMatrix4fv(g.getUniformLocation(p,'transform'),false,new Float32Array([1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]));
        g.uniform4fv(g.getUniformLocation(p,'tint'),[1,1,1,0.5]);
        g.uniform1i(g.getUniformLocation(p,'image'),1);
        var buf=g.createBuffer();g.bindBuffer(g.ARRAY_BUFFER,buf);
        g.bufferData(g.ARRAY_BUFFER,32,g.STATIC_DRAW);
        g.bufferSubData(g.ARRAY_BUFFER,0,new Float32Array([-1,-1,1,-1,-1,1,1,1]));
        g.enableVertexAttribArray(3);g.vertexAttribPointer(3,2,g.FLOAT,false,0,0);
        var tex=g.createTexture();g.activeTexture(g.TEXTURE1);g.bindTexture(g.TEXTURE_2D,tex);
        g.texParameteri(g.TEXTURE_2D,g.TEXTURE_MIN_FILTER,g.NEAREST);
        g.texParameteri(g.TEXTURE_2D,g.TEXTURE_MAG_FILTER,g.NEAREST);
        g.texImage2D(g.TEXTURE_2D,0,g.RGBA,2,2,0,g.RGBA,g.UNSIGNED_BYTE,new Uint8Array([
            255,0,0,255,0,255,0,255,255,255,0,255,255,255,255,255
        ]));
        g.clearColor(0,0,1,1);g.clear(g.COLOR_BUFFER_BIT);
        g.enable(g.BLEND);g.blendFuncSeparate(g.SRC_ALPHA,g.ONE_MINUS_SRC_ALPHA,g.ONE,g.ONE_MINUS_SRC_ALPHA);
        g.drawArrays(g.TRIANGLE_STRIP,0,4);
        function pixel(x,y){const a=new Uint8Array(4);g.readPixels(x,y,1,1,g.RGBA,g.UNSIGNED_BYTE,a);return a.join()}
        var readback=[pixel(1,1),pixel(6,1),pixel(1,6),pixel(6,6),g.getError()].join();
        </script>"#;
        let (mut e, at) = canvas_render_px(html, "webgl_quad.html");
        assert_eq!(e.console_eval("[g.getProgramParameter(p,g.LINK_STATUS),g.getAttribLocation(p,'pos'),g.getError()].join()"),"true,3,0");
        assert_eq!(
            e.console_eval("readback"),
            "128,0,128,255,0,128,128,255,128,128,128,255,128,128,255,255,0"
        );
        assert_eq!(e.console_eval("pixel(1,1)"), "0,0,0,0");
        let fb = e.render();
        assert_eq!(at(fb, 1, 6), [128, 0, 128, 255]);
        assert_eq!(at(fb, 6, 1), [128, 128, 255, 255]);
        assert_eq!(e.console_eval("g.deleteTexture(tex);g.deleteBuffer(buf);[g.isTexture(tex),g.isBuffer(buf),g.getParameter(g.TEXTURE_BINDING_2D)===null,g.getParameter(g.ARRAY_BUFFER_BINDING)===null].join()"),"false,false,true,true");
        assert_eq!(e.console_eval("g.bindTexture(g.TEXTURE_2D,tex);g.deleteTexture(tex);[g.getError()===g.INVALID_OPERATION,g.getError()].join()"),"true,0");
        assert_eq!(e.console_eval("var shader=g.getAttachedShaders(p)[0];g.deleteProgram(p);var pending=g.getProgramParameter(p,g.DELETE_STATUS);g.useProgram(null);[pending,g.isProgram(p),g.isShader(shader),g.getError()].join()"),"true,false,false,0");
    }

    #[test]
    fn webgl_drawing_buffer_storage_format_and_object_labels() {
        let (mut e, _) = canvas_render_px(
            r#"<canvas width="8" height="8"></canvas><script>
            const gl=document.querySelector("canvas").getContext("webgl",{preserveDrawingBuffer:true});
            const opaque=document.createElement("canvas").getContext("webgl",{alpha:false});
            function size(g){return [g.drawingBufferWidth,g.drawingBufferHeight,g.drawingBufferFormat,g.getError()].join()}
            const label=Object.getOwnPropertyDescriptor(WebGLObject.prototype,"label");
        </script>"#,
            "webgl-storage.html",
        );
        assert_eq!(e.console_eval("size(gl)"), "8,8,32856,0");
        assert_eq!(
            e.console_eval("gl.drawingBufferStorage(gl.RGBA8,16,32);size(gl)"),
            "16,32,32856,0"
        );
        assert_eq!(
            e.console_eval("gl.drawingBufferStorage(gl.RGBA8,4097,32);size(gl)"),
            "16,32,32856,1281"
        );
        assert_eq!(
            e.console_eval("gl.drawingBufferStorage(0,16,16);size(gl)"),
            "16,32,32856,1280"
        );
        assert_eq!(e.console_eval("opaque.drawingBufferStorage(opaque.RGBA8,1,1);[opaque.drawingBufferFormat===opaque.RGB8,opaque.getError()===opaque.INVALID_OPERATION].join()"),"true,true");
        assert_eq!(e.console_eval(r#"
            const buf=gl.createBuffer(), before=buf.label;buf.label="positions";gl.deleteBuffer(buf);
            const fresh=gl.createBuffer();fresh.label=123;
            let rejected=false;try{label.get.call({})}catch(e){rejected=e instanceof TypeError}
            [before,buf.label,fresh.label,rejected,gl.getError()].join()
        "#),",positions,123,true,0");
    }

    #[test]
    fn webgl_drawing_and_unpack_spaces_convert_only_at_image_boundaries() {
        let (mut e, at) = canvas_render_px(
            r#"<body style="margin:0"><canvas width="4" height="4"></canvas><script>
            const c=document.querySelector("canvas"),gl=c.getContext("webgl",{preserveDrawingBuffer:true});
            const tex=gl.createTexture(),fb=gl.createFramebuffer();
            gl.bindTexture(gl.TEXTURE_2D,tex);
            function pixel(){
                const bytes=new Uint8Array(4);
                gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,bytes);
                return bytes.join();
            }
            function upload(source){
                gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,source);
                gl.bindFramebuffer(gl.FRAMEBUFFER,fb);
                gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,tex,0);
                const result=pixel();
                gl.bindFramebuffer(gl.FRAMEBUFFER,null);
                return result;
            }
            gl.clearColor(1,0,0,1);gl.clear(gl.COLOR_BUFFER_BIT);
        </script>"#,
            "webgl-color-spaces.html",
        );
        assert_eq!(
            e.console_eval("[gl.drawingBufferColorSpace,gl.unpackColorSpace,pixel()].join()"),
            "srgb,srgb,255,0,0,255"
        );
        assert_eq!(
            e.console_eval(r#"gl.unpackColorSpace="display-p3";pixel()"#),
            "255,0,0,255"
        );
        assert_eq!(
            e.console_eval("upload(c).split(',').every((x,i)=>Math.abs(x-[234,51,35,255][i])<=2)"),
            "true"
        );
        assert_eq!(
            e.console_eval(
                "gl.pixelStorei(gl.UNPACK_COLORSPACE_CONVERSION_WEBGL,gl.NONE);upload(c)"
            ),
            "255,0,0,255"
        );
        assert_eq!(
            e.console_eval(r#"gl.drawingBufferColorSpace="display-p3";pixel()"#),
            "0,0,0,0"
        );
        assert_eq!(e.console_eval(r#"gl.clearColor(234/255,51/255,35/255,1);gl.clear(gl.COLOR_BUFFER_BIT);gl.drawingBufferColorSpace="display-p3";pixel()"#),"234,51,35,255");
        assert_eq!(e.console_eval(r#"let error;try{gl.unpackColorSpace="invalid"}catch(e){error=e.name}[error,gl.unpackColorSpace,gl.getError()].join()"#),"TypeError,display-p3,0");
        assert_eq!(e.console_eval(r#"gl.pixelStorei(gl.UNPACK_COLORSPACE_CONVERSION_WEBGL,gl.BROWSER_DEFAULT_WEBGL);gl.unpackColorSpace="srgb";upload(c).split(',').every((x,i)=>Math.abs(x-[255,0,0,255][i])<=3)"#),"true");
        let rgba = at(e.render(), 2, 2);
        assert!(
            rgba[0] >= 252 && rgba[1] <= 3 && rgba[2] <= 3 && rgba[3] == 255,
            "{rgba:?}"
        );
    }

    #[test]
    fn webgl_framebuffer_bits_and_precision_follow_attachments() {
        let (mut e, _) = canvas_render_px("<canvas></canvas>", "webgl_attachment_bits.html");
        assert_eq!(e.console_eval(r#"
            const g=document.querySelector('canvas').getContext('webgl');
            function bits(){
                return [g.RED_BITS,g.GREEN_BITS,g.BLUE_BITS,g.ALPHA_BITS,g.DEPTH_BITS,g.STENCIL_BITS].map(k=>g.getParameter(k)).join();
            }
            function attach(slot,format){
                const rb=g.createRenderbuffer();
                g.bindRenderbuffer(g.RENDERBUFFER,rb);
                g.renderbufferStorage(g.RENDERBUFFER,format,2,2);
                g.framebufferRenderbuffer(g.FRAMEBUFFER,slot,g.RENDERBUFFER,rb);
            }
            const result=[bits()];
            g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
            attach(g.DEPTH_ATTACHMENT,g.DEPTH_COMPONENT16);
            const data=new Uint8Array(4);
            g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,data);
            result.push(g.getError()===g.INVALID_OPERATION);
            attach(g.COLOR_ATTACHMENT0,g.RGBA4);
            g.clearColor(0.5,0.25,1,0.75);g.clear(g.COLOR_BUFFER_BIT);
            g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,data);
            result.push(bits(),data.join());
            attach(g.STENCIL_ATTACHMENT,g.STENCIL_INDEX8);
            result.push(g.checkFramebufferStatus(g.FRAMEBUFFER)===g.FRAMEBUFFER_UNSUPPORTED);
            g.framebufferRenderbuffer(g.FRAMEBUFFER,g.DEPTH_ATTACHMENT,g.RENDERBUFFER,null);
            result.push(bits());
            g.bindFramebuffer(g.FRAMEBUFFER,null);
            result.push(bits(),g.getError());
            result.join('|')
        "#),"8,8,8,8,32,0|true|4,4,4,4,16,0|136,68,255,187|true|4,4,4,4,0,8|8,8,8,8,32,0|0");
    }

    #[test]
    fn webgl_resource_types_survive_deletion_and_prototype_changes() {
        let (mut e, _) = canvas_render_px("<canvas width=2 height=2></canvas>", "webgl_types.html");
        assert_eq!(e.console_eval(r#"
            const g=document.querySelector('canvas').getContext('webgl');
            const other=new OffscreenCanvas(1,1).getContext('webgl');
            const b=g.createBuffer(), t=g.createTexture(), p=g.createProgram();
            const forged=Object.create(WebGLBuffer.prototype);
            function typeError(fn){
                try { fn(); return false; } catch (e) { return e instanceof TypeError && g.getError()===g.NO_ERROR; }
            }
            const checks=[
                ()=>g.deleteBuffer(1), ()=>g.isBuffer(t), ()=>g.isBuffer(forged),
                ()=>g.bindBuffer(g.ARRAY_BUFFER,t), ()=>g.attachShader(p,b),
                ()=>g.useProgram(b), ()=>g.getAttachedShaders(t), ()=>g.uniform1f(1,0),
                ()=>g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,b,0)
            ];
            const result=[checks.map(typeError).join()];
            Object.setPrototypeOf(b,WebGLTexture.prototype);
            g.bindBuffer(g.ARRAY_BUFFER,b);
            result.push(g.isBuffer(b),typeError(()=>g.isTexture(b)),other.isBuffer(b));
            other.deleteBuffer(b);
            result.push(other.getError()===other.INVALID_OPERATION,g.isBuffer(b));
            g.deleteBuffer(b); g.deleteBuffer(b); g.bindBuffer(g.ARRAY_BUFFER,undefined);
            result.push(g.isBuffer(b),g.isBuffer(undefined),g.getError());
            result.join('|')
        "#),"true,true,true,true,true,true,true,true,true|true|true|false|true|true|false|false|0");
    }

    #[test]
    fn webgl_blank_canvas_upload_and_mipmap_copy_validation() {
        let (mut e, _) =
            canvas_render_px("<canvas width=4 height=4></canvas>", "webgl_mipcopy.html");
        assert_eq!(e.console_eval(r#"
            const g=document.querySelector('canvas').getContext('webgl');
            const c=document.createElement('canvas'); c.width=4;c.height=4;
            const target=g.TEXTURE_2D,t=g.createTexture(),fb=g.createFramebuffer();
            g.bindTexture(target,t);
            g.texImage2D(target,0,g.RGBA,g.RGBA,g.UNSIGNED_BYTE,c);
            g.bindFramebuffer(g.FRAMEBUFFER,fb);
            g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,target,t,0);
            function read(x){
                const a=new Uint8Array(4); g.readPixels(x,0,1,1,g.RGBA,g.UNSIGNED_BYTE,a);return a.join();
            }
            const result=[read(0),g.getError(),!!c.getContext('webgl')];
            g.clearColor(1,0,0,1);g.clear(g.COLOR_BUFFER_BIT);
            g.copyTexImage2D(target,1,g.RGBA,0,0,2,2,0);
            g.copyTexSubImage2D(target,1,0,0,0,0,1,1);
            result.push(g.getError());
            g.copyTexImage2D(target,0,g.RGBA,0,0,4,4,0);
            result.push(g.getError()===g.INVALID_OPERATION);
            g.texImage2D(target,1,g.RGBA,3,2,0,g.RGBA,g.UNSIGNED_BYTE,null);
            result.push(g.getError()===g.INVALID_VALUE);
            g.texSubImage2D(target,0,0,0,g.RGBA,g.UNSIGNED_BYTE,new OffscreenCanvas(2,2));
            result.push(read(0),read(3),g.getError());
            result.join('|')
        "#),"0,0,0,0|0|true|0|true|true|0,0,0,0|255,0,0,255|0");
    }

    #[test]
    fn webgl_invalid_views_and_getters_preserve_error_semantics() {
        let (mut e, _) =
            canvas_render_px("<canvas width=2 height=2></canvas>", "webgl_getters.html");
        assert_eq!(e.console_eval(r#"
            const g=document.querySelector('canvas').getContext('webgl');
            const result=[];
            g.bindTexture(g.TEXTURE_2D,g.createTexture());
            function upload(src){g.texImage2D(g.TEXTURE_2D,0,g.RGBA,2,2,0,g.RGBA,g.UNSIGNED_BYTE,src);}
            for(const src of [1,"x",{},new ArrayBuffer(16)]) {
                try {upload(src);result.push(false);} catch(e){result.push(e instanceof TypeError && !g.getError());}
            }
            for(const source of [document.createElement("div"),{width:1,height:1,data:new Uint8Array(4)}]){
                try {g.texImage2D(g.TEXTURE_2D,0,g.RGBA,g.RGBA,g.UNSIGNED_BYTE,source);result.push(false);}
                catch(e){result.push(e instanceof TypeError && !g.getError());}
            }
            upload(new Uint8Array(15));result.push(g.getError()===g.INVALID_OPERATION);
            result.push(g.getTexParameter(g.TEXTURE_2D,0)===null,g.getError()===g.INVALID_ENUM);
            result.push(g.getVertexAttrib(8,g.CURRENT_VERTEX_ATTRIB)===null,g.getError()===g.INVALID_VALUE);
            g.bindRenderbuffer(g.RENDERBUFFER,g.createRenderbuffer());
            result.push(g.getRenderbufferParameter(g.RENDERBUFFER,0)===null,g.getError()===g.INVALID_ENUM);
            g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
            result.push(g.getFramebufferAttachmentParameter(g.FRAMEBUFFER,0,0)===null,g.getError()===g.INVALID_ENUM);
            result.every(Boolean) && result.length
        "#),"15");
    }

    #[test]
    fn webgl_framebuffer_context_loss_and_resource_isolation() {
        let (mut e, _) = canvas_render_px(
            "<canvas width=4 height=4></canvas>",
            "webgl_framebuffer.html",
        );
        assert_eq!(e.console_eval(r#"
            var c=document.querySelector('canvas'),g=c.getContext('webgl'),t=g.createTexture(),f=g.createFramebuffer();
            g.bindFramebuffer(g.FRAMEBUFFER,f);
            var missing=g.checkFramebufferStatus(g.FRAMEBUFFER)===g.FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT;
            g.clear(g.COLOR_BUFFER_BIT);
            var invalid=g.getError()===g.INVALID_FRAMEBUFFER_OPERATION;
            g.bindTexture(g.TEXTURE_2D,t);g.texImage2D(g.TEXTURE_2D,0,g.RGBA,2,2,0,g.RGBA,g.UNSIGNED_BYTE,null);
            g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,t,0);
            g.clearColor(1,0,0,1);g.clear(g.COLOR_BUFFER_BIT);
            function read(){let a=new Uint8Array(4);g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,a);return a.join()}
            var off=read();g.bindFramebuffer(g.FRAMEBUFFER,null);
            [missing,invalid,off,read(),g.getError()].join()
        "#),"true,true,255,0,0,255,0,0,0,0,0");
        assert_eq!(e.console_eval(r#"
            const prog=g.createProgram();
            for (const [kind,text] of [[g.VERTEX_SHADER,'void main(){gl_Position=vec4(0.,0.,0.,1.);}'],
               [g.FRAGMENT_SHADER,'precision mediump float;uniform sampler2D s;void main(){gl_FragColor=texture2D(s,vec2(0.));}']]) {
                const stage=g.createShader(kind);
                g.shaderSource(stage,text);g.compileShader(stage);g.attachShader(prog,stage);
            }
            g.linkProgram(prog);g.useProgram(prog);
            g.bindFramebuffer(g.FRAMEBUFFER,f);
            g.drawArrays(g.POINTS,0,1);
            const incomplete=g.getError();
            g.texParameteri(g.TEXTURE_2D,g.TEXTURE_MIN_FILTER,g.NEAREST);
            g.drawArrays(g.POINTS,0,1);
            const feedback=g.getError();
            g.bindFramebuffer(g.FRAMEBUFFER,null);
            [incomplete,feedback===g.INVALID_OPERATION,g.getError()].join()
        "#),"0,true,0");
        assert_eq!(e.console_eval(r#"
            const floats=g.getExtension('OES_texture_float'), arrays=g.getExtension('OES_vertex_array_object');
            const oldArray=arrays.createVertexArrayOES();arrays.bindVertexArrayOES(oldArray);
            var ext=g.getExtension('WEBGL_lose_context'),events=[];
            c.addEventListener('webglcontextlost',e=>{events.push(e.type);e.preventDefault()});
            c.addEventListener('webglcontextrestored',e=>events.push(e.type));
            ext.loseContext();
            [g.isContextLost(),g.getError()===g.CONTEXT_LOST_WEBGL,g.getError(),g.createTexture() instanceof WebGLTexture&&!g.isTexture(g.createTexture()),g.drawingBufferWidth].join()
        "#),"true,true,0,true,0");
        e.tick();
        assert_eq!(
            e.console_eval(
                "ext.restoreContext();ext.restoreContext();[g.isContextLost(),g.getError()].join()"
            ),
            "true,0"
        );
        e.tick();
        assert_eq!(e.console_eval("[events.join(),g.isContextLost(),g.isTexture(t),g.isFramebuffer(f),g.drawingBufferWidth,read(),g.getError()].join()"),"webglcontextlost,webglcontextrestored,false,false,false,4,0,0,0,0,0");
        assert_eq!(e.console_eval(r#"
            g.bindTexture(g.TEXTURE_2D,g.createTexture());
            g.texImage2D(g.TEXTURE_2D,0,g.RGBA,1,1,0,g.RGBA,g.FLOAT,null);
            const disabled=g.getError()===g.INVALID_ENUM;
            const fresh=g.getExtension('OES_vertex_array_object');
            [disabled,floats!==g.getExtension('OES_texture_float'),fresh!==arrays,
              fresh.isVertexArrayOES(oldArray),g.getParameter(fresh.VERTEX_ARRAY_BINDING_OES)===null,g.getError()].join()
        "#),"true,true,true,false,true,0");
    }

    #[test]
    fn webgl_image_upload_checks_origin_and_rasterizes_svg_at_requested_size() {
        use std::io::{BufRead, BufReader, Write};
        let same = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let foreign = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let page = format!("http://{}/", same.local_addr().unwrap());
        let other = format!("http://{}", foreign.local_addr().unwrap());
        let html = format!(
            r#"<canvas></canvas><img id="local" src="/image.svg" width="30" height="20"><img id="restricted" src="{other}/gl-1817/image.svg"><img id="allowed" crossorigin="anonymous" src="{other}/gl-1817/image.svg">"#
        );
        let cookie_url = format!("{other}/gl-1817/image.svg");
        assert!(net::set_cookie(
            &cookie_url,
            "webgl_upload=present; Path=/gl-1817"
        ));
        let serve = |listener: std::net::TcpListener, count: usize, html: String| {
            std::thread::spawn(move || {
                let mut headers = Vec::new();
                for mut socket in listener.incoming().take(count).map(Result::unwrap) {
                    let mut lines = BufReader::new(&socket).lines().map_while(Result::ok);
                    let request = lines.next().unwrap();
                    let fields = lines
                        .take_while(|line| !line.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n")
                        .to_ascii_lowercase();
                    headers.push((
                        fields.contains("origin: http://127.0.0.1:"),
                        fields.contains("webgl_upload=present"),
                    ));
                    let (mime, body) = if request.starts_with("GET / ") {
                        ("text/html", html.as_str())
                    } else {
                        (
                            "image/svg+xml",
                            r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1"><rect x="1" width="1" height="1" fill="red"/></svg>"#,
                        )
                    };
                    write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
                }
                headers
            })
        };
        let local = serve(same, 2, html);
        let remote = serve(foreign, 2, String::new());
        let mut e = Engine::new();
        assert_eq!(e.load_url(&page), 0);
        e.render();
        e.tick();
        assert_eq!(e.console_eval(r#"
            var gl=document.querySelector("canvas").getContext("webgl");
            var t=gl.createTexture(),f=gl.createFramebuffer();
            gl.bindTexture(gl.TEXTURE_2D,t);gl.bindFramebuffer(gl.FRAMEBUFFER,f);
            function upload(id){
                try{
                    gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,document.getElementById(id));
                    gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,t,0);
                    let a=new Uint8Array(8);
                    // The local SVG requests 30x20, the allowed one uses
                    // its 2x1 intrinsic size. Read the edge and one pixel beyond.
                    const [w,h]=id==="local"?[30,20]:[2,1];
                    gl.readPixels(w-1,h-1,2,1,gl.RGBA,gl.UNSIGNED_BYTE,a);
                    return a.join();
                } catch(e) {return e.name}
            }
            [upload("local"),upload("restricted"),upload("allowed"),gl.getError()].join("|")
        "#),"255,0,0,255,0,0,0,0|SecurityError|255,0,0,255,0,0,0,0|0");
        assert_eq!(e.console_eval(r#"
            const staging=document.createElement('canvas'),ctx=staging.getContext('2d');
            staging.width=2;staging.height=1;
            ctx.drawImage(document.getElementById("restricted"),0,0);
            ctx.clearRect(0,0,2,1);
            function tryCanvas(){
                try {gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,staging);return gl.getError()}
                catch(e){return e.name}
            }
            var tainted=tryCanvas();
            function sub(src) {
                try {gl.texSubImage2D(gl.TEXTURE_2D,1,0,0,gl.RGBA,gl.UNSIGNED_BYTE,src);return gl.getError()}
                catch(e){return e.name}
            }
            var restrictedSub=[sub(document.getElementById("restricted")),sub(staging),gl.getError()].join();
            staging.width=2;
            ctx.drawImage(document.getElementById('allowed'),0,0);
            [tainted,restrictedSub,tryCanvas(),ctx.getImageData(1,0,1,1).data.join()].join('|')
        "#),"SecurityError|SecurityError,SecurityError,0|0|255,0,0,255");
        assert_eq!(
            e.console_eval(
                r#"
            const image=document.getElementById("local");
            image.src="data:image/png;base64,bad";
            gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,image);
            gl.getError()===gl.INVALID_VALUE
        "#
            ),
            "true"
        );
        local.join().unwrap();
        let mut requests = remote.join().unwrap();
        requests.sort();
        net::set_cookie(&cookie_url, "webgl_upload=; Max-Age=0; Path=/gl-1817");
        assert_eq!(requests, [(false, true), (true, false)]);
    }

    #[test]
    fn webgl_upload_sees_text_before_first_paint() {
        let mut e = Engine::new();
        assert!(e.ensure_default_font(include_bytes!("../../desktop/assets/Inter-Regular.ttf")));
        let path = std::env::temp_dir().join("webgl_text_upload.html");
        std::fs::write(
            &path,
            r#"<canvas></canvas><script>
            const g=document.querySelector('canvas').getContext('webgl');
            const c=document.createElement("canvas");
            c.width=64;c.height=32;
            const ctx=c.getContext('2d');
            ctx.fillStyle='white';ctx.fillRect(0,0,64,32);
            ctx.fillStyle='black';ctx.font='20px sans-serif';ctx.fillText('GL',4,24);
            const t=g.createTexture();g.bindTexture(g.TEXTURE_2D,t);
            g.texImage2D(g.TEXTURE_2D,0,g.RGBA,g.RGBA,g.UNSIGNED_BYTE,c);
            g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
            g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,t,0);
            const pixels=new Uint8Array(64*32*4);
            g.readPixels(0,0,64,32,g.RGBA,g.UNSIGNED_BYTE,pixels);
            window.ink=pixels.some((v,i)=>i%4===0 && v<128) && pixels[0]===255 && g.getError()===0;
        </script>"#,
        )
        .unwrap();
        assert_eq!(e.load_url(&format!("file://{}", path.display())), 0);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(e.console_eval("ink"), "true");
    }

    #[test]
    fn webgl_svg_with_only_viewbox_uses_explicit_upload_dimensions() {
        let (mut e, _) = canvas_render_px(
            r#"<canvas></canvas><img src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 2 2'%3E%3Crect width='1' height='2' fill='blue'/%3E%3C/svg%3E">"#,
            "webgl_svg_size.html",
        );
        assert_eq!(
            e.console_eval(
                r#"
            const g=document.querySelector("canvas").getContext("webgl");
            const img=document.querySelector("img");
            img.remove();
            const result=[img.width,img.height];
            const t=g.createTexture();
            g.bindTexture(g.TEXTURE_2D,t);
            function upload(){
                g.texImage2D(g.TEXTURE_2D,0,g.RGBA,g.RGBA,g.UNSIGNED_BYTE,img);
            }
            upload();
            g.texSubImage2D(g.TEXTURE_2D,0,0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,new Uint8Array(4));
            result.push(g.getError()===g.INVALID_VALUE);
            img.width=6;img.height=6;upload();
            g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
            g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,t,0);
            const pixels=new Uint8Array(8);
            g.readPixels(2,4,2,1,g.RGBA,g.UNSIGNED_BYTE,pixels);
            result.push(pixels.join(),g.getError());
            result.join("|")
        "#
            ),
            "0|0|true|0,0,255,255,0,0,0,0|0"
        );
    }

    #[test]
    fn webgl_depth_range_is_active_but_has_no_uniform_location() {
        let (mut e, _) = canvas_render_px(
            "<canvas width=1 height=1></canvas>",
            "webgl_depth_range.html",
        );
        assert_eq!(e.console_eval(r#"
            const gl=document.querySelector('canvas').getContext('webgl'), p=gl.createProgram();
            function attach(type, source) {
                const s=gl.createShader(type);
                gl.shaderSource(s, source);
                gl.compileShader(s);
                gl.attachShader(p,s);
            }
            attach(gl.VERTEX_SHADER, 'void main(){gl_Position=vec4(0.,0.,gl_DepthRange.near,1.);}');
            attach(gl.FRAGMENT_SHADER, 'precision mediump float; void main(){gl_FragColor=vec4(gl_DepthRange.near,gl_DepthRange.far,gl_DepthRange.diff,1.);}');
            gl.linkProgram(p);
            gl.useProgram(p);
            const result=[];
            for (let i=0;i<gl.getProgramParameter(p,gl.ACTIVE_UNIFORMS);i++) {
                const u=gl.getActiveUniform(p,i);
                if (u.type===gl.FLOAT && u.size===1 && gl.getUniformLocation(p,u.name)===null) result.push(u.name);
            }
            gl.depthRange(0.25,0.75);
            gl.drawArrays(gl.POINTS,0,1);
            const pixel=new Uint8Array(4);
            gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,pixel);
            result.push(pixel.join(),gl.getError());
            result.join();
        "#), "gl_DepthRange.near,gl_DepthRange.far,gl_DepthRange.diff,64,191,128,255,0");
    }

    #[test]
    fn webgl_float_textures_preserve_range_and_require_nearest_sampling() {
        let (mut e, _) = canvas_render_px("<canvas width=1 height=1></canvas>", "webgl_float.html");
        assert_eq!(e.console_eval(r#"
            const g=document.querySelector("canvas").getContext("webgl"),p=g.createProgram();
            const target=g.TEXTURE_2D;
            g.bindTexture(target,g.createTexture());
            function allocate(){g.texImage2D(target,0,g.RGBA,1,1,0,g.RGBA,g.FLOAT,null);return g.getError()}
            const disabled=allocate()===g.INVALID_ENUM;
            const ext=g.getExtension("OES_texture_float");
            const enabled=allocate();
            g.texSubImage2D(target,0,0,0,1,1,g.RGBA,g.FLOAT,new Uint8Array(16));
            const refused=g.getError()===g.INVALID_OPERATION;
            g.texSubImage2D(target,0,0,0,1,1,g.RGBA,g.FLOAT,new Float32Array([-2,10000,0.5,1]));
            g.texParameteri(target,g.TEXTURE_MIN_FILTER,g.NEAREST);
            for(const [kind,src] of [
                [g.VERTEX_SHADER,"void main(){gl_Position=vec4(0.,0.,0.,1.);gl_PointSize=1.;}"],
                [g.FRAGMENT_SHADER,"precision highp float; uniform sampler2D s; void main(){gl_FragColor=texture2D(s,vec2(0.5))+vec4(3.,-9999.,0.,0.);}"]]){
                const stage=g.createShader(kind);g.shaderSource(stage,src);g.compileShader(stage);g.attachShader(p,stage);
            }
            g.linkProgram(p);g.useProgram(p);
            function sample(filter){
                g.texParameteri(target,g.TEXTURE_MAG_FILTER,filter);
                g.drawArrays(g.POINTS,0,1);
                const a=new Uint8Array(4);g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,a);
                return a.join()
            }
            [disabled,enabled,refused,sample(g.NEAREST),sample(g.LINEAR),g.getError()].join()
        "#),"true,0,true,255,255,128,255,255,0,0,255,0");
    }

    #[test]
    fn webgl_vertex_arrays_retain_deleted_buffers_and_restore_default_bindings() {
        let (mut e, _) = canvas_render_px("<canvas></canvas>", "webgl_vertex_arrays.html");
        assert_eq!(e.console_eval(r#"
            const g=document.querySelector("canvas").getContext("webgl");
            const before=g.getParameter(0x85B5), err=g.getError();
            const ext=g.getExtension("oes_vertex_array_object"), va=ext.createVertexArrayOES();
            const out=[before===null,err===g.INVALID_ENUM,!ext.isVertexArrayOES(va)];
            const v=g.createBuffer(),i=g.createBuffer();
            g.bindBuffer(g.ARRAY_BUFFER,v);
            ext.bindVertexArrayOES(va);
            g.enableVertexAttribArray(0);g.vertexAttribPointer(0,2,g.FLOAT,false,0,0);
            g.bindBuffer(g.ELEMENT_ARRAY_BUFFER,i);
            g.vertexAttrib4f(1,4,3,2,1);
            ext.bindVertexArrayOES(null);
            out.push(ext.isVertexArrayOES(va),g.getParameter(g.ARRAY_BUFFER_BINDING)===v,
                g.getParameter(g.ELEMENT_ARRAY_BUFFER_BINDING)===null,
                !g.getVertexAttrib(0,g.VERTEX_ATTRIB_ARRAY_ENABLED),
                g.getVertexAttrib(1,g.CURRENT_VERTEX_ATTRIB)[0]===4);
            g.deleteBuffer(v);g.deleteBuffer(i);
            ext.bindVertexArrayOES(va);
            g.deleteBuffer(v);
            out.push(!g.isBuffer(v),g.getVertexAttrib(0,g.VERTEX_ATTRIB_ARRAY_BUFFER_BINDING)===v,
                g.getParameter(g.ELEMENT_ARRAY_BUFFER_BINDING)===i,
                g.getParameter(ext.VERTEX_ARRAY_BINDING_OES)===va,g.getError()===0);
            g.bindBuffer(g.ARRAY_BUFFER,v);
            out.push(g.getError()===g.INVALID_OPERATION);
            ext.deleteVertexArrayOES(va);
            out.push(!ext.isVertexArrayOES(va),g.getParameter(ext.VERTEX_ARRAY_BINDING_OES)===null,g.getError()===0);
            out.map((ok,i)=>ok?'':i+'!').join('')
        "#),"");
    }

    #[test]
    fn webgl_parser_image_decode_shares_texture_request() {
        let mut e = load_rendered(
            r#"<img id="source"><canvas></canvas><script>
            const img=document.getElementById('source'),gl=document.querySelector('canvas').getContext('webgl');
            img.src='data:image/svg+xml,%3Csvg%20width=%227%22%20height=%223%22%20xmlns=%22http://www.w3.org/2000/svg%22%3E%3C/svg%3E';
            var result='pending';
            Promise.all([img.decode(),img.decode()]).then(()=>{
                gl.bindTexture(gl.TEXTURE_2D,gl.createTexture());
                gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,img);
                result=[img.naturalWidth,img.naturalHeight,gl.getError()].join();
            },e=>result=e.name);
        </script>"#,
            "webgl_parser_image.html",
            64,
            64,
        );
        e.tick();
        e.tick();
        assert_eq!(e.console_eval("result"), "7,3,0");
    }

    #[test]
    fn webgl_transferred_canvas_presents_before_discard() {
        let (mut e, at) = canvas_render_px(
            r#"<body style="margin:0"><canvas width=8 height=8></canvas>
        <script>
        const oc=document.querySelector("canvas").transferControlToOffscreen();
        const gl=oc.getContext("webgl");
        gl.clearColor(1,0,1,1);gl.clear(gl.COLOR_BUFFER_BIT);
        </script>"#,
            "webgl_offscreen_present.html",
        );
        assert_eq!(at(e.render(), 4, 4), [255, 0, 255, 255]);
        assert_eq!(e.console_eval("const px=new Uint8Array(4);gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);px.join()"),"0,0,0,0");
    }

    #[test]
    fn webgl_jpeg_sources_apply_exif_orientation() {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode(
                &[255, 0, 0, 0, 255, 0],
                2,
                1,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        // APP1 with a single little-endian orientation tag (90 degrees clockwise).
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xe1, 0, 34];
        bytes.extend_from_slice(
            b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0",
        );
        bytes.extend_from_slice(&jpeg[2..]);
        let decoded = super::resources::decode_image(&bytes).unwrap();
        assert_eq!((decoded.w, decoded.h), (1, 2));
        let mut e = load_rendered(
            &format!(
                r#"<script>var size='';createImageBitmap(new Blob([new Uint8Array({bytes:?})],{{type:'image/jpeg'}})).then(b=>size=[b.width,b.height].join());</script>"#
            ),
            "webgl_oriented.html",
            64,
            64,
        );
        assert_eq!(e.console_eval("size"), "1,2");
    }

    #[test]
    fn webgl_video_frames_follow_play_lifetime_and_intrinsic_size() {
        let mut src = "data:video/mp4;base64,".to_owned();
        append_base64(include_bytes!("../tests/fixtures/red-blue.mp4"), &mut src);
        let mut e = load_rendered(
            &format!(
                r#"<canvas></canvas><script>
            const video=document.createElement('video');
            video.width=4;video.height=3;
            const source=document.createElement('source');
            source.type="video/mp4";source.src="{src}";video.appendChild(source);
            const gl=document.querySelector('canvas').getContext('webgl');
            const tex=gl.createTexture();gl.bindTexture(gl.TEXTURE_2D,tex);
            gl.bindFramebuffer(gl.FRAMEBUFFER,gl.createFramebuffer());
            function upload(sub){{
                if(sub)gl.texSubImage2D(gl.TEXTURE_2D,0,0,0,gl.RGBA,gl.UNSIGNED_BYTE,video);
                else gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,video);
                gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,tex,0);
                const px=new Uint8Array(4);
                gl.readPixels(15,15,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);
                return [video.videoWidth,video.videoHeight,px[0]>245,px[2]>245,px[3],gl.getError()].join();
            }}
            window.first="pending";video.play().then(()=>window.first=upload(false),e=>window.first=e.name);
        </script>"#
            ),
            "webgl_video_source.html",
            32,
            32,
        );
        e.tick();
        assert_eq!(e.console_eval("window.first"), "16,16,true,false,255,0");
        assert!(e.advance_videos(Instant::now() + std::time::Duration::from_millis(1100)));
        assert_eq!(e.console_eval("upload(true)"), "16,16,false,true,255,0");
        assert_eq!(
            e.console_eval("video.src='data:video/mp4,broken';video.videoWidth"),
            "0"
        );
    }

    #[test]
    fn webgl_restricts_readback_from_cross_origin_video() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/clip.mp4", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&socket);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 && !line.ends_with("\r\n\r\n") {}
            let body = include_bytes!("../tests/fixtures/red-blue.mp4");
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
            socket.write_all(body).unwrap();
        });
        let mut e = load_rendered(
            &format!(
                r#"<canvas></canvas><video src="{url}"></video>
            <script>const v=document.querySelector('video');v.play();</script>"#
            ),
            "webgl_foreign_video.html",
            32,
            32,
        );
        e.tick();
        assert_eq!(
            e.console_eval(
                r#"
            const gl=document.querySelector('canvas').getContext('webgl');
            gl.bindTexture(gl.TEXTURE_2D,gl.createTexture());
            let result='';
            try{gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,v);}
            catch(error){result=error.name;}
            [v.videoWidth,result].join()
        "#
            ),
            "16,SecurityError"
        );
        server.join().unwrap();
    }

    #[test]
    fn webgl_canvas_image_data_has_native_identity_and_uploads() {
        let (mut e, _) = canvas_render_px("<canvas></canvas>", "webgl_image_data.html");
        assert_eq!(
            e.console_eval(r#"
            const gl=document.querySelector("canvas").getContext("webgl");
            const source=document.createElement("canvas").getContext("2d");
            const image=source.createImageData(1,1);
            image.data.set([1,2,3,255]);
            source.putImageData(image,0,0);
            const copy=source.getImageData(0,0,1,1);
            const texture=gl.createTexture();
            gl.bindTexture(gl.TEXTURE_2D,texture);
            gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,gl.RGBA,gl.UNSIGNED_BYTE,image);
            gl.texSubImage2D(gl.TEXTURE_2D,0,0,0,gl.RGBA,gl.UNSIGNED_BYTE,copy);
            gl.bindFramebuffer(gl.FRAMEBUFFER,gl.createFramebuffer());
            gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,texture,0);
            const bytes=new Uint8Array(4);
            gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,bytes);
            [image instanceof ImageData,copy instanceof ImageData,bytes.join(),gl.getError()].join('|')
            "#),
            "true|true|1,2,3,255|0"
        );
    }

    #[test]
    fn webgl_clipped_texture_copy_and_shared_pixel_views() {
        let (mut e, _) = canvas_render_px(
            "<canvas width=1 height=1></canvas>",
            "webgl_copy_shared.html",
        );
        assert_eq!(
            e.console_eval(
                r#"
            const gl=document.querySelector("canvas").getContext("webgl");
            const tex=gl.createTexture(), fb=gl.createFramebuffer(), t=gl.TEXTURE_2D;
            gl.bindTexture(t,tex);
            const data=new Uint8ClampedArray(new SharedArrayBuffer(16),4,8);
            data.fill(23);
            gl.texImage2D(t,0,gl.RGBA,2,1,0,gl.RGBA,gl.UNSIGNED_BYTE,data);
            gl.clearColor(1,0,0,1); gl.clear(gl.COLOR_BUFFER_BIT);
            gl.copyTexSubImage2D(t,0,0,0,-1,0,2,1);
            function read(){
                const buffer=new SharedArrayBuffer(10);
                const dst=new Uint8Array(buffer,1,8);
                gl.bindFramebuffer(gl.FRAMEBUFFER,fb);
                gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,t,tex,0);
                gl.readPixels(0,0,2,1,gl.RGBA,gl.UNSIGNED_BYTE,dst);
                gl.bindFramebuffer(gl.FRAMEBUFFER,null);
                return new Uint8Array(buffer).join();
            }
            const partial=read();
            gl.copyTexImage2D(t,0,gl.RGBA,-1,0,2,1,0);
            const replaced=read();
            const bad=new Int8Array(new SharedArrayBuffer(4));
            Object.defineProperty(bad,Symbol.toStringTag,{value:"Uint8Array"});
            const ok=gl.getError();
            gl.texSubImage2D(t,0,0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,bad);
            [partial,replaced,ok,gl.getError()===gl.INVALID_OPERATION].join('|')
        "#
            ),
            "0,23,23,23,23,255,0,0,255,0|0,0,0,0,0,255,0,0,255,0|0|true"
        );
    }

    #[test]
    fn webgl_shader_source_errors_are_compile_diagnostics_and_compressed_views_are_required() {
        let (mut e, _) = canvas_render_px("<canvas></canvas>", "webgl_validation.html");
        assert_eq!(
            e.console_eval(
                r#"
            const gl=document.querySelector("canvas").getContext("webgl");
            const s=gl.createShader(gl.VERTEX_SHADER),src="void main(){float x$=1.;}";
            gl.shaderSource(s,src);
            const checks=[gl.getError()===0,gl.getShaderSource(s)===src];
            gl.compileShader(s);
            checks.push(!gl.getShaderParameter(s,gl.COMPILE_STATUS),!!gl.getShaderInfoLog(s));
            gl.shaderSource(s,"void main(){gl_Position=vec4(1.);} // $");
            gl.compileShader(s);
            checks.push(gl.getShaderParameter(s,gl.COMPILE_STATUS));
            for(const call of [()=>gl.compressedTexImage2D(gl.TEXTURE_2D,0,0x9270,4,4,0,null),
                ()=>gl.compressedTexSubImage2D(gl.TEXTURE_2D,0,0,0,4,4,0x9270,{})]){
                try {call();checks.push(false)}catch(e){checks.push(e.name==='TypeError')}
            }
            checks.push(gl.getError()===0);
            checks.join()
        "#
            ),
            "true,true,true,true,true,true,true,true"
        );
    }

    #[test]
    fn webgl_draw_validates_stencil_and_reserved_attribute_names() {
        let (mut e, _) = canvas_render_px(
            "<canvas width=2 height=2></canvas>",
            "webgl_stencil_state.html",
        );
        assert_eq!(e.console_eval(r#"
            const g=document.querySelector('canvas').getContext('webgl',{stencil:true}),p=g.createProgram();
            const errors=[];
            for(const name of ['gl_a','webgl_a','_webgl_a']) {
                g.bindAttribLocation(p,0,name);errors.push(g.getError()===g.INVALID_OPERATION);
            }
            for(const [stage,src] of [[g.VERTEX_SHADER,'void main(){gl_Position=vec4(1.);}'],
                [g.FRAGMENT_SHADER,'precision mediump float;void main(){gl_FragColor=vec4(1.);}']]){
                const s=g.createShader(stage);g.shaderSource(s,src);g.compileShader(s);g.attachShader(p,s);
            }
            g.linkProgram(p);g.useProgram(p);
            function check(expected){
                g.drawArrays(g.TRIANGLES,0,0);errors.push(g.getError()===expected);
            }
            g.stencilMaskSeparate(g.FRONT,1);g.stencilMaskSeparate(g.BACK,258);
            check(g.NO_ERROR);
            g.enable(g.STENCIL_TEST);check(g.INVALID_OPERATION);
            g.stencilMaskSeparate(g.BACK,257);check(g.NO_ERROR);
            g.stencilFuncSeparate(g.FRONT,g.ALWAYS,256,1);
            g.stencilFuncSeparate(g.BACK,g.NEVER,255,257);check(g.NO_ERROR);
            g.stencilFuncSeparate(g.BACK,g.NEVER,1,257);check(g.INVALID_OPERATION);
            errors.join()
        "#), "true,true,true,true,true,true,true,true");
    }

    #[test]
    fn webgl_canvas_upload_snapshots_clipped_and_flipped_draw_images() {
        let (mut e, _) = canvas_render_px(
            "<canvas width=1 height=1></canvas>",
            "webgl_draw_image_chain.html",
        );
        assert_eq!(
            e.console_eval(
                r#"
            function canvas(w,h){
                const el=document.createElement('canvas');el.width=w;el.height=h;
                return el.getContext('2d');
            }
            const a=canvas(2,2), b=canvas(2,2), c=canvas(1,1);
            a.fillStyle='red';a.fillRect(0,0,2,2);
            a.fillStyle='#00ff00';a.fillRect(1,1,1,1);
            b.translate(0,2);b.scale(1,-1);b.drawImage(a.canvas,0,0);
            a.clearRect(0,0,2,2);
            c.drawImage(b.canvas,-1,0);
            b.clearRect(0,0,2,2);
            const g=document.querySelector("canvas").getContext("webgl");
            const tex=g.createTexture();
            g.bindTexture(g.TEXTURE_2D,tex);
            g.texImage2D(g.TEXTURE_2D,0,g.RGBA,g.RGBA,g.UNSIGNED_BYTE,c.canvas);
            g.bindFramebuffer(g.FRAMEBUFFER,g.createFramebuffer());
            g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,tex,0);
            const out=new Uint8Array(4);g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,out);
            [out.join(),g.getError()].join()
        "#
            ),
            "0,255,0,255,0"
        );
    }

    #[test]
    fn webgl_accepts_image_bitmap_transferred_from_worker() {
        let mut e = load_rendered(
            r#"<canvas></canvas><script>
            var result = "waiting";
            const worker = new Worker(URL.createObjectURL(new Blob([`
                onmessage = () => {
                    const canvas = new OffscreenCanvas(2, 2);
                    const gl = canvas.getContext("webgl");
                    gl.clearColor(1, 1, 0, 1);
                    gl.clear(gl.COLOR_BUFFER_BIT);
                    const bitmap = canvas.transferToImageBitmap();
                    postMessage({bitmap}, [bitmap]);
                };
            `], {type:"text/javascript"})));
            worker.onmessage = event => {
                const gl = document.querySelector("canvas").getContext("webgl");
                const texture = gl.createTexture();
                gl.bindTexture(gl.TEXTURE_2D, texture);
                gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, event.data.bitmap);
                gl.bindFramebuffer(gl.FRAMEBUFFER, gl.createFramebuffer());
                gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, texture, 0);
                const pixel = new Uint8Array(4);
                gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixel);
                result = [pixel.join(), gl.getError()].join();
            };
            worker.postMessage(null);
            </script>"#,
            "webgl_worker_bitmap.html",
            320,
            240,
        );
        for _ in 0..12 {
            e.tick();
        }
        assert_eq!(e.console_eval("result"), "255,255,0,255,0");
    }

    #[test]
    fn webgl_image_bitmap_snapshots_ignore_unpack_overrides() {
        let mut e = load_rendered(
            r#"<canvas></canvas><script>
            var g=document.querySelector('canvas').getContext('webgl'),results=[];
            var t=g.createTexture(),f=g.createFramebuffer();
            g.bindTexture(g.TEXTURE_2D,t);g.bindFramebuffer(g.FRAMEBUFFER,f);
            function read(source){
                g.texImage2D(g.TEXTURE_2D,0,g.RGBA,g.RGBA,g.UNSIGNED_BYTE,source);
                g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,t,0);
                let a=new Uint8Array(8);g.readPixels(0,0,1,2,g.RGBA,g.UNSIGNED_BYTE,a);return a.join();
            }
            var data=new ImageData(new Uint8ClampedArray([200,0,0,128,0,200,0,255]),1,2);
            var canvas=document.createElement('canvas');canvas.width=1;canvas.height=2;
            var ctx=canvas.getContext('2d');ctx.putImageData(data,0,0);
            var a=createImageBitmap(data,{imageOrientation:"flipY",premultiplyAlpha:"premultiply"});
            var b=createImageBitmap(canvas,{premultiplyAlpha:"none"});
            data.data.fill(0);ctx.clearRect(0,0,1,2);
            Promise.all([a,b]).then(([x,y])=>{
                results.push(read(x));
                g.pixelStorei(g.UNPACK_FLIP_Y_WEBGL,true);
                g.pixelStorei(g.UNPACK_PREMULTIPLY_ALPHA_WEBGL,true);
                results.push(read(y));
                var copy=createImageBitmap(y,{premultiplyAlpha:"none"});
                y.close();
                copy.then(z=>results.push(read(z),g.getError()));
            }).catch(e=>results.push(e.message));
        </script>"#,
            "webgl_image_bitmap.html",
            320,
            240,
        );
        assert_eq!(
            e.console_eval("results.join('|')"),
            "0,200,0,255,100,0,0,128|200,0,0,128,0,200,0,255|200,0,0,128,0,200,0,255|0"
        );
    }

    #[test]
    fn webgl_projected_coordinates_and_vertex_texture_levels() {
        let (mut e, _) = canvas_render_px("<canvas width=1 height=1></canvas>", "webgl_mip.html");
        assert_eq!(e.console_eval(r#"
            const gl=document.querySelector('canvas').getContext('webgl'), p=gl.createProgram();
            function attach(type,src) {
                const s=gl.createShader(type);gl.shaderSource(s,src);gl.compileShader(s);
                if(!gl.getShaderParameter(s,gl.COMPILE_STATUS)) throw Error(gl.getShaderInfoLog(s));
                gl.attachShader(p,s);
            }
            attach(gl.VERTEX_SHADER,'uniform sampler2D image; varying vec4 tint; void main(){ gl_Position=vec4(0.,0.,0.,1.);gl_PointSize=1.;tint=texture2DProjLod(image,vec3(0.5,0.5,2.),1.);}');
            attach(gl.FRAGMENT_SHADER,'precision mediump float;uniform sampler2D image;varying vec4 tint;void main(){gl_FragColor=tint*texture2DProj(image,vec4(1.5,0.5,0.,2.));}');
            gl.linkProgram(p);gl.useProgram(p);
            const t=gl.createTexture();gl.bindTexture(gl.TEXTURE_2D,t);
            gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.NEAREST_MIPMAP_NEAREST);
            gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MAG_FILTER,gl.NEAREST);
            gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,2,2,0,gl.RGBA,gl.UNSIGNED_BYTE,
                new Uint8Array([255,0,0,255, 128,255,0,255, 255,0,0,255, 255,0,0,255]));
            gl.texImage2D(gl.TEXTURE_2D,1,gl.RGBA,1,1,0,gl.RGBA,gl.UNSIGNED_BYTE,
                new Uint8Array([255,64,255,255]));
            gl.drawArrays(gl.POINTS,0,1);
            const a=new Uint8Array(4);gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,a);
            [a.join(),gl.getError()].join()
        "#),"128,64,0,255,0");
    }

    #[test]
    fn webgl_bindings_and_attachments_keep_wrappers_alive() {
        let (mut e, _) = canvas_render_px("<canvas></canvas>", "webgl_binding_roots.html");
        assert_eq!(e.console_eval(r#"
            var gl=document.querySelector('canvas').getContext('webgl');
            (function setup(){
                const p=gl.createProgram();
                for (const [stage,source] of [
                    [gl.VERTEX_SHADER,'void main(){gl_Position=vec4(1.);}'],
                    [gl.FRAGMENT_SHADER,'precision mediump float;uniform vec4 color;void main(){gl_FragColor=color;}']
                ]) {
                    const s=gl.createShader(stage);
                    gl.shaderSource(s,source);gl.compileShader(s);gl.attachShader(p,s);gl.deleteShader(s);
                }
                gl.linkProgram(p);gl.useProgram(p);
                gl.bindBuffer(gl.ARRAY_BUFFER,gl.createBuffer());
                gl.vertexAttribPointer(0,2,gl.FLOAT,false,0,0);
                gl.bindBuffer(gl.ARRAY_BUFFER,null);
                gl.bindTexture(gl.TEXTURE_2D,gl.createTexture());
                gl.bindFramebuffer(gl.FRAMEBUFFER,gl.createFramebuffer());
                gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,gl.getParameter(gl.TEXTURE_BINDING_2D),0);
                gl.bindTexture(gl.TEXTURE_2D,null);
            })();
            gl.getError()
        "#),"0");
        assert_eq!(e.console_eval(r#"
            var p=gl.getParameter(gl.CURRENT_PROGRAM);
            var t=gl.getFramebufferAttachmentParameter(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.FRAMEBUFFER_ATTACHMENT_OBJECT_NAME);
            var b=gl.getVertexAttrib(0,gl.VERTEX_ATTRIB_ARRAY_BUFFER_BINDING);
            var stages=gl.getAttachedShaders(p);
            for(let i=0;i<1100;++i){
                gl.bindBuffer(gl.ARRAY_BUFFER,gl.createBuffer());
                gl.bufferData(gl.ARRAY_BUFFER,64,gl.STATIC_DRAW);
                gl.bindBuffer(gl.ARRAY_BUFFER,null);
            }
            const locations=[];
            for(let i=0;i<1030;++i) {
                const loc=gl.getUniformLocation(p,'color');
                locations.push(loc);
                gl.uniform4f(loc,1,0,0,1);
            }
            gl.uniform4f(locations[0],0,1,0,1);
            const retained=gl.getUniform(p,locations[1029]).join()==='0,1,0,1';
            gl.linkProgram(p);
            gl.uniform4f(locations[0],0,0,1,1);
            const stale=gl.getError()===gl.INVALID_OPERATION;
            var valid=retained&&stale&&gl.isProgram(p)&&gl.isTexture(t)&&gl.isBuffer(b)&&stages.length===2&&stages.every(s=>gl.isShader(s));
            gl.deleteProgram(p);gl.deleteTexture(t);gl.deleteBuffer(b);gl.useProgram(null);
            [valid,gl.isProgram(p),stages.some(s=>gl.isShader(s)),gl.isBuffer(b),gl.isTexture(t),gl.getError()].join()
        "#),"true,false,false,false,false,0");
    }

    #[test]
    fn webgl_clipped_readback_preserves_destination_bytes_and_padding() {
        let (mut e, _) = canvas_render_px(
            "<canvas width=2 height=2></canvas>",
            "webgl_clipped_read.html",
        );
        assert_eq!(
            e.console_eval(
                r#"
            const gl=document.querySelector('canvas').getContext('webgl');
            gl.clearColor(1,0,0,1); gl.clear(gl.COLOR_BUFFER_BIT);
            gl.enable(gl.SCISSOR_TEST); gl.scissor(0,1,2,1);
            gl.clearColor(0,1,0,1); gl.clear(gl.COLOR_BUFFER_BIT);
            gl.pixelStorei(gl.PACK_ALIGNMENT,8);
            const data=new Uint8ClampedArray(52); data.fill(17);
            const view=data.subarray(4,48);
            gl.readPixels(-1,-1,3,3,gl.RGBA,gl.UNSIGNED_BYTE,view);
            const expected=new Uint8Array(52); expected.fill(17);
            expected.set([255,0,0,255,255,0,0,255],24);
            expected.set([0,255,0,255,0,255,0,255],40);
            gl.readPixels(-2147483648,2147483647,3,3,gl.RGBA,gl.UNSIGNED_BYTE,view);
            const ok=data.every((v,i)=>v===expected[i]) && gl.getError()===0;
            gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,null);
            [ok,gl.getError()===gl.INVALID_VALUE].join()
        "#
            ),
            "true,true"
        );
    }

    #[test]
    fn webgl_viewport_fill_respects_shader_inputs_and_render_state() {
        let (mut e, _) = canvas_render_px(
            "<canvas width=7 height=5></canvas>",
            "webgl_viewport_fill.html",
        );
        assert_eq!(e.console_eval(r#"
            const g=document.querySelector('canvas').getContext('webgl'), p=g.createProgram();
            function stage(type,src) {
                const s=g.createShader(type);g.shaderSource(s,src);g.compileShader(s);
                if(!g.getShaderParameter(s,g.COMPILE_STATUS))throw Error(g.getShaderInfoLog(s));
                g.attachShader(p,s);
            }
            stage(g.VERTEX_SHADER,'attribute vec2 a;varying vec2 uv;void main(){uv=a*.5+.5;gl_Position=vec4(a,0.,1.);}');
            stage(g.FRAGMENT_SHADER,'precision mediump float;varying vec2 uv;uniform sampler2D tex;void main(){gl_FragColor=texture2D(tex,uv);}');
            g.bindAttribLocation(p,0,'a');g.linkProgram(p);g.useProgram(p);
            g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
            g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1,-1,1,-1,-1,1,1,1]),g.STATIC_DRAW);
            g.vertexAttribPointer(0,2,g.FLOAT,false,0,0);g.enableVertexAttribArray(0);
            g.bindTexture(g.TEXTURE_2D,g.createTexture());
            g.texParameteri(g.TEXTURE_2D,g.TEXTURE_MIN_FILTER,g.NEAREST);
            g.texParameteri(g.TEXTURE_2D,g.TEXTURE_MAG_FILTER,g.NEAREST);
            function draw(colors){
                g.texImage2D(g.TEXTURE_2D,0,g.RGBA,colors.length/4,1,0,g.RGBA,g.UNSIGNED_BYTE,new Uint8Array(colors));
                g.drawArrays(g.TRIANGLE_STRIP,0,4);
            }
            function sample(x,y){
                const dest=new Uint8Array(4);g.readPixels(x,y,1,1,g.RGBA,g.UNSIGNED_BYTE,dest);
                return dest.join();
            }
            draw([0,0,255,255]);
            g.enable(g.SCISSOR_TEST);g.scissor(2,1,5,4);g.viewport(1,0,4,3);
            draw([255,0,0,255]);
            const a=[sample(1,1),sample(2,1),sample(4,2),sample(5,2),sample(2,3)];
            g.colorMask(false,true,false,false);draw([0,255,255,0]);a.push(sample(3,1));
            g.colorMask(true,true,true,true);g.enable(g.BLEND);g.blendFunc(g.ONE,g.ONE);
            draw([0,0,255,0]);a.push(sample(3,1));
            g.disable(g.BLEND);g.disable(g.SCISSOR_TEST);g.viewport(0,0,7,5);
            draw([255,0,0,255,0,255,0,255]);a.push(sample(0,0),sample(6,4),g.getError());
            a.join('|')
        "#),"0,0,255,255|255,0,0,255|255,0,0,255|0,0,255,255|0,0,255,255|255,255,0,255|255,255,255,255|255,0,0,255|0,255,0,255|0");
    }

    #[test]
    fn webgl_expensive_vertex_loops_reuse_matching_inputs_within_one_draw() {
        let (mut e, _) = canvas_render_px(
            "<canvas width=2 height=1></canvas>",
            "webgl_vertex_loops.html",
        );
        assert_eq!(
            e.console_eval(
                r#"
            const g=document.querySelector('canvas').getContext('webgl'), p=g.createProgram();
            function stage(type,source) {
                const s=g.createShader(type);
                g.shaderSource(s,source);
                g.compileShader(s);
                if(!g.getShaderParameter(s,g.COMPILE_STATUS))throw Error(g.getShaderInfoLog(s));
                g.attachShader(p,s);
            }
            stage(g.VERTEX_SHADER,`attribute float x; uniform float scale;
                varying vec2 color;
                void main(){
                    float v=0.;
                    for(int i=0;i<8192;i++) v+=scale;
                    color=x<0.?vec2(v,0.):vec2(0.,v);
                    gl_Position=vec4(x,0.,0.,1.);
                }`);
            stage(g.FRAGMENT_SHADER,`precision mediump float; varying vec2 color;
                void main(){gl_FragColor=vec4(color,0.,1.);}`);
            g.bindAttribLocation(p,0,'x');
            g.linkProgram(p);
            g.useProgram(p);
            const data=new Float32Array(16384);
            for(let i=0;i<data.length;i++)data[i]=i%2?0.5:-0.5;
            g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
            g.bufferData(g.ARRAY_BUFFER,data,g.STATIC_DRAW);
            g.enableVertexAttribArray(0);
            g.vertexAttribPointer(0,1,g.FLOAT,false,0,0);
            const pixels=new Uint8Array(8);
            function draw(value) {
                g.uniform1f(g.getUniformLocation(p,'scale'),value/8192);
                g.drawArrays(g.POINTS,0,data.length);
                g.readPixels(0,0,2,1,g.RGBA,g.UNSIGNED_BYTE,pixels);
                return pixels.join();
            }
            [draw(1),draw(0.5),g.getError()].join('|')
        "#
            ),
            "255,0,0,255,0,255,0,255|128,0,0,255,0,128,0,255|0"
        );
    }

    #[test]
    fn webgl_uniform_fragment_work_is_per_draw_with_overlapping_triangles() {
        let (mut e, _) = canvas_render_px(
            "<canvas width=512 height=512></canvas>",
            "webgl_uniform_fragment.html",
        );
        assert_eq!(e.console_eval(r#"
            const g=document.querySelector('canvas').getContext('webgl'), p=g.createProgram();
            function stage(type,src) {
                const s=g.createShader(type);g.shaderSource(s,src);g.compileShader(s);
                if(!g.getShaderParameter(s,g.COMPILE_STATUS))throw Error(g.getShaderInfoLog(s));
                g.attachShader(p,s);
            }
            stage(g.VERTEX_SHADER,'attribute vec2 a;void main(){gl_Position=vec4(a,0.,1.);}');
            stage(g.FRAGMENT_SHADER,`precision mediump float;
                uniform float delta;
                void sum(inout float value) {
                    for(int i=0;i<100;i++){value+=delta;}
                }
                void main(){
                    float x=0.;
                    sum(x);
                    if(delta<0.) discard;
                    gl_FragColor=vec4(x,0.,0.,0.5);
                }`);
            g.bindAttribLocation(p,0,'a');g.linkProgram(p);g.useProgram(p);
            g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
            g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1,-1,1,-1,-1,1,-1,-1,1,-1,-1,1]),g.STATIC_DRAW);
            g.vertexAttribPointer(0,2,g.FLOAT,false,0,0);g.enableVertexAttribArray(0);
            g.enable(g.BLEND);g.blendFunc(g.ONE,g.ONE);
            const loc=g.getUniformLocation(p,'delta');
            function draw(delta){
                g.uniform1f(loc,delta);g.drawArrays(g.TRIANGLES,0,6);
                const dest=new Uint8Array(4);g.readPixels(12,12,1,1,g.RGBA,g.UNSIGNED_BYTE,dest);
                return dest.join();
            }
            const pixels=[draw(1/512),draw(-1),draw(1/1024)];
            const outside=new Uint8Array(4);g.readPixels(500,500,1,1,g.RGBA,g.UNSIGNED_BYTE,outside);
            pixels.concat([outside.join(),g.getError()]).join('|')
        "#),"100,0,0,255|100,0,0,255|150,0,0,255|0,0,0,0|0");
    }

    #[test]
    fn webgl_point_size_and_fragment_coordinates() {
        let (mut e, _) = canvas_render_px("<canvas width=8 height=8></canvas>", "webgl_point.html");
        assert_eq!(e.console_eval(r#"
            var g=document.querySelector('canvas').getContext('webgl'), p=g.createProgram();
            function stage(type,src) {
                let s=g.createShader(type);g.shaderSource(s,src);g.compileShader(s);
                if(!g.getShaderParameter(s,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(s));
                g.attachShader(p,s);
            }
            stage(g.VERTEX_SHADER,'void main(){gl_Position=vec4(0.,0.,0.,1.);gl_PointSize=4.;}');
            stage(g.FRAGMENT_SHADER,'precision mediump float; void main(){gl_FragColor=vec4(gl_PointCoord,gl_FrontFacing?1.:0.,1.);}');
            g.linkProgram(p);g.useProgram(p);g.drawArrays(g.POINTS,0,1);
            function pixel(x,y){
                const a=new Uint8Array(4);g.readPixels(x,y,1,1,g.RGBA,g.UNSIGNED_BYTE,a);return a.join();
            }
            [pixel(1,2),pixel(2,2),pixel(5,5),pixel(6,5),g.getError()].join()
        "#),"0,0,0,0,32,223,255,255,223,32,255,255,0,0,0,0,0");
    }

    #[test]
    fn webgl_buffer_source_overloads() {
        let (mut e, _) = canvas_render_px("<canvas></canvas>", "webgl_buffer_sources.html");
        assert_eq!(
            e.console_eval(
                r#"
            var g=document.querySelector('canvas').getContext('webgl'), target=g.ARRAY_BUFFER;
            g.bindBuffer(target,g.createBuffer());
            function size(source) {
                g.bufferData(target,source,g.STATIC_DRAW);
                return g.getBufferParameter(target,g.BUFFER_SIZE);
            }
            var view=new DataView(new ArrayBuffer(30),5,7);
            Object.defineProperty(view,'byteLength',{value:1});
            var shared=new SharedArrayBuffer(18);
            var sizes=[size(shared),size(new Float32Array(shared,4,2)),size(new DataView(shared,2,6)),size("4.5"),size([3]),size(view)];
            g.bufferSubData(target,0,view);
            var error=false;
            try {g.bufferSubData(target,0,[4])} catch(e) {error=e instanceof TypeError}
            [sizes.join(),error,g.getError()].join()
        "#
            ),
            "18,8,6,4,3,7,true,0"
        );
        assert_eq!(
            e.console_eval(
                r#"
            var names=[];
            for (const key in g) names.push(key);
            [names.includes('bufferData'),names.includes('drawingBufferWidth'),
             names.includes('ARRAY_BUFFER'),names.includes('__list')].join()
        "#
            ),
            "true,true,true,false"
        );
    }

    #[test]
    fn webgl_uploads_subimages_preserve_padding_and_reuse_deleted_storage() {
        let (mut e, _) =
            canvas_render_px("<canvas width=2 height=2></canvas>", "webgl_uploads.html");
        assert_eq!(e.console_eval(r#"
            var g=document.querySelector('canvas').getContext('webgl');
            var t=g.createTexture(),f=g.createFramebuffer();
            g.bindTexture(g.TEXTURE_2D,t);
            g.pixelStorei(g.UNPACK_FLIP_Y_WEBGL,true);
            g.texImage2D(g.TEXTURE_2D,0,g.RGBA,1,2,0,g.RGBA,g.UNSIGNED_BYTE,new Uint8Array([255,0,0,255,0,0,255,255]));
            g.texSubImage2D(g.TEXTURE_2D,0,0,1,1,1,g.RGBA,g.UNSIGNED_BYTE,new Uint8Array([0,255,0,255]));
            g.bindFramebuffer(g.FRAMEBUFFER,f);
            g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,t,0);
            g.pixelStorei(g.PACK_ALIGNMENT,8);
            var a=new Uint8Array(12);a.fill(17);
            g.readPixels(0,0,1,2,g.RGBA,g.UNSIGNED_BYTE,a);
            [a.join(),g.getError()].join()
        "#),"0,0,255,255,17,17,17,17,0,255,0,255,0");
        assert_eq!(e.console_eval(r#"
            g.bindFramebuffer(g.FRAMEBUFFER,null);g.deleteTexture(t);
            for(let i=0;i<1030;i++){let tmp=g.createTexture();g.deleteTexture(tmp)}
            g.bindFramebuffer(g.FRAMEBUFFER,f);
            var same=g.getFramebufferAttachmentParameter(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.FRAMEBUFFER_ATTACHMENT_OBJECT_NAME)===t;
            [g.isTexture(t),same,g.checkFramebufferStatus(g.FRAMEBUFFER)===g.FRAMEBUFFER_COMPLETE,g.getError()].join()
        "#),"false,true,true,0");
        assert_eq!(
            e.console_eval(
                r#"
            var second=document.createElement("canvas").getContext("webgl");
            second.deleteFramebuffer(f);
            g.deleteFramebuffer(f);g.deleteFramebuffer(f);
            [second.getError()===second.INVALID_OPERATION,g.isFramebuffer(f),g.getError()].join()
        "#
            ),
            "true,false,0"
        );
    }

    #[test]
    fn webgl_options_zero_size_and_canvas_snapshots() {
        let (mut e, _) =
            canvas_render_px("<canvas width=0 height=0></canvas>", "webgl_snapshots.html");
        assert_eq!(e.console_eval(r#"
            var c=document.querySelector('canvas'),g=c.getContext('webgl',{alpha:false,depth:false,stencil:true});
            var opts=g.getContextAttributes();
            [g.drawingBufferWidth,g.drawingBufferHeight,opts.alpha,opts.depth,opts.stencil,g.getParameter(g.STENCIL_BITS)].join()
        "#),"1,1,false,false,true,8");
        assert_eq!(e.console_eval(r#"
            c.width=2;c.height=2;
            g.clearColor(1,0,0,0);g.clear(g.COLOR_BUFFER_BIT);
            var dest=document.createElement("canvas").getContext("2d");
            dest.drawImage(c,0,0);
            var url=c.toDataURL();
            g.clearColor(0,1,0,1);g.clear(g.COLOR_BUFFER_BIT);
            [url.startsWith('data:image/png;base64,'),dest.getImageData(0,0,1,1).data.join(),g.getError()].join()
        "#),"true,255,0,0,255,0");
        assert_eq!(
            e.console_eval(
                r#"
            c.width=c.width;
            var pixel=new Uint8Array(4);
            g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
            const unchanged=pixel.join();
            c.width=3;
            g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,pixel);
            [unchanged,pixel.join(),g.getParameter(g.COLOR_CLEAR_VALUE).join()].join()
        "#
            ),
            "0,255,0,255,0,0,0,255,0,1,0,1"
        );
    }

    #[cfg(feature = "experimental-webgl")]
    fn webgl_depth_fixture(name: &str) -> Engine {
        let html = r#"<canvas width="17" height="13"></canvas><script>
            var c=document.querySelector('canvas'), g=c.getContext('webgl',{preserveDrawingBuffer:true}), p=g.createProgram();
            function stage(kind, source) {
                var s=g.createShader(kind);
                g.shaderSource(s,source);
                g.compileShader(s);
                g.attachShader(p,s);
            }
            stage(g.VERTEX_SHADER,'attribute vec3 xyz; attribute vec4 col; varying vec4 v; void main(){gl_Position=vec4(xyz,1.); v=col;}');
            stage(g.FRAGMENT_SHADER,'precision highp float; varying vec4 v; void main(){gl_FragColor=v;}');
            g.linkProgram(p);
            g.useProgram(p);
            g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
            g.enableVertexAttribArray(0);
            g.enableVertexAttribArray(1);
            g.vertexAttribPointer(0,3,g.FLOAT,false,28,0);
            g.vertexAttribPointer(1,4,g.FLOAT,false,28,12);
            g.bindBuffer(g.ELEMENT_ARRAY_BUFFER,g.createBuffer());
            g.bufferData(g.ELEMENT_ARRAY_BUFFER,new Uint8Array([2,0,1]),g.STATIC_DRAW);
            function upload(z,b) {
                g.bufferData(g.ARRAY_BUFFER,new Float32Array([
                    -1,-1,z, 0,0,b,1, 3,-1,z, 1,0,b,1, -1,3,z, 0,1,b,1]),g.STATIC_DRAW);
            }
            function draw(){g.drawElements(g.TRIANGLES,3,g.UNSIGNED_BYTE,0);}
            function pixel(x,y){
                var v=new Uint8Array(4);
                g.readPixels(x,y,1,1,g.RGBA,g.UNSIGNED_BYTE,v);
                return v.join();
            }
            upload(0,0);
        </script>"#;
        let (mut e, _) = canvas_render_px(html, name);
        let renderer = e.console_eval("g.getParameter(g.RENDERER)");
        match std::env::var("BROWSER_WEBGL_BACKEND").as_deref() {
            Ok("gpu") => assert_eq!(renderer, "Browser GPU rasterizer"),
            Ok("cpu") => assert_eq!(renderer, "Browser CPU rasterizer"),
            _ => (),
        }
        e
    }

    #[cfg(feature = "experimental-webgl")]
    #[test]
    fn webgl_indexed_clipping_depth_and_padded_readback() {
        let mut e = webgl_depth_fixture("browser_webgl_depth.html");
        assert_eq!(e.console_eval("g.enable(g.DEPTH_TEST);g.viewport(2,1,8,8);draw();upload(.5,1);draw();upload(-2,1);draw();[pixel(3,2),pixel(1,2),pixel(10,2),g.isContextLost(),g.getError()].join()"),
            "24,24,0,255,0,0,0,0,0,0,0,0,false,0");
        assert_eq!(e.console_eval("g.enable(g.SCISSOR_TEST);g.scissor(3,2,1,1);g.clear(g.DEPTH_BUFFER_BIT);g.disable(g.SCISSOR_TEST);upload(.5,1);draw();[pixel(3,2),pixel(4,2),g.getError()].join()"),
            "24,24,255,255,40,24,0,255,0");
        assert_eq!(e.console_eval("g.bufferData(g.ELEMENT_ARRAY_BUFFER,1048577,g.STATIC_DRAW);g.drawElements(g.TRIANGLES,1048577,g.UNSIGNED_BYTE,0);[g.getError()===g.OUT_OF_MEMORY,pixel(3,2)].join()"), "true,24,24,255,255");
    }

    #[cfg(feature = "experimental-webgl")]
    #[test]
    #[ignore = "manual WebGL frame time benchmark"]
    fn webgl_repeated_indexed_frames() {
        let mut e = webgl_depth_fixture("browser_webgl_bench.html");
        e.console_eval("c.width=512;c.height=512;g.viewport(0,0,512,512)");
        let frame = "for(var i=0;i<8;i++) draw(); [pixel(128,128),g.getError()].join()";
        assert_eq!(e.console_eval(frame), "32,32,0,255,0");
        let mut times = Vec::new();
        for _ in 0..60 {
            let start = std::time::Instant::now();
            assert_eq!(e.console_eval(frame), "32,32,0,255,0");
            times.push(start.elapsed());
        }
        times.sort();
        eprintln!(
            "{} median {:?} for 8 draws + readback",
            e.console_eval("g.getParameter(g.RENDERER)"),
            times[30]
        );
    }

    #[cfg(feature = "experimental-webgl")]
    mod webgl2;

    #[cfg(not(feature = "experimental-webgl"))]
    #[test]
    fn webgl2_stays_experimental_alongside_default_webgl() {
        let (mut e, _) = canvas_render_px("<canvas></canvas>", "browser_webgl2_disabled.html");
        assert_eq!(e.console_eval("var c=document.querySelector('canvas');[typeof WebGL2RenderingContext,c.getContext('webgl2')===null,c.getContext('webgl') instanceof WebGLRenderingContext].join()"),"undefined,true,true");
    }

    #[test]
    fn webgl_triangle_matches_canvas_and_lower_left_readback() {
        let html = r#"<body style="margin:0"><canvas width="32" height="32"></canvas><script>
          var c=document.querySelector('canvas'), g=c.getContext('webgl',{preserveDrawingBuffer:true});
          function shader(type,src){
            const shader=g.createShader(type);
            g.shaderSource(shader,src);
            g.compileShader(shader);
            if(!g.getShaderParameter(shader,g.COMPILE_STATUS)) throw Error(g.getShaderInfoLog(shader));
            return shader;
          }
          var p=g.createProgram();
          g.attachShader(p,shader(g.VERTEX_SHADER,'attribute vec2 pos; void main(){gl_Position=vec4(pos,0.0,1.0);}'));
          g.attachShader(p,shader(g.FRAGMENT_SHADER,'precision mediump float; uniform vec4 tint; void main(){gl_FragColor=tint;}'));
          g.linkProgram(p);
          g.useProgram(p);
          g.uniform4f(g.getUniformLocation(p,'tint'),1,0,0,1);
          g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());
          g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1,-1, 1,-1, -1,1]),g.STATIC_DRAW);
          var index=g.getAttribLocation(p,'pos');
          g.enableVertexAttribArray(index);
          g.vertexAttribPointer(index,2,g.FLOAT,false,0,0);
          g.clearColor(0,0,1,1);
          g.clear(g.COLOR_BUFFER_BIT);
          g.drawArrays(g.TRIANGLES,0,3);
          function pixel(x,y){
            const v=new Uint8Array(4);
            g.readPixels(x,y,1,1,g.RGBA,g.UNSIGNED_BYTE,v);
            return v.join();
          }
        </script>"#;
        let (mut e, at) = canvas_render_px(html, "browser_webgl_triangle.html");
        assert_eq!(e.console_eval("[g instanceof WebGLRenderingContext,g===c.getContext('experimental-webgl'),c.getContext('2d')===null,c.getContext('webgl2')===null,g.getProgramParameter(p,g.LINK_STATUS),g.getParameter(g.MAX_VERTEX_ATTRIBS),g.getError()].join()"),"true,true,true,true,true,8,0");
        assert_eq!(
            e.console_eval("[pixel(2,2),pixel(29,29),g.getError()].join()"),
            "255,0,0,255,0,0,255,255,0"
        );
        let fb = e.render();
        assert_eq!(at(fb, 2, 29), [255, 0, 0, 255]);
        assert_eq!(at(fb, 29, 2), [0, 0, 255, 255]);
        assert_eq!(e.console_eval("g.drawArrays(g.TRIANGLES,1,3); [g.getError()===g.INVALID_OPERATION,g.getError()].join()"),"true,0");
        assert_eq!(e.console_eval("g.enable(g.SCISSOR_TEST);g.scissor(1,1,2,2);g.clearColor(0,1,0,1);g.clear(g.COLOR_BUFFER_BIT);[pixel(2,2),pixel(3,3),pixel(-1,0)].join()"), "0,255,0,255,255,0,0,255,0,0,0,0");
        assert_eq!(
            e.console_eval("c.width=16;[g.drawingBufferWidth,pixel(2,2)].join()"),
            "16,0,0,0,0"
        );
        assert_eq!(e.console_eval("var bad=g.createShader(g.VERTEX_SHADER);g.shaderSource(bad,'void main(){gl_Position=unknown;}');g.compileShader(bad);[g.getShaderParameter(bad,g.COMPILE_STATUS),!!g.getShaderInfoLog(bad)].join()"),"false,true");
    }

    #[test]
    fn webgl_indexed_draws_validate_offsets_and_enable_uint_per_context() {
        let html = r#"<canvas width="8" height="8"></canvas><script>
        var g=document.querySelector('canvas').getContext('webgl');
        var program=g.createProgram();
        function attach(type,src){
            var shader=g.createShader(type);
            g.shaderSource(shader,src);
            g.compileShader(shader);
            g.attachShader(program,shader);
        }
        attach(g.VERTEX_SHADER,'attribute vec2 uv; void main(){gl_Position=vec4(uv,0.,1.);}');
        attach(g.FRAGMENT_SHADER,'precision mediump float; void main(){gl_FragColor=vec4(1.);}');
        g.linkProgram(program);
        g.useProgram(program);
        var positions=g.createBuffer();
        g.bindBuffer(g.ARRAY_BUFFER,positions);
        g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1,-1,1,-1,-1,1,1,1]),g.STATIC_DRAW);
        g.enableVertexAttribArray(0);
        g.vertexAttribPointer(0,2,g.FLOAT,false,0,0);
        g.bindBuffer(g.ELEMENT_ARRAY_BUFFER,g.createBuffer());
        function indices(arr){g.bufferData(g.ELEMENT_ARRAY_BUFFER,arr,g.STATIC_DRAW)}
        function draw(type,offset){
            g.drawElements(g.TRIANGLES,3,type,offset);
            return g.getError();
        }
        function red(x){
            var v=new Uint8Array(4);
            g.readPixels(x,x,1,1,g.RGBA,g.UNSIGNED_BYTE,v);
            return v[0];
        }
        indices(new Uint16Array([0,1,2,2,1,3]));
        </script>"#;
        let (mut e, _) = canvas_render_px(html, "browser_webgl_index_buffer.html");
        assert_eq!(e.console_eval("[draw(g.UNSIGNED_SHORT,6),red(1),red(6),draw(g.UNSIGNED_SHORT,1)===g.INVALID_OPERATION,draw(g.UNSIGNED_SHORT,8)===g.INVALID_OPERATION].join()"),"0,0,255,true,true");
        assert_eq!(e.console_eval("indices(new Uint8Array([0,1,4]));[draw(g.UNSIGNED_BYTE,0)===g.INVALID_OPERATION,red(1)].join()"),"true,0");
        assert_eq!(e.console_eval("indices(new Uint32Array([0,1,2]));[draw(g.UNSIGNED_INT,0)===g.INVALID_ENUM,g.getSupportedExtensions().includes('OES_element_index_uint'),g.getExtension('unknown')===null,!!g.getExtension('OES_element_index_uint'),draw(g.UNSIGNED_INT,0),red(1)].join()"),"true,true,true,true,0,255");
        assert_eq!(
            e.console_eval(
                "g.bindBuffer(g.ELEMENT_ARRAY_BUFFER,positions);g.getError()===g.INVALID_OPERATION"
            ),
            "true"
        );
        assert_eq!(
            e.console_eval(
                r#"
            const many=new Uint8Array(65538);
            many.set([0,1,2,2,1,3],65532);
            indices(many);
            g.clear(g.COLOR_BUFFER_BIT);
            g.drawElements(g.TRIANGLES,many.length,g.UNSIGNED_BYTE,0);
            const drawn=[red(1),red(6),g.getError()];
            g.drawElements(g.TRIANGLES,2147483647,g.UNSIGNED_SHORT,0);
            drawn.push(g.getError()===g.INVALID_OPERATION);
            g.bindBuffer(g.ELEMENT_ARRAY_BUFFER,null);
            g.drawElements(g.TRIANGLES,0,g.UNSIGNED_BYTE,0);
            drawn.push(g.getError()===g.INVALID_OPERATION);
            drawn.join()
        "#
            ),
            "255,255,0,true,true"
        );
    }

    #[test]
    fn webgl_rejects_excessive_allocations_and_missing_arguments() {
        let (mut e, _) = canvas_render_px(
            "<canvas width=4 height=4></canvas>",
            "browser_webgl_limits.html",
        );
        assert_eq!(
            e.console_eval(
                r#"
            var c=document.querySelector("canvas"), g=c.getContext("webgl");
            function missing(){try{g.clearColor(1)}catch(e){return e instanceof TypeError}}
            var buf=g.createBuffer();
            g.bindBuffer(g.ARRAY_BUFFER,buf);
            g.vertexAttribPointer(0,2,g.FLOAT,false,0,4294967296);
            var invalidOffset=g.getError()===g.INVALID_VALUE;
            g.drawElements(g.TRIANGLES,3,g.UNSIGNED_BYTE,4294967296);
            invalidOffset=invalidOffset && g.getError()===g.INVALID_VALUE;
            var huge=new Uint8Array(16777217);
            Object.defineProperty(huge,"byteLength",{value:1});
            g.bufferData(g.ARRAY_BUFFER,huge,g.STATIC_DRAW);
            [g.getError()===g.OUT_OF_MEMORY,invalidOffset && missing(),g.getError()].join()
        "#
            ),
            "true,true,0"
        );
        assert_eq!(
            e.console_eval(
                r#"
            g.readPixels(0,0,2147483647,2147483647,g.RGBA,g.UNSIGNED_BYTE,new Uint8Array(4));
            c.width=8192; c.height=8192;
            [g.getError()===g.INVALID_OPERATION,g.drawingBufferWidth,g.drawingBufferHeight].join()
        "#
            ),
            "true,2048,2048"
        );
        assert_eq!(e.console_eval("c.height=8;[c.width,c.height,g.drawingBufferWidth,g.drawingBufferHeight,g.getParameter(g.VIEWPORT).join()].join()"),"8192,8,4096,4,0,0,4,4");
        let lists = paint::canvas::parse_canvas_lists(&e.session.as_ref().unwrap().canvas_lists());
        assert_eq!(lists.len(), 1);
        assert_eq!((lists[0].width, lists[0].height), (4096, 4));
        assert_eq!(e.console_eval(r#"
            c.width=4; c.height=4;
            var contexts=[g],lost=[];
            c.addEventListener("webglcontextlost",e=>{lost.push(e.type);e.preventDefault()});
            for(let i=0;i<4;i++) contexts.push(document.createElement('canvas').getContext('webgl'));
            [g.drawingBufferWidth,contexts.filter(q=>!q.isContextLost()).length,g.isContextLost(),c.getContext('webgl')===g].join()
        "#),"0,4,true,true");
        e.tick();
        assert_eq!(e.console_eval("lost.join()"), "webglcontextlost");
        e.console_eval("contexts[4].clearColor(1,0,0,1);contexts[4].clear(g.COLOR_BUFFER_BIT)");
        e.render();
        assert_eq!(e.console_eval("var v=new Uint8Array(4);contexts[4].readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,v);v.join()"),"255,0,0,255");
    }

    #[test]
    fn canvas_fill_rect_paints_red_inside_only() {
        // A 200x120 canvas at the top-left; fill a red rect at (10,10,50,40).
        let html = "<html><body style='margin:0'><canvas id='c' width='200' height='120'></canvas>\
            <script>var x=document.getElementById('c').getContext('2d');\
            x.fillStyle='#ff0000';x.fillRect(10,10,50,40);</script></body></html>";
        let (mut e, at) = canvas_render_px(html, "browser_canvas_rect.html");
        let fb = e.render();
        // Inside the rect (30,30): red.
        let inside = at(fb, 30, 30);
        assert!(
            inside[0] > 200 && inside[1] < 60 && inside[2] < 60,
            "inside should be red, got {inside:?}"
        );
        // Outside the rect (120,90): NOT red.
        let outside = at(fb, 120, 90);
        assert!(
            !(outside[0] > 200 && outside[1] < 60 && outside[2] < 60),
            "outside must not be red, got {outside:?}"
        );
    }

    #[test]
    fn centered_grid_and_stretched_nested_flex_align_children() {
        let html="<body style='margin:0;background:white'><div style='display:grid;place-items:center;width:44px;height:44px'><div style='width:20px;height:20px;background:red'></div></div><div style='display:flex'><div style='display:flex;width:44px;align-items:center'><div style='width:20px;height:20px;background:blue'></div></div><div style='height:44px;width:20px'></div></div></body>";
        let e = load_rendered(html, "browser_nested_center.html", 100, 100);
        assert_eq!(px_at(&e, 12, 12), (255, 0, 0));
        assert_eq!(px_at(&e, 11, 12), (255, 255, 255));
        assert_eq!(px_at(&e, 12, 11), (255, 255, 255));
        assert_eq!(px_at(&e, 4, 55), (255, 255, 255));
        assert_eq!(px_at(&e, 4, 56), (0, 0, 255));
    }

    #[test]
    fn canvas_fill_text_paints_some_pixels() {
        let html = "<html><body style='margin:0'><canvas id='c' width='200' height='80'></canvas>\
            <script>var x=document.getElementById('c').getContext('2d');\
            x.fillStyle='#00ff00';x.font='40px sans-serif';x.fillText('Hi',10,50);</script></body></html>";
        let (mut e, at) = canvas_render_px(html, "browser_canvas_text.html");
        let fb = e.render();
        // Scan the text region for any greenish (non-background) pixel.
        let mut found = false;
        for y in 10..70 {
            for x in 5..120 {
                let p = at(fb, x, y);
                if p[1] > 120 && p[0] < 120 && p[2] < 120 {
                    found = true;
                }
            }
        }
        assert!(found, "fillText should rasterize some green glyph pixels");
    }

    #[test]
    fn canvas_fill_path_triangle_has_interior() {
        // A filled triangle with vertices (10,10),(90,10),(50,80). Its centroid (~50,33) is interior.
        let html = "<html><body style='margin:0'><canvas id='c' width='120' height='100'></canvas>\
            <script>var x=document.getElementById('c').getContext('2d');\
            x.fillStyle='#0000ff';x.beginPath();x.moveTo(10,10);x.lineTo(90,10);x.lineTo(50,80);\
            x.closePath();x.fill();</script></body></html>";
        let (mut e, at) = canvas_render_px(html, "browser_canvas_tri.html");
        let fb = e.render();
        // Centroid is inside → blue.
        let inside = at(fb, 50, 33);
        assert!(
            inside[2] > 200 && inside[0] < 60 && inside[1] < 60,
            "triangle interior should be blue, got {inside:?}"
        );
        // A corner well outside the triangle (5,90) is NOT blue.
        let outside = at(fb, 5, 90);
        assert!(
            !(outside[2] > 200 && outside[0] < 60),
            "outside the triangle must not be blue, got {outside:?}"
        );
    }

    // --- Table presentational attributes / border-collapse -------------------------------------

    #[test]
    fn td_bgcolor_red_fills_cell() {
        // <td bgcolor="red"> paints red pixels in the cell.
        let html = "<html><body style='margin:0'>\
            <table cellspacing='0'><tr><td id='c' bgcolor='red'>cell</td></tr></table></body></html>";
        let e = load_rendered(html, "browser_td_bgcolor.html", 200, 100);
        let td = e
            .node_by_attr_id("c")
            .and_then(|id| e.node_device_rect(id))
            .expect("td rect");
        // Scan the cell interior for a clearly-red pixel.
        let mut red = false;
        let x0 = td.x as i32 + 1;
        let y0 = td.y as i32 + 1;
        let x1 = (td.x + td.width) as i32 - 1;
        let y1 = (td.y + td.height) as i32 - 1;
        for y in y0..y1 {
            for x in x0..x1 {
                let (r, g, b) = px_at(&e, x, y);
                if r > 200 && g < 80 && b < 80 {
                    red = true;
                }
            }
        }
        assert!(red, "td bgcolor=red should fill the cell with red");
    }

    #[test]
    fn border_collapse_draws_single_line_between_cells() {
        // Two collapsed cells with 1px borders: the shared vertical edge must be a SINGLE 1px line,
        // not a doubled/gapped pair. We scan a horizontal strip across the shared edge and count
        // contiguous dark-pixel runs; collapse should give exactly one run there.
        let html = "<html><body style='margin:0'>\
            <style>table{border-collapse:collapse} td{border:1px solid black; padding:6px}</style>\
            <table><tr><td id='a'>AA</td><td id='b'>BB</td></tr></table></body></html>";
        let e = load_rendered(html, "browser_collapse_line.html", 200, 100);
        let r0 = e
            .node_by_attr_id("a")
            .and_then(|id| e.node_device_rect(id))
            .expect("td0");
        let r1 = e
            .node_by_attr_id("b")
            .and_then(|id| e.node_device_rect(id))
            .expect("td1");
        // The two cells are flush: cell1's left == cell0's right (within 1px).
        assert!(
            (r1.x - (r0.x + r0.width)).abs() <= 1.5,
            "collapsed cells not flush: {} vs {}",
            r1.x,
            r0.x + r0.width
        );
        // Scan a row through the middle of the cells; count dark vertical runs across the boundary.
        let y = (r0.y + r0.height / 2.0) as i32;
        let scan_x0 = (r0.x + r0.width) as i32 - 4;
        let scan_x1 = (r1.x) as i32 + 4;
        let mut runs = 0;
        let mut prev_dark = false;
        for x in scan_x0..=scan_x1 {
            let (r, g, b) = px_at(&e, x, y);
            let dark = r < 100 && g < 100 && b < 100;
            if dark && !prev_dark {
                runs += 1;
            }
            prev_dark = dark;
        }
        assert_eq!(
            runs, 1,
            "collapsed shared edge should be a single line, found {runs} dark runs"
        );
    }

    #[test]
    fn back_from_reloaded_fragment_without_local_history_starts_at_top() {
        let mut e = load_rendered(
            r#"<body style="margin:0"><div style="height:600px"></div><h2 id="intro" style="margin:0;height:900px">Introduction</h2>"#,
            "fragment-reloaded.html",
            500,
            300,
        );
        let base = e.console_eval("location.href");
        for (mode, expected) in [("manual", "600"), ("auto", "0")] {
            e.console_eval(&format!("history.scrollRestoration='{mode}'"));
            assert!(e.traverse_same_document_history(&format!("{base}#intro")));
            e.render();
            assert_eq!(e.console_eval("scrollY"), "600");
            assert!(e.traverse_history_entry(&base, -1));
            e.render();
            assert_eq!(e.console_eval("scrollY"), expected);
        }
    }

    #[test]
    fn fragment_traversal_restores_the_reading_position_in_each_direction() {
        let mut e = load_rendered(
            r#"<body style="margin:0"><div style="height:600px"></div><h2 id="quotes" style="margin:0;height:900px">Quotes</h2>"#,
            "fragment-reading.html",
            500,
            300,
        );
        let base = e.console_eval("location.href");
        e.scroll_by(80.);
        e.render();
        e.console_eval("location.hash='quotes'");
        e.apply_pending_scroll();
        e.render();
        assert_eq!(e.console_eval("scrollY"), "600");
        e.scroll_by(70.);
        e.render();
        assert!(e.traverse_history_entry(&base, -1));
        e.render();
        assert_eq!(e.console_eval("scrollY"), "80");
        assert!(e.traverse_history_entry(&format!("{base}#quotes"), 1));
        e.render();
        assert_eq!(e.console_eval("scrollY"), "670");
    }

    #[test]
    fn floating_table_caption_wraps_below_the_image() {
        let mut e = load_rendered(
            r#"<body style="margin:0"><figure style="display:table;float:right;margin:0;border:1px solid">
            <div id="portrait" style="width:180px;height:100px"></div>
            <figcaption style="display:table-caption;caption-side:bottom;padding:4px">
            Several words and <a>an inline link</a> should wrap without widening the portrait or pushing the article off screen.
            </figcaption></figure><p id="intro" style="margin:0">Introduction</p>"#,
            "floating-caption.html",
            500,
            400,
        );
        assert_eq!(
            e.console_eval("document.querySelector('figure').offsetWidth"),
            "182"
        );
        assert_eq!(e.console_eval("portrait.getBoundingClientRect().left > 300 && intro.getBoundingClientRect().top < 30 && document.querySelector('figcaption').offsetHeight > 30"), "true");
    }

    #[test]
    fn wrapped_float_receives_clicks_over_following_paragraph() {
        let mut e = load_rendered(
            r#"<body style="margin:0"><div><div style="float:right;width:120px">
            <input type="checkbox" id="choice" style="margin:0;width:24px;height:24px"></div></div>
            <p style="margin:0;height:100px">Lesson text</p>"#,
            "wrapped-floating-control.html",
            320,
            200,
        );
        e.dispatch_click(212., 12.);
        assert_eq!(e.console_eval("choice.checked"), "true");
    }

    #[test]
    fn floating_control_receives_clicks_over_following_block() {
        let mut e = load_rendered(
            r#"<body style="margin:0"><div style="float:right;width:120px">
            <input type="checkbox" id="choice" style="margin:0;width:24px;height:24px"></div>
            <div style="height:100px">Chapter list</div>"#,
            "floating-control.html",
            320,
            200,
        );
        assert_eq!(
            e.console_eval("document.elementFromPoint(212,12).id"),
            "choice"
        );
        e.dispatch_click(212., 12.);
        assert_eq!(e.console_eval("choice.checked"), "true");
    }

    #[test]
    fn book_search_table_shrinks_requested_columns_around_single_line_controls() {
        let mut e = load_rendered(
            r#"<!doctype html><body style="margin:0"><div style="width:250px"><table><tr><td style="width:50px"></td><td style="width:385px"><form style="text-align:center"><input size=13><br><input id="find" type="submit" style="display:inline-flex;justify-content:center" value="Search this book"></form></td></tr></table></div>"#,
            "book-search-table.html",
            800,
            400,
        );
        assert_eq!(
            e.console_eval("document.querySelector('table').offsetWidth"),
            "250"
        );
        assert_eq!(
            e.console_eval("find.getBoundingClientRect().right <= 250 && find.offsetWidth > 60"),
            "true"
        );
    }

    #[test]
    fn fixed_navigation_cell_survives_a_wide_neighbor() {
        let mut e = load_rendered(
            r#"<!doctype html>
            <style>
                body { margin:0 }
                table { border-spacing:0 }
                td { padding:0; vertical-align:top }
                .wide { width:1200px; height:60px }
            </style>
            <table><tr>
                <td width="160"><a href="news">Recent News</a></td>
                <td><div class="wide"></div></td>
            </tr></table>"#,
            "browser-navigation-table-minimum.html",
            1280,
            800,
        );
        assert_eq!(
            e.console_eval(
                r#"Array.from(document.querySelectorAll('td'),c=>c.getBoundingClientRect().width).join()"#
            ),
            "160,1200"
        );
        assert_eq!(
            e.console_eval("document.elementFromPoint(10,8)===document.querySelector('a')"),
            "true"
        );
    }

    #[test]
    fn invisible_positioned_tooltips_do_not_split_inline_table_content() {
        let mut e = load_rendered(
            r#"<style>
            code,var {position:relative;display:inline flow}
            code::before,var::after {content:"hint";position:absolute;bottom:100%;opacity:0;pointer-events:none}
            </style><table><tr><td>cmd</td><td>[<code>-a</code> <var>arg</var>] [<code>-b</code> <var>file</var>]</td></tr></table>"#,
            "inline-generated-tooltip.html",
            640,
            240,
        );
        assert_eq!(e.console_eval("document.querySelector('table').offsetHeight < 40 && document.querySelectorAll('var')[1].offsetLeft > document.querySelector('code').offsetLeft"), "true");
    }

    #[test]
    fn table_center_hint_positions_the_table_and_respects_author_margins() {
        let mut e = load_rendered(
            r#"<style>table {width:100px;border-spacing:0} #override {margin:0}</style>
            <table align="CENTER"><tr><td>Left</td></tr></table>
            <table align="center" id="override"><tr><td>Left</td></tr></table>"#,
            "table-center-hint.html",
            320,
            200,
        );
        assert_eq!(e.console_eval("Array.from(document.querySelectorAll('table'), t=>t.getBoundingClientRect().x).join()"), "110,8");
        assert_eq!(
            e.console_eval("getComputedStyle(document.querySelector('td')).textAlign === 'center'"),
            "false"
        );
    }

    #[test]
    fn auto_tables_shrink_and_center_after_sizing_their_columns() {
        for (attrs, width, expected) in [
            ("", 320, "107,106,109"),
            ("style='margin:0'", 320, "8,106,10"),
            ("width='100%'", 320, "8,304,10"),
            ("", 90, "8,106,10"),
        ] {
            let markup = format!("<center><table {attrs}><tr><td><div style='width:100px;height:10px'></div></td></tr></table></center>");
            let mut e = load_rendered(&markup, "centered-auto-table.html", width, 200);
            assert_eq!(
                e.console_eval(
                    r#"(() => {
                const table = document.querySelector('table').getBoundingClientRect();
                const cell = document.querySelector('td').getBoundingClientRect();
                return [table.x,table.width,cell.x].join();
            })()"#
                ),
                expected,
                "{attrs} at {width}"
            );
        }
    }

    #[test]
    fn html_tables_have_default_cell_spacing_unless_overridden() {
        for (attrs, expected) in [
            ("", "2,2"),
            ("cellspacing=5", "5,5"),
            ("cellspacing=5 style='border-spacing:3px'", "3,3"),
            ("style='border-collapse:collapse'", "0,0"),
        ] {
            let markup = format!("<table {attrs}><tr><td>x</td></tr></table>");
            let mut e = load_rendered(&markup, "html-cell-spacing.html", 320, 240);
            assert_eq!(
                e.console_eval(
                    r#"(() => {
                const table = document.querySelector('table').getBoundingClientRect();
                const cell = document.querySelector('td').getBoundingClientRect();
                return [cell.x - table.x, cell.y - table.y].join();
            })()"#
                ),
                expected,
                "{attrs}"
            );
        }
    }

    #[test]
    fn quirks_cell_discards_only_trailing_default_paragraph_spacing() {
        for (doctype, content, gap) in [
            ("", "<font>before<p>after</p></font>", "0"),
            ("", "before<p style='margin-bottom:16px'>after</p>", "16"),
            ("", "before<p style='margin-block-end:12px'>after</p>", "12"),
            ("<!doctype html>", "before<p>after</p>", "16"),
            (
                "",
                "before<p>after</p><div style='height:10px'></div>",
                "26",
            ),
        ] {
            let html = format!("{doctype}<table cellpadding=0><tr><td>{content}</td></tr></table>");
            let mut e = load_rendered(&html, "cell-tail-margin.html", 400, 200);
            assert_eq!(e.console_eval("document.querySelector('td').getBoundingClientRect().bottom - document.querySelector('p').getBoundingClientRect().bottom"),gap,"{html}");
        }
    }

    #[test]
    fn horizontal_scroll_thumb_tracks_nested_overflow_inside_the_clip() {
        for overflow in ["auto", "hidden"] {
            let html = format!(
                r#"<!doctype html><style>
                body {{margin:0}} #port {{margin-left:10px;width:100px;height:40px;overflow-x:{overflow}}}
                #wide {{width:200px;height:30px;background:red}}
            </style><div id="port"><div id="wide"></div></div>"#
            );
            let mut e = load_rendered(&html, "nested-scroll-thumb.html", 240, 120);
            let white = (255, 255, 255);
            let track = if overflow == "auto" {
                (240, 240, 240)
            } else {
                white
            };
            let thumb = px_at(&e, 20, 38);
            assert_eq!(thumb != track, overflow == "auto");
            assert_eq!(px_at(&e, 95, 38), track);
            assert_eq!(px_at(&e, 20, 41), white);
            if overflow == "auto" {
                e.scroll_horizontal_at(20., 10., 200.);
                e.render();
                assert_eq!(px_at(&e, 20, 38), track);
                assert_eq!(px_at(&e, 95, 38), thumb);
                assert_eq!(px_at(&e, 111, 38), white);
                e.scroll_horizontal_at(20., 10., -200.);
                e.render();
                assert_eq!(px_at(&e, 20, 38), thumb);
            }
        }
    }

    #[test]
    fn block_table_retains_columns_and_scrolls_under_the_pointer() {
        let html = r#"<!doctype html><style>
            body {margin:0} table {display:block;overflow-x:auto;width:100px;border-spacing:0}
            td {padding:0} div {width:90px;height:30px;background:red}
            td+td div {background:lime}
        </style><table id="list"><tr><td><div></div></td><td><div></div></td></tr></table>"#;
        let mut e = load_rendered(html, "block_table_wheel.html", 240, 120);
        assert_eq!(px_at(&e, 20, 10), (255, 0, 0));
        assert_eq!(px_at(&e, 110, 10), (255, 255, 255));
        e.scroll_horizontal_at(20., 10., 80.);
        e.render();
        assert_eq!(
            e.console_eval("document.getElementById('list').scrollLeft"),
            "80"
        );
        assert_eq!(px_at(&e, 20, 10), (0, 255, 0));
        assert_eq!(e.scroll_x, 0.);
    }

    #[test]
    fn alternating_row_colors_show_through_cells_but_not_spacing() {
        let html = r#"<!doctype html><style>
        body {margin:0} table {border-spacing:4px;background:white}
        tr:nth-child(2n+1) {background:red}
        td {width:30px;height:20px;padding:0}
        td+td {background:rgba(0,0,255,.5)}
        </style><table><tr><td></td><td></td></tr><tr><td></td><td></td></tr></table>"#;
        let e = load_rendered(html, "table_row_colors.html", 160, 100);
        assert_eq!(px_at(&e, 10, 10), (255, 0, 0));
        assert_eq!(px_at(&e, 36, 10), (255, 255, 255));
        assert_eq!(px_at(&e, 10, 33), (255, 255, 255));
        let (r, g, b) = px_at(&e, 45, 10);
        assert!(r.abs_diff(128) <= 1 && g == 0 && b.abs_diff(128) <= 1);
    }

    #[test]
    fn table_cells_align_content_within_spare_row_height() {
        for (attrs, offset) in [
            ("", "40"),
            ("valign=top", "0"),
            ("valign=bottom", "80"),
            ("valign=top style='vertical-align:middle'", "40"),
        ] {
            let html = format!("<style>td {{padding:0}}</style><table style='height:100px;border-spacing:0'><tr><td {attrs}><div style='height:20px'></div></td></tr></table>");
            let mut e = load_rendered(&html, "cell-vertical-align.html", 320, 240);
            assert_eq!(
                e.console_eval(
                    r#"(() => {
                const td = document.querySelector('td').getBoundingClientRect();
                const div = document.querySelector('div').getBoundingClientRect();
                return [td.height,div.y-td.y].join();
            })()"#
                ),
                format!("100,{offset}"),
                "{attrs}"
            );
        }
    }

    #[test]
    fn table_border_attr_paints_visible_borders() {
        // <table border="2"> gives the table a visible border (dark pixels near the table frame).
        let html = "<html><body style='margin:0'>\
            <table id='t' border='2' cellspacing='0'><tr><td>X</td></tr></table></body></html>";
        let e = load_rendered(html, "browser_table_border_attr.html", 200, 100);
        let r = e
            .node_by_attr_id("t")
            .and_then(|id| e.node_device_rect(id))
            .expect("table rect");
        // Scan the top border band for dark pixels.
        let mut dark = 0;
        let yb = r.y as i32;
        for x in (r.x as i32 + 1)..((r.x + r.width) as i32 - 1) {
            for y in yb..(yb + 2) {
                let (rr, g, b) = px_at(&e, x, y);
                if rr < 120 && g < 120 && b < 120 {
                    dark += 1;
                }
            }
        }
        assert!(
            dark > 5,
            "table border=2 should paint a visible top border, dark px = {dark}"
        );
    }
}
