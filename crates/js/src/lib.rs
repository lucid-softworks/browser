//! JavaScript and browser bindings backed by Lumen.

use lumen::{
    embed::{Ctx, Value},
    Engine,
};
mod embedding;
mod environment;
mod events;
mod execution;
pub mod passkeys;
pub(crate) use embedding::*;
use execution::{
    controlled_engine, execution_budget, ExecutionControl, EXECUTION_BUDGET, EXECUTION_STOPPED,
};
pub use execution::{ScriptDecision, ScriptPrompt};
mod realms;
mod reflection;
pub(crate) use realms::*;

mod inner_text;

pub(crate) use std::cell::Cell;
pub(crate) use std::cell::RefCell;
pub(crate) use std::collections::HashMap;
pub(crate) use std::rc::Rc;
pub(crate) use std::sync::atomic::{AtomicU64, Ordering};
pub(crate) use std::sync::mpsc::{Receiver, Sender};
pub(crate) use std::sync::Arc;
mod transport;
pub use transport::FetchResponse;
/// Host request callback receiving method, URL, body bytes and JSON headers.
pub type RequestFetcher =
    Arc<dyn Fn(&str, &str, &[u8], &str) -> Option<FetchResponse> + Send + Sync>;

/// A completion delivered from a background request thread back to the worker: `(request id,
/// response or None on transport error)`. Drained on the worker thread inside
/// [`drain_event_loop`] to resolve/reject the pending JS `fetch()` promise.
type FetchCompletion = (u64, Option<FetchResponse>);

/// A WebSocket event delivered from a background socket thread to the worker: `(socket id, kind,
/// payload)`. kind `0`=open, `1`=text, `2`=binary(base64), `3`=close("code:reason"), `4`=error.
/// Drained opportunistically (non-blocking) inside [`drain_event_loop`] and dispatched to JS via
/// `__wsDeliver`. A socket is long-lived, so — unlike a fetch — it never touches `in_flight`.
type WsEvent = (u64, u8, String);

/// An outgoing WebSocket command from JS to a background socket thread: `(kind, payload)`.
/// kind `0`=send text, `1`=send binary(base64), `2`=close. Sent over a per-socket channel whose
/// receiver lives on that socket's `net::ws_run` thread.
type WsOut = (u8, String);

/// Host WebSocket connector (built by the engine, mirroring `request_fetcher`): given
/// `(url, protocols, id, ws_evt_tx)` it spawns the socket thread and returns the per-socket outgoing sender,
/// or `Err` if the thread couldn't start. Crosses the crate boundary with PRIMITIVE tuples only.
type WsConnector = Arc<
    dyn Fn(String, String, u64, Sender<WsEvent>) -> Result<Sender<WsOut>, String> + Send + Sync,
>;

/// A JS execution result: the value rendered as a string (if any) plus any console output
/// captured during execution.
#[derive(Debug, Default, Clone)]
pub struct EvalOutput {
    pub value: Option<String>,
    pub console: Vec<String>,
    pub error: Option<String>,
}

// ---------------------------------------------------------------------------------------------
// Shared host state (lives on the Lumen realm slot; retrieved inside native callbacks).
// ---------------------------------------------------------------------------------------------

/// A shared, mutable handle to the page's DOM.
type SharedDoc = Rc<RefCell<dom::Document>>;

/// A single DOM mutation recorded by the native mutation primitives while at least one
/// `MutationObserver` is registered (`observers_active == true`).
struct MutationRec {
    /// "childList" | "attributes" | "characterData".
    kind: &'static str,
    target: dom::NodeId,
    /// Attribute name for `attributes` records (None otherwise).
    attr_name: Option<String>,
    /// Previous value, captured BEFORE the write: the attribute's old value (`attributes`) or the
    /// node's old text (`characterData`). Used for `attributeOldValue`/`characterDataOldValue`.
    old_value: Option<String>,
    /// Nodes added by a `childList` mutation.
    added: Vec<dom::NodeId>,
    /// Nodes removed by a `childList` mutation.
    removed: Vec<dom::NodeId>,
}

/// State shared between Rust and native callbacks, registered per realm in Lumen OpState.
/// Callbacks recover an Rc through host_state; RefCell permits DOM mutation on the session thread.
struct HostState {
    // Only active links from the last author-sheet collection in this document.
    fullscreen_element: Cell<Option<dom::NodeId>>,
    pip_activation: Cell<bool>,
    pip_sequence: Cell<u64>,
    linked_css: RefCell<LinkedCss>,
    clock_origin: Cell<std::time::Instant>,
    doc: SharedDoc,
    webdriver_roots: RefCell<HashMap<dom::NodeId, u64>>,
    attribute_names: RefCell<HashMap<dom::NodeId, HashMap<String, creation::Name>>>,
    // Bidirectional template element ↔ content fragment IDs. No JS wrappers are retained.
    template_pairs: RefCell<HashMap<dom::NodeId, dom::NodeId>>,
    adopted_template_contents: RefCell<std::collections::HashSet<dom::NodeId>>,
    file_lists: RefCell<HashMap<dom::NodeId, lumen::embed::WeakObject>>,
    // Initial empty documents waiting for first access or navigation.
    pending_blank_frames: RefCell<std::collections::HashSet<dom::NodeId>>,
    node_wrappers: RefCell<HashMap<dom::NodeId, lumen::embed::WeakObject>>,
    // Keep a detached image alive until its current request dispatches.
    pending_image_wrappers: RefCell<HashMap<dom::NodeId, Value>>,
    pending_video_plays: RefCell<HashMap<dom::NodeId, environment::media::Play>>,
    console: RefCell<Vec<String>>,
    /// Host network fetcher (the same one the engine passes into `run_modules`). Called on the
    /// isolate's own worker thread by the `__fetch` native primitive that backs JS `fetch()`.
    /// Blocking inside it is fine (single-threaded worker, synchronous drain model). The no-DOM
    /// paths install a no-op fetcher that always returns `None`. Held as an `Rc` so the module
    /// registry on the `run_modules` path can share the very same fetcher.
    fetcher: Rc<dyn Fn(&str) -> Option<(String, String)>>,
    /// Host network capability for arbitrary-method requests (method, url, body, headers-JSON),
    /// backing the `__request` native primitive that powers JS `fetch()` with method/headers/body.
    /// Returns an owned response or `None` on transport error.
    /// Distinct from `fetcher` (a GET-only body fetcher) which module loading still relies on.
    /// No-DOM / `run_with_dom` paths install a no-op that always returns `None`.
    ///
    /// `Arc<... + Send + Sync>` (not `Rc`) because `__startFetch` clones this and hands the clone
    /// to a **background request thread** which runs it off the worker thread. `net::request` is
    /// stateless + shares an agent, so it is `Send + Sync`-safe.
    request_fetcher: crate::RequestFetcher,
    /// Channel sender background request threads use to deliver completions back to this worker.
    /// `Sender` is `Send`; it is only ever cloned/touched on the worker thread (in `__startFetch`),
    /// so storing it in the (non-`Send`) `HostState` is fine. The matching `Receiver` is owned by
    /// the worker thread and drained inside [`drain_event_loop`].
    fetch_tx: Sender<FetchCompletion>,
    /// Native responses live only for the synchronous invocation of the pending callback.
    fetch_responses: RefCell<HashMap<String, FetchResponse>>,
    /// Monotonic id source for async `fetch()` requests (handed to JS so it can correlate the
    /// completion). `Atomic` only for `Send`-ability of the closure capture; logically single-thread.
    next_fetch_id: AtomicU64,
    /// Count of async fetches started but not yet drained. Keeps [`drain_event_loop`] looping (on a
    /// longer budget) while network is outstanding so the `fetch()` promise settles before snapshot.
    in_flight: Cell<usize>,
    /// Host WebSocket connector (the engine's `build_ws_connector`). Called by `__wsConnect` to spawn
    /// a socket thread. `Arc<… + Send + Sync>` because it captures `Send` channels. No-DOM paths
    /// install one that always returns `Err` (no socket threads on those paths).
    ws_connector: WsConnector,
    /// Sender background socket threads use to deliver WebSocket events to this worker. Cloned per
    /// socket (in `__wsConnect`) and handed to the socket thread. The matching receiver is owned by
    /// the worker thread and drained (non-blocking) inside [`drain_event_loop`].
    ws_evt_tx: Sender<WsEvent>,
    /// Per-socket outgoing senders, keyed by socket id. `__wsSend`/`__wsClose` look up the id here;
    /// a close (kind 3) event removes the entry. The socket thread closes when its receiver drops.
    ws_connecting: RefCell<std::collections::HashSet<u64>>,
    ws_senders: RefCell<HashMap<u64, Sender<WsOut>>>,
    /// Monotonic id source for WebSocket connections (handed to JS so it can correlate events).
    next_ws_id: AtomicU64,
    /// Queue of DOM mutations recorded for `MutationObserver`s. Only written while
    /// `observers_active` is true.
    mutations: RefCell<Vec<MutationRec>>,
    /// Cheap gate: true only while at least one `MutationObserver` is registered. When false the
    /// mutation primitives record nothing (the common case for pages with no observers).
    observers_active: Cell<bool>,
    /// Monotonic version of the live DOM, bumped by every mutation primitive (append/insert/remove
    /// child, set/remove attr, set text content). Used to invalidate `computed_cache`: if the cache
    /// was computed at an older version it is stale and must be recomputed. browserscore.dev sets an
    /// inline style on a probe element and immediately reads it back via `getComputedStyle`, so
    /// invalidate-on-mutation is essential for the read to reflect the write.
    dom_version: Cell<u64>,
    query_index: RefCell<style::QueryIndex>,
    /// Moves with every change that may alter the names `document` exposes: a subtree holding a
    /// named iframe, embed, form, img or object came, went or moved, or one of those got another
    /// `id` or `name`. `__documentNamedInvalidate` scans the document again only when it moved.
    document_names_version: Cell<u64>,
    /// Cached cascade for `getComputedStyle`, tagged with the `dom_version` it was computed at.
    /// `None` until the first `getComputedStyle` call. Recomputed lazily when the tag != the current
    /// `dom_version`. Computed entirely in-Session (the JS thread holds the DOM while the engine is
    /// blocked, so we cannot reach the engine's cascade — we run `style::cascade` here ourselves).
    frame_owner: std::cell::OnceCell<(std::rc::Weak<HostState>, dom::NodeId)>,
    frame_viewport: Cell<Option<(f32, f32)>>,
    computed_cache: RefCell<Option<style_query::CachedCascade>>,
    previous_class_style: RefCell<Option<style_query::ClassSnapshot>>,
    /// Individual clipped fragments in paint order, in document CSS pixels.
    hit_regions: RefCell<layout::HitRegions>,
    /// Per-line document CSS rectangles for wrapped inline elements.
    flow_ends: RefCell<HashMap<usize, (f32, f32, [bool; 2])>>,
    inline_fragments: RefCell<HashMap<usize, Vec<layout::Rect>>>,
    /// Element border-box rects pushed by the engine after each (re)layout, keyed by node id.
    /// `(x, y, width, height)` in **CSS px**, document-absolute, top-origin. Empty until the first
    /// `SessionCmd::SetRects`. Read by the `__rect` / `__elemMetrics` primitives that back
    /// `getBoundingClientRect` / `offsetWidth` / `scrollHeight` etc. The engine recomputes layout;
    /// the worker only serves what was pushed (it cannot reach the engine's layout from here).
    layout_rects: RefCell<HashMap<usize, (f32, f32, f32, f32)>>,
    /// Overflow depends on both the composed tree and the published layout.
    /// The DOM revision handles edits between geometry updates.
    scroll_extents: RefCell<HashMap<dom::NodeId, (u64, f32, f32)>>,
    applied_scroll: RefCell<HashMap<usize, (f32, f32)>>,
    /// The `dom_version` at which `layout_rects` were last valid — either pushed by the engine
    /// (`SessionCmd::SetRects`) or recomputed in-Session ([`forced_layout::ensure_layout_fresh`]).
    /// A geometry read whose `dom_version` is ahead of this re-lays-out the dirty DOM in-Session, so
    /// `getBoundingClientRect` etc. reflect script mutations the blocked engine hasn't rendered yet.
    rects_dom_version: Cell<u64>,
    style_context_revision: Cell<u64>,
    /// CSSOM *used* inset values per positioned box, keyed by node id, pushed by the engine
    /// alongside `layout_rects`. `(top, right, bottom, left)` in CSS px. Read by `resolved_inset_value`
    /// so `getComputedStyle(el).top` etc. report the used value when the element has a box; absent for
    /// box-less / non-positioned elements (those fall back to the computed value).
    used_insets: RefCell<HashMap<usize, (f32, f32, f32, f32)>>,
    /// Measured grid columns and rows in CSS pixels.
    used_paddings: RefCell<HashMap<usize, [f32; 4]>>,
    grid_tracks: RefCell<HashMap<usize, [layout::UsedGridAxis; 2]>>,
    /// CSSOM *used* margin values per box, keyed by node id, pushed by the engine alongside
    /// `layout_rects`. `(top, right, bottom, left)` in CSS px. Read by `getComputedStyle(el).margin*`
    /// so resolved `auto` margins (centering / over-constrained boxes) report their used pixel value.
    used_margins: RefCell<HashMap<usize, (f32, f32, f32, f32)>>,
    /// Decoded intrinsic size of each `<img>`, keyed by node id, pushed by the engine alongside
    /// `layout_rects`. `(natural_width, natural_height)` in CSS px from the decoded bitmap. Read by
    /// the `__naturalSize` primitive backing `img.naturalWidth` / `img.naturalHeight`. Empty until
    /// the first push; a missing/broken image has no entry (reports 0).
    vector_sizes: RefCell<HashMap<dom::NodeId, layout::VectorSize>>,
    generated_sizes: RefCell<HashMap<layout::BoxOrigin, (f32, f32)>>,
    animation_samples: RefCell<HashMap<style::AnimationTarget, style::AnimationSample>>,
    image_natural: RefCell<HashMap<usize, (f32, f32)>>,
    image_readbacks: RefCell<HashMap<usize, ImageReadback>>,
    failed_images: RefCell<std::collections::HashSet<usize>>,
    /// Child-frame image completions queued for the next event-loop turn.
    frame_image_loads: RefCell<Vec<usize>>,
    /// Rendered canvas prefixes for synchronous 2D readback in this realm.
    canvas_pixels: RefCell<environment::canvas::Readbacks>,
    /// Document extents and offsets in CSS pixels. Client rectangles subtract both offsets.
    viewport_scroll_x: Cell<f32>,
    doc_width: Cell<f32>,
    viewport_scroll_y: Cell<f32>,
    /// Full document content height (CSS px) at the last push. Reported as
    /// `documentElement.scrollHeight` / `body.scrollHeight` so pages that size off the page height work.
    doc_height: Cell<f32>,
    /// The page URL (the document's address). Set once at bootstrap. Combined with any `<base href>`
    /// it yields the document base URL, used to resolve relative `url(...)` in inline styles.
    page_url: RefCell<String>,
    /// Cookie getter: given the page URL, return the current document.cookie string for it.
    cookie_getter: Arc<dyn Fn(&str) -> String + Send + Sync>,
    /// Cookie setter: given the page URL and a cookie string (from document.cookie = "..."),
    /// parse and store it. Returns true on success.
    cookie_setter: Arc<dyn Fn(&str, &str) -> bool + Send + Sync>,
}

impl HostState {
    // Keep virtual timers from racing ahead of a handshake. An open socket
    // may live indefinitely and must not hold the load drain open.
    fn waiting_on_network(&self) -> bool {
        self.in_flight.get() != 0 || !self.ws_connecting.borrow().is_empty()
    }

    fn author_sheets(&self, doc: &dom::Document) -> Rc<[css::Stylesheet]> {
        collect_author_sheets(
            doc,
            &self.fetcher,
            &self.page_url.borrow(),
            &mut self.linked_css.borrow_mut(),
        )
    }

    fn new(doc: SharedDoc) -> Rc<Self> {
        // No-DOM paths: dead-end channels (their receivers are dropped immediately) and a connector
        // that always errs. `__startFetch`/`__wsConnect` never run here in practice; even if they
        // did, the sends simply fail / the connect errs harmlessly.
        let (tx, _rx) = std::sync::mpsc::channel();
        let (ws_tx, _ws_rx) = std::sync::mpsc::channel();
        // For no-network paths (unit tests), provide a simple fallback jar so document.cookie
        // roundtrips keep working with the naive "append name=val" behavior tests expect.
        // Use Arc<Mutex<...>> so the closures are Send + Sync for HostState.
        let fallback: Arc<std::sync::Mutex<String>> =
            Arc::new(std::sync::Mutex::new(String::new()));
        let fb_get = Arc::clone(&fallback);
        let fb_set = Arc::clone(&fallback);
        Self::with_fetcher(
            doc,
            Rc::new(|_| None),
            Arc::new(|_, _, _, _| None),
            tx,
            Arc::new(|_, _, _, _| Err("no WebSocket connector".to_string())),
            ws_tx,
            Arc::new(move |_| fb_get.lock().map(|g| g.clone()).unwrap_or_default()),
            Arc::new(move |_, v| {
                if let Ok(mut s) = fb_set.lock() {
                    let pair = v.split(';').next().unwrap_or("").trim();
                    if pair.contains('=') {
                        if s.is_empty() {
                            *s = pair.to_string();
                        } else {
                            s.push_str("; ");
                            s.push_str(pair);
                        }
                    }
                }
                true
            }),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn with_fetcher(
        doc: SharedDoc,
        fetcher: Rc<dyn Fn(&str) -> Option<(String, String)>>,
        request_fetcher: crate::RequestFetcher,
        fetch_tx: Sender<FetchCompletion>,
        ws_connector: WsConnector,
        ws_evt_tx: Sender<WsEvent>,
        cookie_getter: Arc<dyn Fn(&str) -> String + Send + Sync>,
        cookie_setter: Arc<dyn Fn(&str, &str) -> bool + Send + Sync>,
    ) -> Rc<Self> {
        Rc::new(HostState {
            webdriver_roots: RefCell::default(),
            fullscreen_element: Cell::new(None),
            pip_activation: Cell::new(false),
            pip_sequence: Cell::new(0),
            linked_css: RefCell::default(),
            attribute_names: RefCell::new(HashMap::new()),
            template_pairs: RefCell::default(),
            adopted_template_contents: RefCell::default(),
            file_lists: RefCell::new(HashMap::new()),
            pending_blank_frames: Default::default(),
            node_wrappers: RefCell::new(HashMap::new()),
            pending_image_wrappers: RefCell::new(HashMap::new()),
            pending_video_plays: RefCell::default(),
            clock_origin: Cell::new(std::time::Instant::now()),
            doc,
            console: RefCell::new(Vec::new()),
            fetcher,
            request_fetcher,
            fetch_tx,
            fetch_responses: RefCell::default(),
            next_fetch_id: AtomicU64::new(1),
            in_flight: Cell::new(0),
            ws_connector,
            ws_evt_tx,
            ws_connecting: RefCell::default(),
            ws_senders: RefCell::new(HashMap::new()),
            next_ws_id: AtomicU64::new(1),
            mutations: RefCell::new(Vec::new()),
            observers_active: Cell::new(false),
            dom_version: Cell::new(0),
            query_index: RefCell::default(),
            document_names_version: Cell::new(0),
            frame_owner: Default::default(),
            frame_viewport: Cell::new(None),
            computed_cache: RefCell::new(None),
            previous_class_style: RefCell::default(),
            hit_regions: RefCell::default(),
            flow_ends: RefCell::default(),
            inline_fragments: RefCell::default(),
            layout_rects: RefCell::new(HashMap::new()),
            scroll_extents: RefCell::default(),
            applied_scroll: RefCell::default(),
            // Geometry is stale until the host seeds rectangles or a read forces layout.
            rects_dom_version: Cell::new(u64::MAX),
            style_context_revision: Cell::new(0),
            used_insets: RefCell::new(HashMap::new()),
            used_paddings: RefCell::default(),
            grid_tracks: RefCell::default(),
            used_margins: RefCell::new(HashMap::new()),
            vector_sizes: RefCell::default(),
            generated_sizes: RefCell::default(),
            animation_samples: RefCell::default(),
            image_natural: RefCell::new(HashMap::new()),
            image_readbacks: RefCell::default(),
            failed_images: RefCell::default(),
            frame_image_loads: RefCell::default(),
            canvas_pixels: RefCell::default(),
            viewport_scroll_x: Cell::new(0.),
            doc_width: Cell::new(0.),
            viewport_scroll_y: Cell::new(0.0),
            doc_height: Cell::new(0.0),
            page_url: RefCell::new(String::new()),
            cookie_getter,
            cookie_setter,
        })
    }

    /// Bump the DOM version so the cached cascade (`computed_cache`) is treated as stale. Called by
    /// every mutation primitive.
    fn bump_dom_version(&self) {
        self.dom_version.set(self.dom_version.get().wrapping_add(1));
    }

    fn bump_document_names(&self) {
        self.document_names_version
            .set(self.document_names_version.get().wrapping_add(1));
    }

    /// Note that the subtree at `id` is inserted, removed or replaced. Call it before children go
    /// and after new ones arrive.
    fn note_document_names(&self, id: dom::NodeId) {
        if subtree_names_document(&self.doc.borrow(), id) {
            self.bump_document_names();
        }
    }

    /// Record a mutation if any `MutationObserver` is registered. Cheap no-op otherwise.
    fn record_mutation(&self, rec: MutationRec) {
        if self.observers_active.get() {
            self.mutations.borrow_mut().push(rec);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// DOM helpers (engine-agnostic; operate directly on `dom::Document`). Reused from the prior
// implementation — these are pure Rust and unchanged in behavior.
// ---------------------------------------------------------------------------------------------

mod dom_helpers;
mod eval_loop;
mod forced_layout;
mod host_context;
mod iframe;
mod messaging;
pub use iframe::{FramePixels, FrameSnapshot};
/// Optional allocator for binaries hosting allocation-heavy JS workloads.
/// Libraries leave the process-wide choice to the executable.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use lumen::fastalloc::ClassAlloc as ScriptAllocator;
mod aria;
mod collections;
mod computed;
mod creation;
mod encoding;
mod indexeddb;
mod interfaces;
mod modules;
mod mutations;
mod navigation;
mod node_properties;
mod primitives;
mod runtime;
mod scripts;
mod selector;
mod session;
mod storage;
mod style_query;
mod svg_interfaces;
mod timers;
mod traversal;
mod tree;
mod url;
mod webcrypto;
mod worker;
mod wrappers;

pub(crate) use dom_helpers::*;
pub(crate) use eval_loop::*;
pub use host_context::*;
pub use iframe::*;
pub use modules::*;
pub(crate) use primitives::*;
pub use runtime::*;
pub(crate) use selector::*;
pub use session::*;
pub(crate) use style_query::*;
pub use worker::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_returns_value_string() {
        let mut rt = Runtime::new();
        let out = rt.eval("1 + 2 * 3");
        assert_eq!(out.value.as_deref(), Some("7"));
        assert!(out.error.is_none());
        assert!(out.console.is_empty());
    }

    #[test]
    fn console_log_is_captured() {
        let mut rt = Runtime::new();
        let out = rt.eval(r#"console.log("a", 1 + 1)"#);
        assert!(out.error.is_none(), "unexpected error: {:?}", out.error);
        assert_eq!(out.console, vec!["a 2".to_string()]);
    }

    #[test]
    fn console_handles_multiple_calls_and_types() {
        let mut rt = Runtime::new();
        let out = rt.eval(r#"console.log("x"); console.warn(true, [1,2,3]);"#);
        assert!(out.error.is_none());
        assert_eq!(out.console.len(), 2);
        assert_eq!(out.console[0], "x");
        // boolean + array formatting
        assert!(out.console[1].contains("true"));
        assert!(out.console[1].contains("1,2,3"));
    }

    #[test]
    fn syntax_error_populates_error_without_panic() {
        let mut rt = Runtime::new();
        let out = rt.eval("function (");
        assert!(out.error.is_some());
        assert!(out.value.is_none());
    }

    #[test]
    fn thrown_error_populates_error() {
        let mut rt = Runtime::new();
        let out = rt.eval(r#"throw new Error("boom")"#);
        assert!(out.error.is_some());
        assert!(out.error.as_deref().unwrap().contains("boom"));
    }

    #[test]
    fn deeply_nested_input_does_not_overflow() {
        // Regression: a recursive-descent parser can overflow a small thread stack on
        // deeply-nested real-world JS (e.g. youtube.com). `eval_batch` runs on a large stack and
        // V8 caps its own stack depth, so this must not crash the process — it either parses or
        // errors (V8 reports "Maximum call stack size exceeded"), but never faults.
        let depth = 4_000;
        let src = format!("{}1{}", "(".repeat(depth), ")".repeat(depth));
        let out = eval_batch(vec![src]);
        assert_eq!(out.len(), 1);
        assert!(out[0].error.is_some() || out[0].value.as_deref() == Some("1"));
    }

    #[test]
    fn eval_batch_shares_globals_in_order() {
        let out = eval_batch(vec!["var n = 21;".to_string(), "n * 2".to_string()]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].value.as_deref(), Some("42"));
    }

    #[test]
    fn state_persists_across_evals() {
        let mut rt = Runtime::new();
        let first = rt.eval("var x = 5;");
        assert!(first.error.is_none());
        let second = rt.eval("x * 2");
        assert_eq!(second.value.as_deref(), Some("10"));
    }

    // --- DOM-aware path (`run_with_dom`) ------------------------------------------------

    /// Build `<html><head><title>..</title></head><body>..</body></html>` plus any extra
    /// body children, returning the doc and the body id.
    fn doc_with_body(title: &str) -> (dom::Document, dom::NodeId) {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let html = doc.append_element(root, "html");
        let head = doc.append_element(html, "head");
        let t = doc.append_element(head, "title");
        doc.append_child(t, dom::NodeData::Text(title.to_string()));
        let body = doc.append_element(html, "body");
        (doc, body)
    }

    #[test]
    fn inner_html_serializes_child_markup_not_just_text() {
        // innerHTML must return tags + attributes (so framework in-DOM templates survive), not a
        // flattened text run.
        let (mut doc, body) = doc_with_body("");
        let span = doc.append_element(body, "span");
        if let dom::NodeData::Element(e) = &mut doc.get_mut(span).data {
            e.attrs.insert("class".to_string(), "hi".to_string());
        }
        doc.append_child(span, dom::NodeData::Text("x".to_string()));
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"document.body.innerHTML"#.to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some(r#"<span class="hi">x</span>"#)
        );
    }

    #[test]
    fn outer_html_preserves_detached_wrapper_attributes_and_void_elements() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var aside = document.createElement('aside');
                    aside.className = 'sidebar';
                    aside.setAttribute('title', 'a"b&c');
                    aside.innerHTML = '<h2>A &amp; B</h2><input disabled>';
                    var markup = aside.outerHTML;
                    document.body.insertAdjacentHTML('afterbegin', markup);
                    var copy = document.body.firstElementChild;
                    [markup,
                     copy.tagName + ':' + copy.className,
                     copy.querySelector('h2').textContent,
                     copy.querySelector('input').outerHTML,
                     document.documentElement.outerHTML.indexOf('<html>') === 0
                    ].join('|')"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some(
                r#"<aside class="sidebar" title="a&quot;b&amp;c"><h2>A &amp; B</h2><input disabled=""></aside>|ASIDE:sidebar|A & B|<input disabled="">|true"#
            )
        );
    }

    #[test]
    fn outer_html_preserves_html_raw_text_and_escapes_ordinary_text() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            var results = [];
            ['script', 'style'].forEach(function(tag) {
                var node = document.createElement(tag);
                node.textContent = 'a < b && c > d';
                results.push(node.innerHTML, node.outerHTML);
                var holder = document.createElement('div');
                holder.innerHTML = node.outerHTML;
                results.push(holder.firstChild.textContent);
            });
            var span = document.createElement('span');
            span.textContent = '<script>&';
            results.push(span.outerHTML);
            results.join('|')
        "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some(concat!(
                "a < b && c > d|<script>a < b && c > d</script>|a < b && c > d|",
                "a < b && c > d|<style>a < b && c > d</style>|a < b && c > d|",
                "<span>&lt;script&gt;&amp;</span>"
            ))
        );
        // The native serializer must not apply HTML raw-text rules in other namespaces.
        let mut doc = dom::Document::new();
        let svg_script = doc.append_element(doc.root(), "script");
        if let dom::NodeData::Element(e) = &mut doc.get_mut(svg_script).data {
            e.namespace = Some("http://www.w3.org/2000/svg".into());
        }
        doc.append_child(svg_script, dom::NodeData::Text("a < b".into()));
        assert_eq!(
            crate::dom_helpers::outer_html(&doc, svg_script),
            "<script>a &lt; b</script>"
        );
    }

    #[test]
    fn structured_clone_deep_copies_cycles_and_throws_on_uncloneable() {
        // Replaces the old JSON-roundtrip stub: must deep-copy Maps, preserve cycles and shared
        // ArrayBuffer aliasing, and raise DataCloneError on a function — none of which the stub did.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var r = [];
                    var m = new Map([["a", 1]]); var mc = structuredClone(m);
                    r.push(mc instanceof Map && mc.get("a") === 1 && mc !== m);
                    var c = {}; c.self = c; var cc = structuredClone(c);
                    r.push(cc.self === cc && cc !== c);
                    var buf = new ArrayBuffer(4); var v = { a: new Uint8Array(buf), b: new Uint8Array(buf) };
                    var vc = structuredClone(v); vc.a[0] = 9;
                    r.push(vc.b[0] === 9 && vc.a.buffer === vc.b.buffer && vc.a.buffer !== buf);
                    var threw = false; try { structuredClone(function () {}); } catch (e) { threw = e.name === "DataCloneError"; }
                    r.push(threw);
                    r.join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true|true|true|true"));
    }

    #[test]
    fn structured_clone_copies_data_from_custom_class_instances() {
        let out = env_eval(
            "https://example.com/",
            r#"
            class LocationData {
                constructor(path) { this.path = path; }
                get inherited() { throw new Error("prototype getter invoked"); }
                describe() { return this.path; }
            }
            const locationData = new LocationData("/workspace");
            const copy = structuredClone({ items: [locationData], active: locationData });
            let rejected = false;
            locationData.callback = () => {};
            try { structuredClone(locationData); }
            catch (e) { rejected = e.name === "DataCloneError"; }
            [copy.active.path, copy.active === copy.items[0], copy.active !== locationData,
             Object.getPrototypeOf(copy.active) === Object.prototype,
             !("describe" in copy.active), rejected].join("|")
            "#,
        );
        assert_eq!(out.error, None);
        assert_eq!(
            out.value.as_deref(),
            Some("/workspace|true|true|true|true|true")
        );
    }

    #[test]
    fn clone_preserves_buffer_aliases_and_defers_transfer_until_success() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const bytes = new Uint8Array([3, 4, 5]);
            const view = new DataView(bytes.buffer, 1);
            const graph = new Map([[bytes, new Set([view, bytes])]]);
            graph.set(graph, graph);
            const copy = structuredClone({ graph, bytes, view });
            let failed = false;
            try { structuredClone({bytes, fn(){}}, {transfer:[bytes.buffer]}); }
            catch(e) { failed = e.name === "DataCloneError"; }
            [copy.graph.get(copy.graph)===copy.graph, copy.graph.get(copy.bytes).has(copy.view),
             copy.bytes.buffer===copy.view.buffer, copy.view.getUint8(0), failed, bytes.byteLength].join()
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true,true,true,4,true,3"));
    }

    #[test]
    fn structured_clone_transfers_and_detaches_array_buffer() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var b = new ArrayBuffer(4); new Uint8Array(b)[0] = 7;
                    var c = structuredClone(b, { transfer: [b] });
                    var duplicate = false;
                    try { structuredClone(c, { transfer: [c, c] }); }
                    catch (e) { duplicate = e.name === "DataCloneError"; }
                    b.byteLength + ":" + c.byteLength + ":" + new Uint8Array(c)[0] + ":" + duplicate"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("0:4:7:true"));
    }

    #[test]
    fn popover_internals_animations_and_view_transitions_have_state() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                r#"var log=[]; var p=document.createElement('div'); p.setAttribute('popover','auto');
                   document.body.appendChild(p); p.addEventListener('beforetoggle',e=>log.push(e.oldState+'>'+e.newState));
                   p.addEventListener('toggle',e=>log.push(e.type)); p.showPopover();
                   var shown=p.togglePopover(true); p.hidePopover();
                   class FormThing { static formAssociated=true; }
                   customElements.define('form-thing',FormThing); var f=document.createElement('form'); f.id='f';
                   var c=document.createElement('form-thing'); f.appendChild(c); document.body.appendChild(f);
                   var internals=c.attachInternals(); internals.setFormValue('answer');
                   internals.setValidity({customError:true},'bad');
                   var invalid=!internals.checkValidity() && internals.form===f && c.__formValue==='answer';
                   var a=p.animate([{opacity:0},{opacity:1}],100000); var tracked=p.getAnimations()[0]===a && document.getAnimations()[0]===a; a.cancel();
                   var vt=document.startViewTransition(function(){document.body.setAttribute('data-vt','ran')});
                   [shown,getComputedStyle(p).display,log.join(','),invalid,tracked,vt.types instanceof Set].join('|')"#
                    .to_string(),
                "document.body.getAttribute('data-vt')".to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|none|closed>open,toggle,open>closed,toggle|true|true|true")
        );
        assert_eq!(out[1].value.as_deref(), Some("ran"));
    }

    #[test]
    fn custom_element_lifecycle_callbacks_fire_in_order() {
        // connectedCallback already worked; this also exercises the new attributeChangedCallback
        // (only for observedAttributes) and disconnectedCallback (via the removeChild wrapper).
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"globalThis.__log = [];
                    class XEl extends HTMLElement {
                      static get observedAttributes() { return ["data-x"]; }
                      connectedCallback() { __log.push("connected"); }
                      disconnectedCallback() { __log.push("disconnected"); }
                      attributeChangedCallback(n, o, v) { __log.push("attr:" + n + ":" + o + ":" + v); }
                    }
                    customElements.define("x-el", XEl);
                    var e = document.createElement("x-el");
                    document.body.appendChild(e);
                    e.setAttribute("data-x", "1");
                    e.setAttribute("data-x", "2");
                    e.setAttribute("data-y", "z");   // not observed -> no callback
                    e.removeAttribute("data-x");
                    e.remove();
                    __log.join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("connected|attr:data-x:null:1|attr:data-x:1:2|attr:data-x:2:null|disconnected")
        );
    }

    #[test]
    fn node_prototype_get_root_node_tracks_real_and_composed_roots() {
        let doc = html::parse("<body><div></div></body>");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const root = Node.prototype.getRootNode;
            const contains = Node.prototype.contains;
            function check(ok, msg) { if (!ok) throw new Error(msg); }
            const host = document.querySelector("div");
            check(root.call(host) === document && document.getRootNode() === document, "connected");
            check(contains.call(document, host) && !contains.call(host, null), "contains");
            const frag = document.createDocumentFragment();
            const text = frag.appendChild(document.createTextNode("text"));
            check(root.call(text) === frag, "fragment");
            check(contains.call(frag, text) && contains.call(text, text), "inclusive");
            const outer = host.attachShadow({mode: "open"});
            const inner = outer.appendChild(document.createElement("div")).attachShadow({mode: "closed"});
            inner.appendChild(text);
            check(text.getRootNode() === inner && root.call(inner) === inner, "shadow");
            check(inner.contains(text) && !outer.contains(text) && !host.contains(text), "shadow scope");
            check(root.call(text, {composed: true}) === document, "composed");
            host.remove();
            check(text.getRootNode({composed: true}) === host, "detached");
            const t = document.createElement("template");
            t.innerHTML = "<span></span>";
            check(t.content.firstChild.getRootNode({composed:true}) === t.content, "template");
            check(t.content.contains(t.content.firstChild) && !t.contains(t.content.firstChild), "template scope");
            let rejected = false;
            try { root.call({}); } catch (e) { rejected = e instanceof TypeError; }
            rejected
            "#.into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true"));
    }

    #[test]
    fn nested_templates_share_an_inert_document_with_node_factories() {
        let doc = html::parse("<body></body>");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const t = document.createElement("template");
            t.innerHTML = '<div><template is="x-wrapper"></template></div>';
            const nested = t.content.firstChild.firstChild;
            const owner = nested.ownerDocument;
            let constructed = 0;
            customElements.define("x-wrapper", class extends HTMLElement {
                constructor() { super(); constructed++; }
            });
            const wrapper = owner.createElement(nested.getAttribute("is"));
            const inert = constructed === 0 && wrapper.ownerDocument === owner;
            nested.parentNode.replaceChild(wrapper, nested);
            wrapper.appendChild(nested);
            const other = document.createElement("template");
            const foreign = document.implementation.createHTMLDocument().createElement("template");
            [inert, owner !== document, owner.defaultView === null, owner.documentElement === null,
             owner === t.content.ownerDocument, owner === nested.content.ownerDocument,
             owner === other.content.ownerDocument, owner !== foreign.content.ownerDocument,
             wrapper.localName, wrapper.firstChild === nested].join("|")
            "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|true|true|true|true|true|true|true|x-wrapper|true")
        );
    }

    #[test]
    fn adopted_template_clones_upgrade_before_property_assignment() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const events = [];
            class Row extends HTMLElement {
                constructor() { super(); this.id = "0"; events.push("new"); }
                get id() { return this._id; }
                set id(value) { this._id = value; }
                connectedCallback() { events.push("connected", this.id, this.hasAttribute("id")); }
            }
            customElements.define("x-row", Row);
            const t = document.createElement("template");
            t.innerHTML = "<div><x-row></x-row><template><x-row></x-row></template></div>";
            const inert = t.content.cloneNode(true);
            events.push(inert.ownerDocument === document, inert.firstChild.ownerDocument === document);
            const source = document.adoptNode(t.content);
            events.push(source === t.content, source.ownerDocument === document,
                source.firstChild.ownerDocument === document, source.querySelector("x-row") instanceof Row);
            const copy = source.cloneNode(true);
            const row = copy.querySelector("x-row");
            events.push(row instanceof Row);
            row.id = "7";
            document.body.appendChild(copy);
            events.join("|")
            "#.into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("false|false|true|true|true|false|new|true|connected|7|false")
        );
    }

    #[test]
    fn import_upgrades_custom_elements_before_property_assignment() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const events = [];
            class Label extends HTMLElement {
                constructor() { super(); events.push("new"); }
                set label(value) { this.textContent = value; events.push("setter"); }
                connectedCallback() { events.push("connected"); }
            }
            customElements.define("x-label", Label);
            const t = document.createElement("template");
            t.innerHTML = "<div><x-label></x-label><template><x-label></x-label></template></div>";
            const original = t.content.querySelector("x-label");
            const fragment = document.importNode(t.content, true);
            const label = fragment.querySelector("x-label");
            events.push(label instanceof Label, original instanceof Label);
            label.label = "Hello";
            events.push(label.textContent);
            document.body.appendChild(fragment);
            events.push(document.importNode(original, false) instanceof Label);
            events.join("|")
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("new|true|false|setter|Hello|connected|new|true")
        );
    }

    #[test]
    fn custom_element_names_follow_constructor_identity_during_upgrades() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const events = [];
            document.body.innerHTML = '<x-one id="a"></x-one><x-two></x-two><x-one id="b"></x-one>';
            const make = () => class SameName extends HTMLElement {
                connectedCallback() { events.push(customElements.getName(this.constructor) + this.id); }
            };
            const one = make(), two = make();
            customElements.define('x-two', two);
            customElements.define('x-one', one);
            try { customElements.define('x-copy', one); } catch (e) { events.push(e.name); }
            events.push(customElements.getName(make()) === null);
            events.push(new one().localName);
            events.join('|')
            "#.into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("x-two|x-onea|x-oneb|NotSupportedError|true|x-one")
        );
    }

    #[test]
    fn custom_element_registration_rechecks_identity_after_options_getter() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            class Card extends HTMLElement {}
            let error;
            try {
                customElements.define('x-outer', Card, {
                    get extends() { customElements.define('x-inner', Card); }
                });
            } catch (e) { error = e.name; }
            [error, customElements.getName(Card), customElements.get('x-outer') === undefined].join('|')
            "#.into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("NotSupportedError|x-inner|true")
        );
    }

    #[test]
    fn custom_elements_upgrade_unwrapped_clone_descendants_on_connection() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const events = [];
            class Child extends HTMLElement {
                constructor() { super(); events.push("new"); }
                connectedCallback() { events.push("connected"); }
            }
            const second = document.createElement("div");
            second.innerHTML = "<x-late></x-late>";
            customElements.define("x-late", Child);
            const t = document.createElement("template");
            t.innerHTML = "<div><x-late></x-late><template><x-late></x-late></template></div>";
            const first = t.content.cloneNode(true);
            events.push("insert");
            document.body.appendChild(first);
            events.push(document.querySelector("x-late") instanceof Child);
            events.push("upgrade");
            customElements.upgrade(second);
            events.push("attach");
            document.body.appendChild(second);
            events.join("|")
            "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("insert|new|connected|true|upgrade|new|attach|connected")
        );
    }

    #[test]
    fn traversal_uses_the_live_template_fragment_as_parent() {
        let doc = html::parse("<body></body>");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const t = document.createElement('template');
            t.innerHTML = '<a><!--inside--></a><template><i></i></template><!--end-->';
            document.body.append(t, document.createElement('p'));
            const f = t.content, w = document.createTreeWalker(document, 129);
            w.currentNode = f;
            const seen = [];
            for (let n; (n = w.nextNode());) seen.push(n.localName || n.data);
            const rooted = document.createTreeWalker(f);
            const parent = rooted.firstChild() === f.firstChild && rooted.parentNode() === f;
            const it = document.createNodeIterator(f, 1);
            const first = it.nextNode() === f.firstChild;
            t.innerHTML = '<strong>new</strong>';
            w.currentNode = f;
            [seen.join(','),parent,first,w.nextNode().localName].join('|')
        "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("a,inside,template,end|true|true|strong")
        );
    }

    #[test]
    fn live_template_content_moves_children_on_insertion() {
        let doc = html::parse("<html><head></head><body></body></html>");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const t = document.createElement('template');
            t.innerHTML = '<style>body { color: blue }</style><!--end-->';
            const f = t.content, first = f.firstChild, last = f.lastChild;
            function check(ok, message) { if (!ok) throw new Error(message); }
            check(document.head.appendChild(f) === f, 'return value');
            check(t.content === f && !f.childNodes.length, 'empty live fragment');
            check(document.head.lastChild === last && last.previousSibling === first, 'order');
            check(first.ownerDocument === document, 'adoption');
            t.innerHTML = '<b>new</b>';
            const b = f.firstChild;
            let error;
            try { b.appendChild(f); } catch (e) { error = e.name; }
            check(error === 'HierarchyRequestError' && f.firstChild === b, 'cycle');
            check(document.head.insertBefore(f, first) === f && first.previousSibling === b, 'ref');
            t.innerHTML = '<i>middle</i>';
            document.body.append('before', f, 'after');
            check(document.body.textContent === 'beforemiddleafter' && !f.childNodes.length, 'append');
            true
            "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true"));
    }

    #[test]
    fn rendered_text_excludes_default_hidden_script_source() {
        let doc = html::parse("<body><span>Visible</span><script>/* source */</script></body>");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const s = document.querySelector('script');
            const before = [document.body.innerText, document.body.outerText, s.innerText,
                document.body.textContent, getComputedStyle(s).display];
            s.style.display = 'inline';
            before.concat(document.body.innerText).join('|')
            "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("Visible|Visible|/* source */|Visible/* source */|none|Visible/* source */")
        );
    }

    #[test]
    fn custom_elements_construct_before_reactions_and_templates_clone() {
        let doc = html::parse("<body><x-ready id=existing></x-ready></body>");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            var log = [];
            class Ready extends HTMLElement {
                constructor() { super(); this.ready = true; log.push('construct'); }
                connectedCallback() { log.push('connect:' + this.ready); }
            }
            customElements.define('x-ready', Ready);
            var fresh = document.createElement('x-ready');
            document.body.appendChild(fresh);
            var direct = new Ready();
            var t = document.createElement('template');
            t.innerHTML = '<!----> <span>one</span> <!---->';
            var c = t.content.cloneNode(true);
            var first = Object.getOwnPropertyDescriptor(Node.prototype, 'firstChild').get;
            var next = Object.getOwnPropertyDescriptor(Node.prototype, 'nextSibling').get;
            var preserved = next.call(first.call(c)).nodeType === 3;
            document.body.appendChild(c);
            [log.join(','), direct.localName, direct.ready, preserved,
             t.content.childNodes.length, c.childNodes.length].join('|')
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("construct,connect:true,construct,connect:true,construct|x-ready|true|true|5|0")
        );
    }

    #[test]
    fn node_identity_getters_accept_borrowed_receivers() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const getter = key => Object.getOwnPropertyDescriptor(Node.prototype, key).get;
            const name = getter('nodeName'), kind = getter('nodeType');
            const script = document.createElement('script');
            const nodes = [script, document, document.createTextNode('x'),
                document.createElementNS('urn:test', 't:Item'), document.createAttribute('id')];
            let rejected = 0;
            for (const get of [name, kind]) {
                try { get.call({nodeName:'FAKE',nodeType:1}); }
                catch (err) { if (err instanceof TypeError) rejected++; }
            }
            [String.prototype.toLowerCase.call(name.call(script)),
             nodes.map(n => kind.call(n) + ':' + name.call(n)).join(','), rejected].join('|')
            "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("script|1:SCRIPT,9:#document,3:#text,1:t:Item,2:id|2")
        );
    }

    #[test]
    fn cached_dom_reads_follow_prototype_changes_and_keep_the_receiver() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const a = document.createElement("a"), b = document.createElement("a");
            document.body.appendChild(a);
            function parent(node) { return node.parentNode; }
            function append(node) { return node.appendChild; }
            const original = Node.prototype.appendChild;
            for (let i = 0; i < 100; ++i) {
                if (parent(a) !== document.body || parent(b) !== null ||
                    append(a) !== original) throw new Error("wrong receiver");
            }
            Object.defineProperty(Element.prototype, "parentNode", {
                configurable: true, get() { return this; }
            });
            const shadowed = parent(a) === a && parent(b) === b;
            delete Element.prototype.parentNode;
            Node.prototype.appendChild = function () { return this; };
            const replaced = append(a).call(b) === b;
            Node.prototype.appendChild = original;
            append(a).call(b, a);
            shadowed && replaced && parent(a) === b && parent(b) === null
            "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].value.as_deref(), Some("true"), "{out:?}");
    }

    #[test]
    fn borrowed_frame_attribute_methods_use_the_receivers_document() {
        let out = env_eval(
            "https://example.test/",
            r#"(() => {
            const frame=document.createElement('iframe');
            document.head.appendChild(frame);
            const {Element: ForeignElement, Document: ForeignDocument}=frame.contentWindow;
            const {getAttribute, setAttribute, removeAttribute}=ForeignElement.prototype;
            const {createElement}=ForeignDocument.prototype;
            frame.remove();
            const script=createElement.call(document,'script');
            if (script.ownerDocument!==document) return 'foreign';
            Element.prototype.getAttribute=() => 'overridden';
            setAttribute.call(script,'src','/page.js');
            const src=getAttribute.call(script,'src');
            removeAttribute.call(script,'src');
            return [src,getAttribute.call(script,'src')===null].join();
        })()"#,
        );
        assert_eq!(out.value.as_deref(), Some("/page.js,true"), "{out:?}");
    }

    #[test]
    fn document_script_and_storage_descriptors_support_native_method_wrappers() {
        let out = env_eval(
            "https://example.test/",
            r#"(() => {
            const descriptor = Object.getOwnPropertyDescriptor;
            for (const key of ["getElementsByTagName", "getElementsByTagNameNS", "getElementsByClassName"]) {
                const method = descriptor(Document.prototype, key)?.value;
                if (typeof method !== "function" || descriptor(document, key) || document[key] !== method) return key;
            }
            for (const [proto,keys] of [
                [Document.prototype, ["createElement", "createElementNS", "append", "prepend", "write", "cookie", "getElementsByTagName"]],
                [Node.prototype, ["parentElement"]],
                [Element.prototype, ["tagName"]],
                [HTMLScriptElement.prototype, ["src", "type", "defer", "async"]],
                [HTMLIFrameElement.prototype, ["src", "height"]],
                [Storage.prototype, ["setItem", "removeItem"]]
            ]) {
                for (const key of keys) {
                    const desc = descriptor(proto,key);
                    if (!desc || !desc.configurable) return key;
                }
            }
            let seen = "";
            const create = Document.prototype.createElement;
            Document.prototype.createElement = function(...args) {
                seen += args[0];
                return create.apply(this,args);
            };
            const script = document.createElement("script");
            script.extra = 1;
            if (Object.keys(script).join() !== "extra") return "enumeration";
            const src = descriptor(HTMLScriptElement.prototype,"src");
            Object.defineProperty(HTMLScriptElement.prototype, "src", {
                ...src, set(url){ seen += ":" + url; src.set.call(this,url); }
            });
            script.src = "/app.js";
            if (script.src !== "https://example.test/app.js") return script.src;
            if (descriptor(Element.prototype,"tagName").get.call(script) !== "SCRIPT") return "tag";
            const set = Storage.prototype.setItem;
            set.call(sessionStorage,"test","s");
            set.call(localStorage,"test","l");
            const result = seen+":"+sessionStorage.test+localStorage.test;
            Storage.prototype.removeItem.call(localStorage,"test");
            return result;
        })()"#,
        );
        assert_eq!(out.value.as_deref(), Some("script:/app.js:sl"), "{out:?}");
    }

    #[test]
    fn prototype_child_getters_support_repeated_toolbar_updates() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const getter = (proto, name) => Object.getOwnPropertyDescriptor(proto,name).get;
            const nodes = getter(Node.prototype,'childNodes');
            const children = getter(Element.prototype,'children');
            const first = getter(Element.prototype,'firstElementChild');
            const last = getter(Element.prototype,'lastElementChild');
            const next = getter(Element.prototype,'nextElementSibling');
            const bar = document.createElement('div');
            const list = children.call(bar), all = nodes.call(bar);
            bar.appendChild(document.createTextNode(' '));
            for (let i=0;i<2;i++) {
                while (children.call(bar)[0]) bar.removeChild(last.call(bar));
                bar.appendChild(document.createElement('span'));
                bar.appendChild(document.createElement('button'));
            }
            let bad = false;
            try { children.call(bar.firstChild); } catch(e) { bad = e instanceof TypeError; }
            [list === bar.children, all === bar.childNodes, list.length, all.length,
             next.call(first.call(bar)) === last.call(bar), bad].join('|')
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true|true|2|3|true|true"));
    }

    #[test]
    fn adopted_sheet_edits_reach_each_root_after_removal_and_readoption() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const sheet = new CSSStyleSheet();
            sheet.replaceSync(":host { color: red; }");
            const roots = Array.from({length: 2}, () => {
                const host = document.body.appendChild(document.createElement("div"));
                const root = host.attachShadow({mode:"open"});
                root.adoptedStyleSheets = [sheet];
                return root;
            });
            const mirrors = Array.from(document.querySelectorAll("style[data-adopted-stylesheets]"));
            const both = s => mirrors.every(m => m.textContent.includes(s));
            const results = [mirrors.length, both("red"), mirrors[0].textContent !== mirrors[1].textContent];
            sheet.cssRules[0].style.setProperty("color", "blue");
            results.push(both("blue"));
            for (const root of roots) root.adoptedStyleSheets = [];
            sheet.insertRule(".extra { color: green; }", 1);
            for (const root of roots) root.adoptedStyleSheets = [sheet];
            results.push(both("green"));
            sheet.deleteRule(1);
            results.push(mirrors.every(m => !m.textContent.includes("green")));
            results.join("|")
            "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("2|true|true|true|true|true"),
            "{out:?}"
        );
    }

    #[test]
    fn assigned_elements_track_slot_variables_and_host_classes() {
        let doc = html::parse("<body><div><section></section></div></body>");
        let (_,out)=run_with_dom(doc,vec![r#"
            const host=document.querySelector("div");
            const light=host.firstElementChild;
            const root=host.attachShadow({mode:"open"});
            root.innerHTML="<style>slot{--size:17px}::slotted(*){width:var(--size)}:host(.active) ::slotted(.wide){width:66px}</style><slot></slot>";
            const widths=[light.offsetWidth];
            root.querySelector("slot").style.setProperty("--size","26px");
            widths.push(light.offsetWidth);
            host.className="active";
            light.className="wide";
            widths.push(light.offsetWidth);
            widths.join(",")
        "#.into()],"https://example.com/");
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("17,26,66"));
    }

    #[test]
    fn shadow_sheets_stay_live_and_validate_adoption_atomically() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const host = document.body.appendChild(document.createElement("div"));
            const root = host.attachShadow({mode:"open"});
            const list = root.styleSheets;
            const style = root.appendChild(document.createElement("style"));
            const s = new CSSStyleSheet();
            s.replaceSync(":host(.on) { color: red; }");
            root.adoptedStyleSheets.push(s);
            let error;
            try { root.adoptedStyleSheets.push(s, {}); } catch (e) { error = e.name; }
            const mirror = document.querySelector("style[data-adopted-stylesheets]");
            const result = [root.adoptedStyleSheets.length, error, list.item(0) === style.sheet,
                document.styleSheets.length, mirror.textContent.includes('"].on')];
            s.replaceSync(".x { color: blue; }");
            result.push(mirror.textContent.includes("blue"));
            root.adoptedStyleSheets.pop();
            style.remove();
            result.push(list.length, mirror.textContent === "");
            result.join("|")
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("1|NotAllowedError|true|0|true|true|0|true")
        );
    }

    #[test]
    fn slots_return_live_assignments_and_flatten_forwarded_fallback() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const host=document.createElement('div');
            host.innerHTML='text<!--omit--><b slot="item">named</b>';
            const root=host.attachShadow({mode:'open'});
            root.innerHTML='<section><slot name="item"><i>fallback</i></slot></section><slot></slot><slot name="item"></slot>';
            const [named,def,duplicate]=root.querySelectorAll('slot');
            const child=root.querySelector('section').attachShadow({mode:'open'});
            child.innerHTML='<slot></slot>';
            const forward=child.querySelector('slot');
            const old=named.assignedNodes();
            const result=[old[0]===host.querySelector('b'),def.assignedNodes()[0].nodeType,def.assignedElements().length,duplicate.assignedNodes().length,forward.assignedNodes()[0]===named,forward.assignedElements({flatten:true})[0].textContent];
            old[0].removeAttribute('slot');
            result.push(named.assignedNodes().length,old.length,forward.assignedNodes({flatten:true})[0].textContent,def.assignedElements().length);
            result.join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("true|3|0|0|true|named|0|1|fallback|1"),
            "{out:?}"
        );
    }

    #[test]
    fn late_definition_upgrades_hosts_in_closed_shadow_roots() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const root = document.body.attachShadow({mode: 'closed'});
            root.innerHTML = '<nested-host></nested-host>';
            customElements.define('nested-host', class extends HTMLElement {
                constructor() {
                    super();
                    this.attachShadow({mode: 'open'}).innerHTML = '<button>nested</button>';
                }
            });
            root.querySelector('nested-host').shadowRoot.querySelector('button').textContent
        "#,
        );
        assert_eq!(out.value.as_deref(), Some("nested"), "{out:?}");
    }

    #[test]
    fn direct_shadow_children_have_no_parent_element() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                ["open", "closed"].every(mode => {
                    const host = document.body.appendChild(document.createElement("div"));
                    const root = host.attachShadow({mode});
                    const child = root.appendChild(document.createElement("div"));
                    const text = root.appendChild(document.createTextNode("text"));
                    const inner = child.appendChild(document.createElement("span"));
                    return child.parentNode === root && child.parentElement === null &&
                           text.parentNode === root && text.parentElement === null &&
                           inner.parentElement === child && root.firstElementChild === child;
                })
            "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].value.as_deref(), Some("true"), "{out:?}");
    }

    #[test]
    fn selectors_do_not_cross_shadow_roots() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            var host = document.createElement('div'); document.body.appendChild(host);
            var root = host.attachShadow({mode:'open'});
            root.innerHTML = '<input id=private class=inside>';
            var nested = root.appendChild(document.createElement('div')).attachShadow({mode:'open'});
            nested.innerHTML = '<input id=nested>';
            [document.querySelectorAll('.inside').length, host.querySelectorAll('input').length,
             root.querySelectorAll('input').length, document.getElementsByTagName('input').length,
             document.getElementById('private') === null,
             root.getElementById('private') === root.querySelector('.inside'),
             root.getElementById('nested') === null].join('|')
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("0|0|1|0|true|true|true"));
    }

    #[test]
    fn event_listener_objects_resolve_handle_event_at_dispatch() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            var el = document.createElement('button'), calls = [];
            var listener = {handleEvent(e) { calls.push(this === listener && e.target === el); }};
            el.addEventListener('click', listener);
            el.addEventListener('click', listener);
            el.dispatchEvent(new Event('click'));
            listener.handleEvent = function() { calls.push('updated'); };
            el.dispatchEvent(new Event('click'));
            el.removeEventListener('click', listener);
            el.dispatchEvent(new Event('click'));
            el.addEventListener('click', listener, {once:true});
            el.dispatchEvent(new Event('click'));
            el.dispatchEvent(new Event('click'));
            calls.join('|')
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true|updated|updated"));
    }

    #[test]
    fn queued_scripts_check_their_document_at_execution() {
        let (session, _, outputs) = Session::new(
            html::parse("<body><iframe></iframe></body>"),
            vec![r#"
                var events = [];
                const other = document.implementation.createHTMLDocument('');
                function prepare(name, module) {
                    const parent = document.createElement('div');
                    const script = document.createElement('script');
                    script.id = name;
                    if (module) script.type = 'module';
                    script.src = '/' + name + '.js';
                    script.onload = () => events.push(name + ':load');
                    script.onerror = () => events.push(name + ':error');
                    parent.appendChild(script);
                    document.body.appendChild(parent);
                    return parent;
                }
                other.body.appendChild(prepare('away', false));
                const detached = prepare('detached', true);
                other.body.appendChild(detached);
                detached.remove();
                const frame = document.querySelector('iframe').contentDocument;
                frame.body.appendChild(prepare('adopted', true));
                const back = prepare('back', true);
                other.body.appendChild(back);
                document.body.appendChild(back);
                prepare('removed', false).remove();
            "#
            .into()],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            Box::new(|url| {
                let name = url
                    .strip_prefix("https://example.com/")?
                    .strip_suffix(".js")?;
                Some((format!("events.push('{name}');"), "text/javascript".into()))
            }),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs.iter().all(|o| o.error.is_none()), "{outputs:?}");
        assert_eq!(
            session.repl_eval("events.join('|')").0,
            "back|back:load|removed|removed:load"
        );
    }

    #[test]
    fn dynamic_module_scripts_load_dependencies_and_run_once() {
        let (session, _, outputs) = Session::new(
            html::parse("<body></body>"),
            vec![r#"
                var events = [];
                var s = document.createElement('script');
                s.type = 'module'; s.src = '/assets/main.js';
                s.onload = () => { events.push('loaded'); document.body.appendChild(s); };
                document.head.appendChild(s);
                events.push('inserted');
            "#
            .into()],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            Box::new(|url| {
                let source = match url {
                    "https://example.com/assets/main.js" => "import {name} from './dep.js'; events.push(name, document.currentScript === null, import.meta.url);",
                    "https://example.com/assets/dep.js" => "export const name = 'module';",
                    _ => return None,
                };
                Some((source.into(), "text/javascript".into()))
            }),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs.iter().all(|o| o.error.is_none()), "{outputs:?}");
        assert_eq!(
            session.repl_eval("events.join('|')").0,
            "inserted|module|true|https://example.com/assets/main.js|loaded"
        );
    }

    #[test]
    fn dynamic_module_scripts_defer_inline_code_and_report_missing_sources() {
        let (session, _, outputs) = Session::new(
            html::parse("<body></body>"),
            vec![r#"
                var events = [];
                const inline = document.createElement('script');
                inline.type = 'MODULE';
                inline.textContent = 'export const local = 1; events.push(document.currentScript === null);';
                document.head.appendChild(inline);
                const missing = document.createElement('script');
                missing.type = 'module';
                missing.src = '/missing.js';
                missing.onerror = () => events.push('error');
                missing.onload = () => events.push('unexpected load');
                document.head.appendChild(missing);
                events.push('inserted');
            "#.into()],
            Vec::new(), HashMap::new(), "https://example.com/", no_fetch(),
            no_request(), no_ws(), noop_cookie_get(), noop_cookie_set(), None,
        );
        assert!(outputs.iter().all(|o| o.error.is_none()), "{outputs:?}");
        assert_eq!(
            session.repl_eval("events.join('|') + ':' + typeof local").0,
            "inserted|true|error:undefined"
        );
    }

    #[test]
    fn dynamic_script_referrer_uses_document_origin_and_respects_policy() {
        let (session, _, outputs) = Session::new(
            html::parse("<head><base href='https://assets.test/'></head><body></body>"),
            vec![r#"
            var events = [];
            function add(src, policy) {
                let s = document.createElement('script');
                s.src = src;
                if (policy) s.setAttribute('referrerpolicy', policy);
                document.head.appendChild(s);
            }
            add('first.js');
            add('second.js','no-referrer');
            add('http://cdn.test/plain.js');
            "#
            .into()],
            Vec::new(),
            HashMap::new(),
            "https://site.test:8443/private?query#anchor",
            Box::new(|_| Some(("events.push('omitted')".into(), "text/javascript".into()))),
            Arc::new(|_, url, _, headers| {
                assert_eq!(url, "https://assets.test/first.js");
                assert_eq!(headers, r#"{"Referer":"https://site.test:8443/"}"#);
                Some(FetchResponse::Http {
                    status: 200,
                    status_text: "OK".into(),
                    url: url.into(),
                    content_type: "text/javascript".into(),
                    headers: vec![],
                    body: b"events.push('origin')".to_vec(),
                })
            }),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs.iter().all(|out| out.error.is_none()), "{outputs:?}");
        assert_eq!(
            session.repl_eval("events.join('|')").0,
            "origin|omitted|omitted"
        );
    }

    #[test]
    fn legacy_java_probe_reports_no_plugin() {
        assert_eq!(
            env_eval("https://example.com/", "navigator.javaEnabled()")
                .value
                .as_deref(),
            Some("false")
        );
    }

    #[test]
    fn legacy_expiry_dates_match_local_midnight() {
        let out = env_eval(
            "https://example.com/",
            r#"new Date("07/01/2020").getTime() === new Date(2020, 6, 1).getTime()"#,
        );
        assert_eq!(out.value.as_deref(), Some("true"));
    }

    #[test]
    fn window_load_waits_for_dynamic_modules_and_failed_scripts() {
        let script = r#"
            window.order = [];
            window.setTimeout = () => { throw new Error('page timer called'); };
            document.addEventListener('DOMContentLoaded', () => order.push('dom'));
            const module = document.createElement('script');
            module.type = 'module';
            module.src = '/frontend.js';
            module.onload = () => order.push('module');
            document.head.appendChild(module);
        "#;
        let (session, _, _) = Session::new(
            html::parse("<body></body>"),
            vec![script.into()],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            Box::new(|url| {
                (url == "https://example.com/frontend.js").then(|| {
                    (
                        r#"
                    window.order.push(document.readyState);
                    window.addEventListener('load', () => window.order.push(document.readyState));
                    Promise.resolve().then(() => {
                        const missing = document.createElement('script');
                        missing.src = '/missing.js';
                        missing.onerror = () => window.order.push('error');
                        document.head.appendChild(missing);
                    });
                "#
                        .into(),
                        "text/javascript".into(),
                    )
                })
            }),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        let (value, _, _) = session.repl_eval("order.join('|')");
        assert_eq!(value, "dom|interactive|module|error|complete");
    }

    #[test]
    fn dynamic_classic_scripts_share_strict_globals_without_calling_page_eval() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            var events = [];
            function append(text) {
                const script = document.createElement('script');
                script.text = text;
                document.head.appendChild(script);
            }
            window.eval = () => events.push('intercepted');
            append('// deferred helper\n"use strict"; var helper = () => 42;');
            append('events.push(window.helper(), helper())');
            events.join('|')
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].value.as_deref(), Some("42|42"), "{out:?}");
    }

    #[test]
    fn blob_module_imports_resolve_through_the_live_object_url_store() {
        let (session, _, outputs) = Session::new(
            html::parse("<body></body>"),
            vec![r##"
                var events = [];
                function moduleUrl(source, type = 'text/javascript') {
                    return URL.createObjectURL(new Blob([source], {type}));
                }
                const dep = moduleUrl('export const answer = 42');
                const entry = document.createElement('script');
                entry.type = 'module';
                entry.src = moduleUrl("import {answer} from '" + dep + "#v'; events.push(answer)");
                document.head.appendChild(entry);
                const revoked = moduleUrl('export default 1');
                URL.revokeObjectURL(revoked);
                import(revoked).catch(() => events.push('revoked'));
                import(moduleUrl('export default 1', '')).catch(() => events.push('mime'));
                import(moduleUrl('export default 7')).then(m => events.push(m.default));
            "##
            .into()],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            Box::new(|url| panic!("object URL reached network fetcher: {url}")),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs.iter().all(|o| o.error.is_none()), "{outputs:?}");
        assert_eq!(
            session.repl_eval("events.sort().join('|')").0,
            "42|7|mime|revoked"
        );
    }

    #[test]
    fn dynamic_blob_scripts_capture_source_before_revocation() {
        let (session, _, outputs) = Session::new(
            html::parse("<body></body>"),
            vec![r#"
                var events = [];
                function add(url, type, label) {
                    const script = document.createElement('script');
                    script.type = type;
                    script.src = url;
                    script.onload = () => events.push(label + ':load');
                    script.onerror = () => events.push(label + ':error');
                    document.head.appendChild(script);
                }
                const body = "events.push(document.currentScript ? 'classic' : 'module')";
                const url = URL.createObjectURL(new Blob([body], {type:'text/javascript'}));
                add(url, 'text/javascript', 'first');
                add(url, 'module', 'second');
                URL.revokeObjectURL(url);
                add(url, 'text/javascript', 'revoked');
                add(URL.createObjectURL(new Blob([body])), 'module', 'untyped');
                events.push('inserted');
            "#
            .into()],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            Box::new(|_| panic!("object URL reached network fetcher")),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs.iter().all(|o| o.error.is_none()), "{outputs:?}");
        assert_eq!(
            session
                .repl_eval("events.shift() + ':' + events.sort().join('|')")
                .0,
            "inserted:classic|first:load|module|revoked:error|second:load|untyped:error"
        );
    }

    #[test]
    fn dynamic_classic_scripts_execute_once_with_current_script() {
        let doc = html::parse("<body></body>");
        let (session, _, outputs) = Session::new(
            doc,
            vec![r#"
            var events = [];
            var s = document.createElement('script'); s.id = 'dynamic'; s.src = '/dynamic.js';
            s.onload = function() { events.push('load'); document.body.appendChild(s); };
            document.head.appendChild(s);
            var inert = document.createElement('div');
            inert.innerHTML = '<script>events.push("inert")<\/script>';
            document.body.appendChild(inert);
            document.body.appendChild(inert.firstChild.cloneNode(true));
        "#
            .into()],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            Box::new(|url| {
                (url == "https://example.com/dynamic.js").then(|| {
                    (
                        "events.push(document.currentScript.id);".into(),
                        "text/javascript".into(),
                    )
                })
            }),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs.iter().all(|out| out.error.is_none()), "{outputs:?}");
        let (value, _, _) =
            session.repl_eval("events.join('|') + ':' + (document.currentScript === null)");
        assert_eq!(value, "dynamic|load:true");
    }

    #[test]
    fn event_target_subclasses_can_dispatch_through_super() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(doc, vec![r#"
            class Model extends EventTarget { notify() { return super.dispatchEvent(new Event('change')); } }
            var model = new Model(), count = 0;
            model.addEventListener('change', () => ++count);
            [model.notify(), count, document.body instanceof EventTarget,
             'onclick' in document.createElement('button'), 'onhashchange' in window].join('|')
        "#.into()], "https://example.com/");
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true|1|true|true|true"));
    }

    #[test]
    fn enter_commits_native_input_once() {
        let doc = html::parse("<input id=f>");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            var input = document.getElementById('f'), values = [];
            input.addEventListener('change', () => values.push(input.value));
            hostTestBridge.__handleKeyInput(input.__node, 'a', 'KeyA');
            hostTestBridge.__handleKeyInput(input.__node, 'Enter', 'Enter');
            hostTestBridge.__handleKeyInput(input.__node, 'Enter', 'Enter');
            values.join('|')
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("a"));
    }

    #[test]
    fn native_keyboard_checkpoints_share_the_promise_microtask_queue() {
        let doc = html::parse("<input id=f>");
        let input = find_by_id(&doc, doc.root(), "f").unwrap();
        let (session, _, outputs) = Session::new(
            doc,
            vec![r#"
            var input = document.getElementById('f'), log = [];
            input.addEventListener('keydown', e => {
                if (e.key === 'Enter') {
                    queueMicrotask(() => { input.value = ''; log.push('queued'); });
                    Promise.resolve().then(() => log.push('promise'));
                }
            });
            input.addEventListener('keypress', e => {
                if (e.key === 'Enter') log.push('press:' + input.value);
            });
            input.addEventListener('change', () => log.push('change'));
        "#
            .into()],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs.iter().all(|o| o.error.is_none()), "{outputs:?}");
        session.dispatch_key(input.0, "a", "KeyA");
        session.dispatch_key(input.0, "Enter", "Enter");
        assert_eq!(
            session.repl_eval("log.join('|')").0,
            "queued|promise|press:"
        );
    }

    #[test]
    fn prepared_navigation_binds_only_the_current_document() {
        let host = HostContext::default();
        let _guard = host.enter();
        for (url, width, secure) in [
            ("https://one.example/", 640, true),
            ("http://two.example/", 900, false),
        ] {
            host.prepare_navigation();
            set_device_metrics(width, 480, 1.5);
            set_cross_origin_isolated(secure);
            set_response_body_size(width as usize);
            let (session, _, out) = Session::new(
                html::parse("<title>Bound</title><body></body>"),
                vec!["var before = typeof window.previous; window.previous = document;".into()],
                Vec::new(),
                HashMap::new(),
                url,
                Box::new(|_| None),
                no_request(),
                no_ws(),
                noop_cookie_get(),
                noop_cookie_set(),
                None,
            );
            assert!(out.iter().all(|o| o.error.is_none()), "{out:?}");
            assert_eq!(session.repl_eval("[location.href,document.URL,document.documentElement.parentNode === document,document.body.ownerDocument === document,document.title,innerWidth,devicePixelRatio,isSecureContext,crossOriginIsolated,performance.getEntriesByType('navigation')[0].name,performance.getEntriesByType('navigation')[0].encodedBodySize,typeof __bindPage,before].join('|')").0,
            format!("{url}|{url}|true|true|Bound|{width}|1.5|{secure}|{secure}|{url}|{width}|undefined|undefined"));
        }
    }

    #[test]
    fn interval_can_cancel_itself_and_enqueue_more_work() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            var id=setInterval(function(a,b) {
                clearInterval(id);
                console.log(a+b);
                setTimeout("console.log('nested')", 0);
                queueMicrotask(() => console.log("micro"));
            }, 1, "first", " tick");
        "#
            .into()],
            "https://example.com/",
        );
        let log: Vec<_> = out.iter().flat_map(|o| o.console.clone()).collect();
        assert_eq!(log, ["first tick", "micro", "nested"]);
    }

    #[test]
    fn prepared_classics_reuse_only_source_and_run_once_in_each_realm() {
        let host = HostContext::default();
        let _guard = host.enter();
        let source = format!("/*{}*/ let n = 0; var log = [document.currentScript.id, ++n]; queueMicrotask(() => log.push(document.currentScript === null)); throw 'once';", "x".repeat(65536));
        let parsed = host_context::prepared_classic(&source).unwrap();
        for id in ["one", "two"] {
            let doc = html::parse(&format!("<script src='app.js' id='{id}'></script>"));
            let node = find_by_id(&doc, doc.root(), id).unwrap();
            let (session, _, outputs) = Session::new_with_script_nodes(
                doc,
                vec![(Some(node.0), source.clone())],
                Vec::new(),
                HashMap::new(),
                "https://example.com/",
                no_fetch(),
                no_request(),
                no_ws(),
                noop_cookie_get(),
                noop_cookie_set(),
                None,
            );
            assert_eq!(outputs[0].error.as_deref(), Some("once"));
            assert_eq!(session.repl_eval("log.join('|')").0, format!("{id}|1|true"));
        }
        assert!(std::sync::Arc::ptr_eq(
            &parsed,
            &host_context::prepared_classic(&source).unwrap()
        ));
        assert!(!std::sync::Arc::ptr_eq(
            &parsed,
            &host_context::prepared_classic(&source.replace("once", "more")).unwrap()
        ));
        let _other = HostContext::default().enter();
        assert!(!std::sync::Arc::ptr_eq(
            &parsed,
            &host_context::prepared_classic(&source).unwrap()
        ));
    }

    #[test]
    fn parser_scripts_defer_external_classics_until_data_blocks_are_visible() {
        let doc = html::parse(
            r#"<body>
            <script id=first src="first.js" defer></script>
            <script id=inline defer></script>
            <script id=second src="second.js" defer></script>
            <script id=async src="async.js" async defer></script>
            <script id=data type="application/json">42</script>
        </body>"#,
        );
        let scripts = ["first", "inline", "second", "async"]
            .into_iter()
            .map(|id| {
                let node = find_by_id(&doc, doc.root(), id).unwrap();
                (
                    Some(node.0),
                    r#"var log = log || [];
                    if (document.currentScript.id === 'inline') {
                        document.addEventListener('readystatechange', () => log.push(document.readyState));
                        document.addEventListener('DOMContentLoaded', () => log.push('loaded'));
                    }
                    var data = document.getElementById('data');
                    log.push(document.currentScript.id + ':' + (data ? data.textContent : '-'));"#
                        .into(),
                )
            })
            .collect();
        let (session, _, outputs) = Session::new_with_script_nodes(
            doc,
            scripts,
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs.iter().all(|o| o.error.is_none()), "{outputs:?}");
        assert_eq!(
            session.repl_eval("log.join('|')").0,
            "inline:-|async:-|interactive|first:42|second:42|loaded|complete"
        );
        assert_eq!(
            session.repl_eval("document.currentScript === null").0,
            "true"
        );
    }

    #[test]
    fn screen_orientation_accepts_and_removes_viewport_change_listeners() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const orientation=screen.orientation;
            const changes=[];
            function changed(e){changes.push(e.target===orientation)}
            for(const [object,event] of [[visualViewport,'resize'],[orientation,'change'],[window,'focus']]){
                object.addEventListener(event,changed);
            }
            orientation.dispatchEvent(new Event('change'));
            orientation.removeEventListener('change',changed);
            orientation.dispatchEvent(new Event('change'));
            [orientation instanceof ScreenOrientation, orientation instanceof EventTarget,
             orientation===screen.orientation, orientation.type, orientation.angle,
             changes.length, changes[0]].join()
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("true,true,true,landscape-primary,0,1,true")
        );
    }

    #[test]
    fn visual_viewport_tracks_desktop_size_and_dispatches_resize() {
        let (session, _, outputs) = Session::new(
            html::parse("<body></body>"),
            vec![r#"var vp = visualViewport, sizes = [];
                vp.addEventListener('resize', () => sizes.push(vp.width + 'x' + vp.height));"#
                .into()],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs.iter().all(|o| o.error.is_none()), "{outputs:?}");
        let metrics = session
            .repl_eval(
                "[vp instanceof VisualViewport, vp instanceof EventTarget,
              vp.width === innerWidth, vp.height === innerHeight, vp.scale,
              vp.pageLeft, vp.pageTop, vp.offsetLeft, vp.offsetTop].join('|')",
            )
            .0;
        assert_eq!(metrics, "true|true|true|true|1|0|0|0|0");
        session.set_viewport_scroll(0., 80.);
        assert_eq!(
            session.repl_eval("vp.pageTop + ':' + vp.offsetTop").0,
            "80:0"
        );
        assert_eq!(
            session
                .repl_eval("try { new VisualViewport() } catch (error) { error.name }")
                .0,
            "TypeError"
        );
        session.notify_viewport_changed(731, 429, 2.);
        session.notify_viewport_changed(731, 429, 1.);
        assert_eq!(
            session
                .repl_eval("[vp === window.visualViewport, ...sizes].join('|')")
                .0,
            "true|731x429"
        );
    }

    #[test]
    fn parser_appends_later_head_styles_after_script_insertions() {
        let doc = html::parse_xml(
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head>
                <script id="first"></script>
                <style id="later">p {color: green}</style>
                <link rel="stylesheet" id="linked"/>
                <script id="last"></script>
            </head><body/></html>"#,
        );
        let first = find_by_id(&doc, doc.root(), "first").unwrap();
        let last = find_by_id(&doc, doc.root(), "last").unwrap();
        let (session, _, outputs) = Session::new_with_script_nodes(
            doc,
            vec![
                (Some(first.0), r#"
                    var log = [document.querySelectorAll('style, link').length];
                    var style = document.createElement('style');
                    style.id = 'inserted';
                    document.getElementsByTagName('head')[0].appendChild(style);
                "#.into()),
                (Some(last.0), r#"
                    log.push(Array.from(document.querySelectorAll('style, link'), n => n.id).join(','));
                "#.into()),
            ],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs.iter().all(|o| o.error.is_none()), "{outputs:?}");
        assert_eq!(
            session.repl_eval("log.join('|')").0,
            "0|inserted,later,linked"
        );
    }

    #[test]
    fn parser_scripts_preserve_write_order_and_current_script() {
        let doc = html::parse("<body><script id=first></script><script id=last></script></body>");
        let first = find_by_id(&doc, doc.root(), "first").unwrap();
        let last = find_by_id(&doc, doc.root(), "last").unwrap();
        let (session, _, outputs) = Session::new_with_script_nodes(
            doc,
            vec![
                (
                    Some(first.0),
                    r#"
                var log = [document.currentScript.id, document.scripts.length];
                document.write('<script id=nested src="/nested.js"><\/script>');
                log.push(document.currentScript.id);
                document.write('<span id=written>text</span>');
                queueMicrotask(() => log.push(document.currentScript === null));
            "#
                    .into(),
                ),
                (
                    Some(last.0),
                    "log.push(document.currentScript.id, document.scripts.length);".into(),
                ),
            ],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            Box::new(|_| {
                Some((
            "log.push(document.currentScript.id); document.write('<b id=inside>nested</b>');".into(),
            "text/javascript".into()))
            }),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs.iter().all(|o| o.error.is_none()), "{outputs:?}");
        assert_eq!(
            session.repl_eval("log.join('|')").0,
            "first|1|nested|first|true|last|3"
        );
        assert_eq!(
            session
                .repl_eval("Array.from(document.body.children).map(e => e.id).join('|')")
                .0,
            "first|nested|inside|written|last"
        );
    }

    #[test]
    fn window_and_stylesheet_prototypes_support_feature_detection() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            var sheet = new CSSStyleSheet();
            CSSStyleSheet.prototype.replaceSync.call(sheet, ':host { display: block }');
            var host = document.createElement('div'), root = host.attachShadow({mode:'open'});
            root.adoptedStyleSheets = [sheet];
            [self.constructor === Window, self instanceof Window,
             'adoptedStyleSheets' in Document.prototype, 'replace' in CSSStyleSheet.prototype,
             root.adoptedStyleSheets[0] === sheet, sheet.cssRules.length,
             document.body.attributes instanceof NamedNodeMap,
             localStorage instanceof Storage, sessionStorage.constructor === Storage].join('|')
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|true|true|true|true|1|true|true|true")
        );
    }

    #[test]
    fn native_mouse_buttons_include_legacy_which() {
        let doc = html::parse("<button id=b>tap</button>");
        let (_, out) = run_with_dom(doc, vec![r#"
            var b = document.getElementById('b'), log = [];
            ['mousedown', 'mouseup', 'click'].forEach(type => b.addEventListener(type,
                e => log.push([e.type, e.button, e.buttons, e.which].join(':'))));
            ['mousedown', 'mouseup', 'click'].forEach(type => hostTestBridge.__dispatchSyntheticEvent(b.__node, type, {button:0}));
            log.join('|')
        "#.into()], "https://example.com/");
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("mousedown:0:1:1|mouseup:0:0:1|click:0:0:1")
        );
    }

    #[test]
    fn text_decoder_validates_labels_and_uses_the_resolved_encoding() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const rejects = label => {
                try { new TextDecoder(label); } catch (e) { return e instanceof RangeError; }
                return false;
            };
            const bad = ['unknown', '', '  ', null, 'replacement', 'iso-2022-cn',
                         '\vutf8', 'utf8\u00a0', '\x00utf8', 'utf8\u2028', 'utf 8'];
            const decoder = new TextDecoder('\t\n\r\f LaTiN1 ');
            const wide = new TextDecoder('UTF-16');
            [bad.every(rejects), new TextDecoder(undefined).encoding,
             new TextDecoder({toString: () => ' uTf8 '}).encoding, decoder.encoding,
             decoder.decode(new Uint8Array([128])), wide.encoding,
             wide.decode(new Uint8Array([255,254,65]), {stream:true}) +
             wide.decode(new Uint8Array([0]))].join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("true|utf-8|utf-8|windows-1252|€|utf-16le|A"),
            "{out:?}"
        );
    }

    #[test]
    fn utf8_views_and_split_sequences() {
        let out = env_eval(
            "https://example.test/",
            r#"
            let e=new TextEncoder(), d=new TextDecoder(), a=new Uint8Array(6);
            let counts=e.encodeInto('😀x',a.subarray(1,5));
            let read=bytes=>d.decode(new Uint8Array(bytes),{stream:true});
            [counts.read,counts.written,a[0],a[5],d.decode(new DataView(a.buffer,1,4)),
             d.decode(e.encode('\ud800a\udc00')),read([239]),read([187,191,240,159]),
             read([152,128]),read([239,187,191]).length,d.decode(),
             d.decode(new Uint8Array([226,130])),read([226,65]),d.decode()].join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("2|4|0|0|😀|�a�|||😀|1||�|�A|"),
            "{:?}",
            out.error
        );
    }

    #[test]
    fn text_encoder_decoder_utf8_correctness() {
        // encodeInto: real read/written counts, never a partial sequence. TextDecoder: U+FFFD on
        // invalid input, fatal throws, BOM stripped unless ignoreBOM, streaming carries a partial.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var r = [];
                    var te = new TextEncoder();
                    var d1 = new Uint8Array(10); var i1 = te.encodeInto("ab€", d1);
                    r.push("ei_full:" + i1.read + ":" + i1.written);
                    var d2 = new Uint8Array(2); var i2 = te.encodeInto("a€", d2);
                    r.push("ei_tight:" + i2.read + ":" + i2.written);
                    var d3 = new Uint8Array(4); var i3 = te.encodeInto("😀", d3);
                    r.push("ei_surr:" + i3.read + ":" + i3.written);
                    var d4 = new Uint8Array(3); var i4 = te.encodeInto("😀", d4);
                    r.push("ei_nofit:" + i4.read + ":" + i4.written);
                    r.push("dec:" + new TextDecoder().decode(new Uint8Array([0x68, 0xC3, 0xA9])));
                    r.push("bad:" + new TextDecoder().decode(new Uint8Array([0xFF])));
                    r.push("bom:" + new TextDecoder().decode(new Uint8Array([0xEF, 0xBB, 0xBF, 0x41])));
                    r.push("ibom:" + new TextDecoder("utf-8", { ignoreBOM: true }).decode(new Uint8Array([0xEF, 0xBB, 0xBF, 0x41])).length);
                    var threw = false;
                    try { new TextDecoder("utf-8", { fatal: true }).decode(new Uint8Array([0xFF])); } catch (e) { threw = e instanceof TypeError; }
                    r.push("fatal:" + threw);
                    var sd = new TextDecoder();
                    var p1 = sd.decode(new Uint8Array([0xC3]), { stream: true });
                    var p2 = sd.decode(new Uint8Array([0xA9]));
                    r.push("stream:" + p1.length + ":" + p2);
                    r.join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("ei_full:3:5|ei_tight:1:1|ei_surr:2:4|ei_nofit:0:0|dec:hé|bad:\u{fffd}|bom:A|ibom:2|fatal:true|stream:0:é")
        );
    }

    #[test]
    fn scoped_queries_bind_the_receiver_in_an_independent_xml_document() {
        let (doc, _) = doc_with_body("");
        let script = r#"
            const feed = new DOMParser().parseFromString(
                "<feed><entry><title>A</title><html><title>B</title></html></entry></feed>",
                "application/xml"
            );
            const entries = feed.querySelectorAll(":root > entry");
            const entry = entries[0];
            [
                entries.length,
                feed.querySelectorAll(":root").length,
                feed.querySelector(":scope > entry") === entry,
                entry.querySelector(":scope > title").textContent,
                entry.querySelectorAll(":is(:scope) > title").length,
                entry.matches(":scope"),
                entry.matches(":root"),
                document.querySelector(":root") === document.documentElement
            ].join("|")
        "#;
        let (_, out) = run_with_dom(doc, vec![script.into()], "https://example.test/");
        assert_eq!(
            out[0].value.as_deref(),
            Some("1|1|true|A|1|true|false|true"),
            "{out:?}"
        );
    }

    #[test]
    fn borrowed_document_queries_and_traversal_use_the_parsed_tree() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                const inert = document.createElement("template").content.ownerDocument;
                const parsed = new DOMParser().parseFromString(
                    "<body><main class='box'>Loading</main></body>", "text/html"
                );
                const body = inert.getElementsByTagName.call(parsed, "body")[0];
                const list = inert.getElementsByClassName.call(parsed, "box");
                const main = inert.querySelector.call(parsed, "main");
                const it = inert.createNodeIterator.call(parsed, body, NodeFilter.SHOW_ELEMENT);
                const walker = parsed.createTreeWalker(body, NodeFilter.SHOW_TEXT);
                const first = it.nextNode(), next = it.nextNode();
                const copy = main.cloneNode(true);
                body.appendChild(copy);
                [body === parsed.body, first === body, next === main, list.length,
                    walker.nextNode().data, document.querySelector("main") === null,
                    inert.querySelectorAll("main").length].join("|")
            "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None, "{out:?}");
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|true|true|2|Loading|true|0")
        );
    }

    #[test]
    fn dom_parser_text_html_returns_independent_document() {
        // Regression: the text/html path used to return the LIVE document and ignore the input
        // string. It must parse into a fresh document (content distributed to head/body) that does
        // not leak into the live tree.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var d = new DOMParser().parseFromString(
                      "<!DOCTYPE html><html><head><title>T</title></head><body><p id=x>hi</p></body></html>",
                      "text/html");
                    var r = [];
                    r.push("notlive:" + (d !== document));
                    var p = d.body.querySelector("p#x");
                    r.push("body:" + (p ? p.textContent : "null"));
                    var ti = d.querySelector("title");
                    r.push("title:" + (ti ? ti.textContent : "null"));
                    r.push("leak:" + document.body.querySelector("p#x"));
                    r.join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("notlive:true|body:hi|title:T|leak:null")
        );
    }

    #[test]
    fn dom_parser_roundtrips_namespaces_and_mixed_content() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(doc,vec![r#"
            const p = new DOMParser();
            const xml = '<r xmlns="urn:r" xmlns:x="urn:x" x:Key="a&amp;b"><Child xmlns="">a&lt;b<![CDATA[c&d]]><!--ok--></Child></r>';
            const d = p.parseFromString(xml, "application/xml");
            const root = d.documentElement;
            [root.getAttributeNS("urn:x", "Key"), root.firstChild.namespaceURI === null,
             root.firstChild.ownerDocument === d, new XMLSerializer().serializeToString(d)].join("|")
        "#.into()],"https://example.com/");
        assert_eq!(out[0].error, None);
        assert_eq!(
            out[0].value.as_deref(),
            Some(
                r#"a&b|true|true|<r xmlns="urn:r" xmlns:x="urn:x" x:Key="a&amp;b"><Child xmlns="">a&lt;b<![CDATA[c&d]]><!--ok--></Child></r>"#
            )
        );
    }

    #[test]
    fn xml_serializer_rejects_cyclic_child_lists() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const fragment = document.createDocumentFragment();
            Object.defineProperty(fragment, "childNodes", {value: [fragment]});
            try { new XMLSerializer().serializeToString(fragment) } catch(e) { e.name }
        "#,
        );
        assert_eq!(out.value.as_deref(), Some("TypeError"), "{out:?}");
    }

    #[test]
    fn dom_parser_sets_url_readystate_and_parses_xml() {
        // Covers issue #20: DOMParser docs must have the active document's URL, readyState=complete,
        // contentType, location=null; XML must produce Document (not just X tree), preserve attrs,
        // and produce parsererror root for bad XML.
        // Expanded to cover: more checkMetadata surface (charset etc), all XML types incl xhtml/svg,
        // multiple parsererror cases from WPT, doctype presence, get*NS, XMLSerializer roundtrip,
        // and exercise of the path used by responseXML.
        let (doc, _) = doc_with_body("");
        let url = "https://example.com/domparser-test";
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var results = [];
                var p = new DOMParser();
                function meta(d, expectCt) {{
                  results.push("meta-ct:" + (d.contentType === expectCt));
                  results.push("meta-cs:" + (d.characterSet === "UTF-8"));
                  results.push("meta-docuri:" + (d.documentURI === document.URL));
                  results.push("meta-base:" + (d.baseURI === document.URL));
                  results.push("meta-loc:" + (d.location === null));
                  results.push("meta-impl:" + (!!d.implementation));
                  results.push("meta-doctype-null:" + (d.doctype === null));
                }}

                // HTML path + meta
                var hd = p.parseFromString("<div id='h'>hi</div>", "text/html");
                results.push("h-url:" + (hd.URL === document.URL));
                results.push("h-readystate:" + hd.readyState);
                results.push("h-ct:" + hd.contentType);
                results.push("h-loc-null:" + (hd.location === null));
                results.push("h-el:" + (hd.querySelector ? (hd.querySelector('#h') ? "ok" : "noel") : "noqs"));
                meta(hd, "text/html");

                // XML good + attrs + lookups + NS
                var xd = p.parseFromString('<root id="r" data-x="y"><child/></root>', "text/xml");
                results.push("x-isdoc:" + (xd instanceof Document));
                results.push("x-not-xmldoc:" + (xd instanceof XMLDocument === false));
                results.push("x-url:" + (xd.URL === document.URL));
                results.push("x-readystate:" + xd.readyState);
                results.push("x-ct:" + xd.contentType);
                results.push("x-loc-null:" + (xd.location === null));
                var root = xd.documentElement;
                results.push("x-root:" + (root ? root.localName : "null"));
                results.push("x-id:" + (root ? root.getAttribute("id") : "null"));
                results.push("x-getid:" + (xd.getElementById ? (xd.getElementById("r") ? "idok" : "noid") : "no-getid"));
                results.push("x-getbytag:" + (xd.getElementsByTagName("child").length));
                results.push("x-getbyns:" + (xd.getElementsByTagNameNS ? xd.getElementsByTagNameNS(null, "child").length : -1));
                meta(xd, "text/xml");

                // other XML types (must set correct ct, still be Document not XMLDocument)
                var xh = p.parseFromString("<r xmlns='urn:x'/>", "application/xhtml+xml");
                results.push("xh-ct:" + (xh.contentType === "application/xhtml+xml"));
                results.push("xh-isdoc:" + (xh instanceof Document));
                var sv = p.parseFromString("<svg xmlns='http://www.w3.org/2000/svg'/>", "image/svg+xml");
                results.push("sv-ct:" + (sv.contentType === "image/svg+xml"));
                results.push("sv-isdoc:" + (sv instanceof Document));

                // Bad XML cases (cover several from DOMParser-parseFromString-xml-parsererror)
                function peCount(input, ct) {{ var d = p.parseFromString(input, ct || "application/xml"); var l = d.getElementsByTagName ? d.getElementsByTagName("parsererror") : []; return l.length; }}
                results.push("pe-undecl:" + (peCount('<span x:test="1">1</span>') === 1 ? "ok" : "fail"));
                results.push("pe-badstart:" + (peCount('< span>2</span>') === 1 ? "ok" : "fail"));
                results.push("pe-stagger:" + (peCount('<span><em>4</span></em>') === 1 ? "ok" : "fail"));
                results.push("pe-unclosed:" + (peCount('<span>5') === 1 ? "ok" : "fail"));
                results.push("pe-novalue:" + (peCount('<span novalue>9</span>') === 1 ? "ok" : "fail"));
                results.push("pe-unq:" + (peCount('<span data-test=testing>14</span>') === 1 ? "ok" : "fail"));
                results.push("pe-missingnsuri:" + (peCount('<span xmlns:p1 xmlns:p2="urn:x-test:test"/>17') === 1 ? "ok" : "fail"));

                // on error doc, contentType still set (WPT)
                var b2 = p.parseFromString('<span x:test="1"/>', "application/xhtml+xml");
                results.push("err-ct-preserved:" + (b2.contentType === "application/xhtml+xml"));

                // XMLSerializer roundtrip
                var xser = new XMLSerializer();
                var xd2 = p.parseFromString('<ns:foo xmlns:ns="urn:n" a="1"><b/></ns:foo>', "application/xml");
                var s1 = xser.serializeToString(xd2);
                var xd3 = p.parseFromString(s1, "application/xml");
                results.push("ser-round:" + (xd3.documentElement && xd3.documentElement.localName === "foo" && xd3.documentElement.getAttribute("a") === "1" ? "ok" : "fail"));

                // Exercise responseXML-like path (uses DOMParser internally for xml)
                results.push("resp-like:" + (p.parseFromString("<z/>", "application/xml") instanceof Document ? "ok" : "no"));

                // createDocumentFragment on result
                var fr = xd.createDocumentFragment ? xd.createDocumentFragment() : null;
                results.push("frag:" + (fr && fr.nodeType === 11 ? "ok" : "no"));

                results.join("|")
            "#.to_string()],
            url,
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        let v = out[0].value.as_deref().unwrap_or("");
        // Core assertions that must hold for the fix (issue #20)
        assert!(v.contains("h-url:true"), "html url: {}", v);
        assert!(v.contains("h-readystate:complete"), "html rs: {}", v);
        assert!(v.contains("x-isdoc:true"), "xml doc: {}", v);
        assert!(v.contains("x-url:true"), "xml url: {}", v);
        assert!(v.contains("x-readystate:complete"), "xml rs: {}", v);
        assert!(v.contains("x-id:r"), "xml attr id: {}", v);
        assert!(v.contains("x-getid:idok"), "xml getElementById: {}", v);
        assert!(
            v.contains("bad-pe:peok") || v.contains("pe-undecl:ok"),
            "parsererror: {}",
            v
        );

        // Expanded coverage
        assert!(v.contains("meta-cs:true"), "charset: {}", v);
        assert!(v.contains("xh-ct:true"), "xhtml ct: {}", v);
        assert!(v.contains("sv-ct:true"), "svg ct: {}", v);
        assert!(v.contains("pe-stagger:ok"), "staggered: {}", v);
        assert!(v.contains("pe-novalue:ok"), "novalue attr: {}", v);
        assert!(v.contains("ser-round:ok"), "xmlserializer roundtrip: {}", v);
        assert!(v.contains("frag:ok"), "createDocumentFragment: {}", v);
        assert!(v.contains("resp-like:ok"), "responseXML-like: {}", v);
    }

    #[test]
    fn indexeddb_deactivates_after_listener_microtasks_and_yields_to_timers() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const open = indexedDB.open("checkpoints");
            open.onupgradeneeded = () => open.result.createObjectStore("items");
            open.onsuccess = () => {
                const db = open.result;
                const store = db.transaction("items").objectStore("items");
                function probe(label, s) {
                    try { s.get(1); console.log(label, "active"); }
                    catch (e) { console.log(label, e.name); }
                }
                probe("creation", store);
                Promise.resolve().then(() => queueMicrotask(() => probe("nested", store)));
                let other, count = 0;
                const request = store.get(1);
                request.addEventListener("success", () => {
                    other = db.transaction("items").objectStore("items");
                    Promise.resolve().then(() => probe("promise", other));
                });
                request.addEventListener("success", () => {
                    probe("own", store);
                    probe("other", other);
                    function spin() {
                        if (++count < 4) store.get(1).onsuccess = spin;
                    }
                    spin();
                    setTimeout(() => {
                        console.log("timer", count);
                        probe("timer", store);
                    }, 0);
                });
            };
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.console,
            [
                "creation active",
                "nested active",
                "promise active",
                "own active",
                "other TransactionInactiveError",
                "timer 1",
                "timer TransactionInactiveError"
            ]
        );
    }

    #[test]
    fn indexeddb_aborted_upgrade_does_not_report_open_success() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const open = indexedDB.open("abort-upgrade");
            open.onupgradeneeded = () => {
                const tx = open.transaction;
                tx.onabort = () => console.log("aborted");
                tx.abort();
            };
            open.onsuccess = () => console.log("unexpected success");
            open.onerror = () => console.log(open.error.name, open.transaction === null);
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.console, ["aborted", "AbortError true"]);
    }

    #[test]
    fn indexeddb_upgrade_waits_for_requests_but_deactivates_before_the_next_task() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const open = indexedDB.open("upgrade-checkpoint");
            open.onupgradeneeded = () => {
                const store = open.result.createObjectStore("items");
                Promise.resolve().then(() => {
                    store.put("value", 1).onsuccess = () => console.log("written");
                });
                setTimeout(() => {
                    try { store.get(1); }
                    catch (error) { console.log(error.name); }
                }, 0);
            };
            open.onsuccess = () => console.log("opened", open.transaction === null);
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.console,
            ["TransactionInactiveError", "written", "opened true"]
        );
    }

    #[test]
    fn indexeddb_ranges_and_key_ordering() {
        let out = env_eval(
            "https://example.com/",
            r#"
            var r = IDBKeyRange.bound([1], [2], true, false), log = [
                r.includes([1]), r.includes([1,0]), r.includes([2]),
                indexedDB.cmp(new Date(1), "a"), indexedDB.cmp([2], [1,3])
            ];
            var cycle = []; cycle.push(cycle);
            for (var bad of [cycle, NaN, null, new Date(NaN)]) {
                try { indexedDB.cmp(bad, 0); } catch(e) { log.push(e.name); }
            }
            log.join("|")
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("false|true|true|-1|1|DataError|DataError|DataError|DataError"),
            "{out:?}"
        );
    }

    #[test]
    fn indexeddb_binary_key_order() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const bytes = new Uint8Array([99, 1, 255, 88]);
            const view = new DataView(bytes.buffer, 1, 2);
            const keys = ["z", new ArrayBuffer(0), new Uint8Array([1]), view,
                          new Uint8Array([2]), []];
            for (let i = 0; i < keys.length; ++i) {
                for (let j = 0; j < keys.length; ++j) {
                    if (indexedDB.cmp(keys[i], keys[j]) !== Math.sign(i - j))
                        throw new Error("wrong order at " + i + "," + j);
                }
            }
            indexedDB.cmp([view], [new Uint8Array([1, 255]).buffer])
            "#,
        );
        assert_eq!(out.value.as_deref(), Some("0"), "{out:?}");
    }

    #[test]
    fn indexeddb_binary_range_snapshots_view_bytes() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const bytes = new Uint8Array([9, 1, 2, 9]);
            const range = IDBKeyRange.bound(bytes.subarray(1, 3), new Uint8Array([3]), false, true);
            bytes.fill(0);
            const lower = new Uint8Array(range.lower);
            const log = [range.lower instanceof ArrayBuffer, lower.join(",")];
            lower.fill(9);
            log.push(range.includes(new Uint8Array([1, 2])), range.includes(new Uint8Array([3])));
            log.join("|")
            "#,
        );
        assert_eq!(out.value.as_deref(), Some("true|1,2|true|false"), "{out:?}");
    }

    #[test]
    fn indexeddb_binary_rejects_invalid_buffers() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const buf = new ArrayBuffer(4);
            const invalid = [buf, new Uint8Array(buf), new DataView(buf), {byteLength: 4}];
            structuredClone(buf, {transfer: [buf]});
            if (typeof SharedArrayBuffer === "function") {
                const shared = new SharedArrayBuffer(4);
                invalid.push(shared, new Uint8Array(shared), new DataView(shared));
            }
            invalid.every(key => {
                try { indexedDB.cmp(key, 0); } catch (e) { return e.name === "DataError"; }
                return false;
            })
            "#,
        );
        assert_eq!(out.value.as_deref(), Some("true"), "{out:?}");
    }

    #[test]
    fn indexeddb_binary_snapshots_queued_keys() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const req = indexedDB.open("binary");
            req.onupgradeneeded = () => {
                const store = req.result.createObjectStore("items");
                const bytes = new Uint8Array([9, 1, 2, 9]);
                const add = store.add("first", new DataView(bytes.buffer, 1, 2));
                const get = store.get(bytes.subarray(1, 3));
                bytes.fill(0);
                add.onsuccess = () => console.log(add.result instanceof ArrayBuffer);
                get.onsuccess = () => console.log(get.result);
                const all = store.getAllKeys();
                all.onsuccess = () => console.log(new Uint8Array(all.result[0]).join(","));
                const duplicate = store.add("second", new Uint8Array([1, 2]).buffer);
                duplicate.onerror = () => console.log(duplicate.error.name);
            };
            "#,
        );
        assert_eq!(
            out.console,
            ["true", "first", "1,2", "ConstraintError"],
            "{out:?}"
        );
    }

    #[test]
    fn indexeddb_binary_index_cursor_keeps_its_position() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const req = indexedDB.open("binary-index");
            req.onupgradeneeded = () => {
                const store = req.result.createObjectStore("items", {keyPath: "id"});
                const index = store.createIndex("byTag", "tag");
                for (const n of [2, 1]) {
                    store.add({id: [new Uint8Array([n])], tag: new Uint8Array([3])});
                }
                const read = index.openKeyCursor(IDBKeyRange.only(new Uint8Array([3])));
                read.onsuccess = () => {
                    const cursor = read.result;
                    if (!cursor) return;
                    const pk = cursor.primaryKey[0];
                    console.log([cursor.key instanceof ArrayBuffer, pk instanceof ArrayBuffer,
                                 new Uint8Array(pk)[0]].join(","));
                    new Uint8Array(cursor.key).fill(255);
                    new Uint8Array(pk).fill(255);
                    cursor.continue();
                };
            };
            "#,
        );
        assert_eq!(out.console, ["true,true,1", "true,true,2"], "{out:?}");
    }

    #[test]
    fn indexeddb_binary_cursor_update_result_is_independent_of_position() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const req = indexedDB.open("binary-update");
            req.onupgradeneeded = () => {
                const store = req.result.createObjectStore("items", {keyPath: "id"});
                const index = store.createIndex("byTag", "tag");
                for (const n of [1, 2]) {
                    store.add({id: [new Uint8Array([n])], tag: new Uint8Array([3])});
                }
                const read = index.openCursor();
                read.onsuccess = () => {
                    const cursor = read.result;
                    if (!cursor) return;
                    const id = new Uint8Array(cursor.primaryKey[0])[0];
                    console.log("visited " + id);
                    if (id !== 1) return;
                    const update = cursor.update(cursor.value);
                    update.onsuccess = () => {
                        const key = new Uint8Array(update.result[0]);
                        console.log("updated " + key[0]);
                        key.fill(255);
                        cursor.continue();
                    };
                };
            };
            "#,
        );
        assert_eq!(
            out.console,
            ["visited 1", "updated 1", "visited 2"],
            "{out:?}"
        );
    }

    #[test]
    fn indexeddb_reverse_index_cursor_and_request_errors() {
        let out = env_eval(
            "https://example.com/",
            r#"
            var req = indexedDB.open("queue");
            req.addEventListener("upgradeneeded", function() {
                var s = req.result.createObjectStore("items", {keyPath:"info.id",autoIncrement:true});
                s.createIndex("labels","labels",{multiEntry:true});
                var row = {labels:["a","b"]};
                s.add(row); row.labels.length = 0;
                s.add({labels:["b"]});
            });
            req.onsuccess = function() {
                var tx = req.result.transaction("items","readwrite"), s = tx.objectStore("items");
                var cursor = s.index("labels").openKeyCursor(IDBKeyRange.only("b"),"prev");
                cursor.onsuccess = function(){
                    var c = cursor.result;
                    if(c){ console.log("key " + c.primaryKey); c.continue(); return; }
                    var duplicate = s.add({info:{id:1}});
                    duplicate.onerror = function(){console.log(duplicate.error.name);};
                    s.count().onsuccess = function(){console.log("unexpected");};
                };
                tx.onabort = function(){console.log("aborted");};
            };
        "#,
        );
        assert_eq!(
            out.console,
            ["key 2", "key 1", "ConstraintError", "aborted"],
            "{out:?}"
        );
    }

    #[test]
    fn indexeddb_name_lists_are_sorted_live_and_searchable() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(doc, vec![r#"
            var request = indexedDB.open("lists", 1);
            request.onupgradeneeded = function () {
                var db = request.result, stores = db.objectStoreNames;
                var tx = request.transaction.objectStoreNames;
                db.createObjectStore("z");
                var store = db.createObjectStore("a"), indexes = store.indexNames;
                store.createIndex("name", "name");
                console.log([stores instanceof DOMStringList,stores.contains("a"),stores.contains("A"),
                    stores.item(0),stores[1],stores.item(2) === null,Array.from(tx).join(),
                    indexes.contains("name")].join("|"));
                store.deleteIndex("name");
                db.deleteObjectStore("z");
                console.log([stores.length,tx.contains("z"),indexes.length].join("|"));
            };
            request.onsuccess = function () {
                var db = request.result;
                console.log(db.transaction(db.objectStoreNames).objectStoreNames.item(0));
            };
        "#.into()], "https://example.com/");
        let log = out[0].console.join(";");
        assert!(
            log.contains("true|true|false|a|z|true|a,z|true;1|false|0;a"),
            "{log}"
        );
    }

    #[test]
    fn indexeddb_open_store_index_cursor_roundtrip() {
        // Exercises the in-memory IndexedDB end to end: open + onupgradeneeded creates a keyPath
        // store and an index, adds rows; then a readwrite txn puts a row, and a readonly txn reads
        // back via get/count/index.getAll/cursor. Callbacks log to console (captured during drain).
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var L = function (s) { console.log(s); };
                    var req = indexedDB.open("testdb", 1);
                    req.onupgradeneeded = function (e) {
                      var s = req.result.createObjectStore("people", { keyPath: "id" });
                      s.createIndex("byAge", "age");
                      s.add({ id: 1, name: "Ann", age: 30 });
                      s.add({ id: 2, name: "Bob", age: 25 });
                      s.add({ id: 3, name: "Cy", age: 30 });
                      L("upgrade:" + e.oldVersion + "->" + e.newVersion);
                    };
                    req.onsuccess = function () {
                      var db = req.result;
                      var w = db.transaction("people", "readwrite");
                      w.objectStore("people").put({ id: 4, name: "Di", age: 25 });
                      w.oncomplete = function () {
                        var s = db.transaction("people", "readonly").objectStore("people");
                        s.get(2).onsuccess = function (ev) { L("get2:" + ev.target.result.name); };
                        s.count().onsuccess = function (ev) { L("count:" + ev.target.result); };
                        s.index("byAge").getAll(25).onsuccess = function (ev) {
                          L("age25:" + ev.target.result.map(function (r) { return r.name; }).sort().join(","));
                        };
                        var names = [];
                        s.openCursor().onsuccess = function (ev) {
                          var c = ev.target.result;
                          if (c) { names.push(c.value.name); c.continue(); } else { L("cursor:" + names.join(",")); }
                        };
                      };
                    };
                    "ok""#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].console,
            vec![
                "upgrade:0->1".to_string(),
                "get2:Bob".to_string(),
                "count:4".to_string(),
                "age25:Bob,Di".to_string(),
                "cursor:Ann,Bob,Cy,Di".to_string(),
            ]
        );
    }

    #[test]
    fn native_base64_binary_and_forgiving_padding() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            console.log(btoa(atob(" /w\nA ")) + ":" + atob("YQ"));
            for (const bad of ["Y", "YQ=", "YQ!=", "=YQ="]) {
                try { atob(bad); } catch (e) { console.log(e.name); }
            }
            try { btoa("€"); } catch (e) { console.log(e.name); }
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(
            out[0].console,
            [
                "/wA=:a",
                "InvalidCharacterError",
                "InvalidCharacterError",
                "InvalidCharacterError",
                "InvalidCharacterError",
                "InvalidCharacterError"
            ]
        );
    }

    #[test]
    fn web_crypto_buffers_and_opaque_keys() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            var s = crypto.subtle, data = new Uint8Array([0,97,98,99,0]);
            var alg = {name:"HMAC",hash:"SHA-256"};
            function rejected(e) { console.log(e.name); }
            s.digest("SHA-256",new DataView(data.buffer,1,3)).then(function(h) {
                console.log(new Uint8Array(h)[0]);
            });
            s.importKey("raw",data.subarray(1,4),alg,false,["sign"]).then(function(k) {
                k.usages.push("verify");
                k.extractable = true;
                console.log(k instanceof CryptoKey && k.__bytes === undefined);
                s.exportKey("raw",k).catch(rejected);
                s.verify("HMAC",k,data,data).catch(rejected);
            });
            s.generateKey(alg,true,["sign","verify"]).then(function(k) {
                return s.sign("HMAC",k,data.buffer).then(function(sig) {
                    s.verify("HMAC",k,sig,data).then(function(ok){console.log("valid "+ok);});
                    new Uint8Array(sig)[0] ^= 1;
                    s.verify("HMAC",k,sig,data).then(function(ok){console.log("changed "+ok);});
                });
            });
            s.importKey("raw",data.subarray(1,4),alg,true,["sign"]).then(function(k) {
                return s.exportKey("raw",k);
            }).then(function(raw){ console.log(new Uint8Array(raw).join(",")); });
        "#
            .into()],
            "https://example.com/",
        );
        let mut log = out[0].console.clone();
        log.sort();
        assert_eq!(
            log,
            [
                "186",
                "97,98,99",
                "InvalidAccessError",
                "InvalidAccessError",
                "changed false",
                "true",
                "valid true"
            ],
            "{out:?}"
        );
    }

    #[test]
    fn web_crypto_subtle_digest_and_hmac_known_vectors() {
        // Published test vectors for SHA-1/256/384/512 of "abc" and HMAC-SHA256(key="key", message=…).
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var L = function (s) { console.log(s); };
                    var hex = function (buf) { return Array.prototype.map.call(new Uint8Array(buf), function (b) { return (b + 0x100).toString(16).slice(1); }).join(""); };
                    var enc = new TextEncoder();
                    crypto.subtle.digest("SHA-256", enc.encode("abc")).then(function (h) { L("sha256:" + hex(h)); });
                    crypto.subtle.digest("SHA-1", enc.encode("abc")).then(function (h) { L("sha1:" + hex(h)); });
                    crypto.subtle.digest("SHA-512", enc.encode("abc")).then(function (h) { L("sha512:" + hex(h)); });
                    crypto.subtle.digest("SHA-384", enc.encode("abc")).then(function (h) { L("sha384:" + hex(h)); });
                    crypto.subtle.importKey("raw", enc.encode("key"), { name: "HMAC", hash: "SHA-256" }, false, ["sign", "verify"]).then(function (k) {
                      return crypto.subtle.sign("HMAC", k, enc.encode("The quick brown fox jumps over the lazy dog")).then(function (sig) { L("hmac:" + hex(sig)); });
                    });
                    "ok""#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].console,
            vec![
                "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_string(),
                "sha1:a9993e364706816aba3e25717850c26c9cd0d89d".to_string(),
                "sha512:ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f".to_string(),
                "sha384:cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7".to_string(),
                "hmac:f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8".to_string(),
            ]
        );
    }

    #[test]
    fn web_crypto_aes_ctr_vector_and_cbc_roundtrip() {
        // AES-CTR against NIST SP800-38A F.5.1 (AES-128): validates the cipher core + counter mode.
        // AES-CBC: encrypt-then-decrypt must round-trip back to the plaintext (validates dec path).
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var L = function (s) { console.log(s); };
                    var hex = function (buf) { return Array.prototype.map.call(new Uint8Array(buf), function (b) { return (b + 0x100).toString(16).slice(1); }).join(""); };
                    var fromHex = function (h) { var a = new Uint8Array(h.length / 2); for (var i = 0; i < a.length; i++) { a[i] = parseInt(h.substr(i * 2, 2), 16); } return a; };
                    var key = fromHex("2b7e151628aed2a6abf7158809cf4f3c");
                    var ctr = fromHex("f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff");
                    var pt = fromHex("6bc1bee22e409f96e93d7e117393172a");
                    crypto.subtle.importKey("raw", key, { name: "AES-CTR" }, false, ["encrypt", "decrypt"]).then(function (k) {
                      return crypto.subtle.encrypt({ name: "AES-CTR", counter: ctr, length: 128 }, k, pt).then(function (ct) { L("ctr:" + hex(ct)); });
                    });
                    crypto.subtle.importKey("raw", key, { name: "AES-CBC" }, false, ["encrypt", "decrypt"]).then(function (k) {
                      var msg = new TextEncoder().encode("hello AES-CBC world!");
                      var iv = fromHex("000102030405060708090a0b0c0d0e0f");
                      return crypto.subtle.encrypt({ name: "AES-CBC", iv: iv }, k, msg).then(function (ct) {
                        return crypto.subtle.decrypt({ name: "AES-CBC", iv: iv }, k, ct).then(function (back) { L("cbc:" + new TextDecoder().decode(back)); });
                      });
                    });
                    "ok""#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].console,
            vec![
                "ctr:874d6191b620e3261bef6864990db6ce".to_string(),
                "cbc:hello AES-CBC world!".to_string(),
            ]
        );
    }

    #[test]
    fn stubbed_apis_no_longer_throw() {
        // Previously-missing APIs surfaced by the WPT sweep now respond instead of throwing
        // "X is not a function": Node.getRootNode/isSameNode/moveBefore, element scroll/visibility/
        // popover, document.execCommand/getAnimations/startViewTransition, Selection.setBaseAndExtent,
        // and SubtleCrypto.supports.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var r = [];
                    var div = document.createElement("div"); document.body.appendChild(div);
                    r.push("root:" + (div.getRootNode() === document));
                    r.push("same:" + div.isSameNode(div) + ":" + div.isSameNode(document.body));
                    var a = document.createElement("span"), b = document.createElement("span");
                    div.appendChild(b); div.moveBefore(a, b);
                    r.push("move:" + (div.firstChild === a));
                    div.scrollTo(0, 0); div.scroll(); div.scrollBy(1, 1);
                    r.push("vis:" + div.checkVisibility());
                    div.setAttribute("popover", "auto"); div.showPopover(); div.hidePopover();
                    r.push("toggle:" + div.togglePopover());
                    r.push("exec:" + document.execCommand("bold"));
                    r.push("anims:" + document.getAnimations().length);
                    r.push("svt:" + (typeof document.startViewTransition(function () {}).finished.then));
                    r.push("sup256:" + crypto.subtle.supports("digest", "SHA-256"));
                    r.push("supMd5:" + crypto.subtle.supports("digest", "MD5"));
                    r.push("supAes:" + SubtleCrypto.supports("encrypt", "AES-CBC"));
                    var t = document.createTextNode("hello"); div.appendChild(t);
                    var sel = getSelection(); sel.setBaseAndExtent(t, 0, t, 3);
                    r.push("sel:" + sel.toString());
                    r.join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("root:true|same:true:false|move:true|vis:true|toggle:true|exec:false|anims:0|svt:function|sup256:true|supMd5:false|supAes:true|sel:hel")
        );
    }

    #[test]
    fn check_visibility_uses_boxes_and_optional_style_checks() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                var box = document.createElement("div"), child = document.createElement("div");
                box.appendChild(child);
                var r = [child.checkVisibility()];
                document.body.appendChild(box);
                child.style.cssText = "width:0;height:0";
                r.push(child.checkVisibility());
                box.style.display = "none";
                r.push(child.checkVisibility());
                box.style.cssText = "opacity:0";
                r.push(child.checkVisibility(), child.checkVisibility({checkOpacity:true}),
                       child.checkVisibility({opacityProperty:true}));
                box.style.cssText = "visibility:hidden";
                r.push(child.checkVisibility(), child.checkVisibility({visibilityProperty:true}),
                       child.checkVisibility({checkVisibilityCSS:true}));
                child.style.visibility = "visible";
                r.push(child.checkVisibility({visibilityProperty:true}));
                box.style.cssText = "content-visibility:hidden";
                r.push(box.checkVisibility(), child.checkVisibility());
                r.map(Number).join("");
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("010100100110"));
    }

    #[test]
    fn document_named_properties_track_only_relevant_mutations() {
        // Named properties are recomputed only when a change touches an iframe, embed, form, img or
        // object element. Unrelated inserts, removals and id changes must leave them intact, and
        // relevant ones (nested, renamed, removed, via a fragment) must still update them.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var r = [];
                    var f = document.createElement("form"); f.setAttribute("name", "pay");
                    document.body.appendChild(f);
                    r.push("form:" + (document.pay === f));
                    var d = document.createElement("div"); document.body.appendChild(d);
                    r.push("keep:" + (document.pay === f));
                    var box = document.createElement("div"), img = document.createElement("img");
                    img.setAttribute("id", "logo"); box.appendChild(img); document.body.appendChild(box);
                    r.push("nested:" + (document.logo === img));
                    img.setAttribute("id", "mark");
                    r.push("rename:" + (document.logo === undefined) + ":" + (document.mark === img));
                    d.setAttribute("id", "plain");
                    r.push("plain:" + (document.plain === undefined));
                    document.body.removeChild(d);
                    r.push("still:" + (document.pay === f) + ":" + (document.mark === img));
                    box.remove();
                    r.push("removed:" + (document.mark === undefined));
                    document.body.removeChild(f);
                    r.push("gone:" + (document.pay === undefined));
                    var frag = document.createDocumentFragment(), o = document.createElement("object");
                    o.setAttribute("name", "obj"); frag.appendChild(o); document.body.appendChild(frag);
                    r.push("frag:" + (document.obj === o));
                    var old = document.body.appendChild(document.createElement("span"));
                    var e = document.createElement("embed"); e.setAttribute("name", "swap");
                    document.body.replaceChild(e, old);
                    r.push("replace:" + (document.swap === e));
                    r.join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("form:true|keep:true|nested:true|rename:true:true|plain:true|still:true:true|removed:true|gone:true|frag:true|replace:true")
        );
    }

    #[test]
    fn replacing_children_drops_the_named_properties_they_gave() {
        // The old children leave without an insertion of their own, so the replacement alone (a
        // plain span, or nothing at all) must not decide whether document's names are read again.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var r = [];
                    var container = document.body.appendChild(document.createElement("div"));
                    var f = document.createElement("form"); f.setAttribute("name", "pay");
                    function put() { container.replaceChildren(f); return document.pay === f; }
                    r.push("form:" + put());
                    container.replaceChildren(document.createElement("span"));
                    r.push("span:" + (document.pay === undefined));
                    r.push("back:" + put());
                    container.replaceChildren();
                    r.push("empty:" + (document.pay === undefined));
                    put(); f.replaceWith(document.createElement("span"));
                    r.push("with:" + (document.pay === undefined));
                    put(); f.replaceWith();
                    r.push("without:" + (document.pay === undefined));
                    r.join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("form:true|span:true|back:true|empty:true|with:true|without:true")
        );
    }

    #[test]
    fn document_named_properties_see_every_kind_of_change() {
        // Markup, text and property setters write to the arena directly. The next insertion reads
        // the names again after each of them, and only after those that concern a named element.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var r = [];
                    var box = document.body.appendChild(document.createElement("div"));
                    function next() { document.body.appendChild(document.createElement("b")); }
                    function step(label, change, want) {
                      change(); next();
                      var got = document.pay ? document.pay.tagName : "none";
                      r.push(label + ":" + (got === want ? "ok" : got));
                    }
                    function markup() { box.innerHTML = "<p><img name=pay></p>"; }
                    var kept;
                    step("innerHTML", markup, "IMG");
                    step("textContent", function () { box.textContent = "t"; }, "none");
                    step("adjacent", function () { box.insertAdjacentHTML("beforeend", "<form id=pay></form>"); }, "FORM");
                    step("innerText", function () { box.innerText = "t"; }, "none");
                    step("again", markup, "IMG");
                    step("outerText", function () { box.firstChild.firstChild.outerText = "t"; }, "none");
                    step("setHTMLUnsafe", function () { box.setHTMLUnsafe("<object name=pay></object>"); }, "OBJECT");
                    step("id", function () { box.innerHTML = "<form></form>"; box.firstChild.id = "pay"; }, "FORM");
                    step("other id", function () { box.firstChild.id = "else"; }, "none");
                    step("name", function () { box.firstChild.setAttributeNS(null, "name", "pay"); }, "FORM");
                    step("no name", function () { box.firstChild.removeAttributeNS(null, "name"); }, "none");
                    step("iframe id", function () { box.innerHTML = "<iframe id=pay></iframe>"; }, "none");
                    step("adopted", function () { markup(); next(); kept = document.adoptNode(box.firstChild); }, "none");
                    step("fragment", function () { var f = document.createDocumentFragment(); f.appendChild(kept); box.appendChild(f); }, "IMG");
                    step("range", function () { var g = document.createRange(); g.selectNodeContents(box); g.deleteContents(); }, "none");

                    var before = hostTestBridge.__documentNamesVersion();
                    for (var i = 0; i < 50; i++) {
                      var row = document.createElement("div"); row.id = "row" + i;
                      row.innerHTML = "<img src=a.png><form></form><a name=pay>x</a>";
                      box.appendChild(row);
                    }
                    box.replaceChildren();
                    r.push("unnamed rows scan nothing:" + (hostTestBridge.__documentNamesVersion() === before));
                    r.join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("innerHTML:ok|textContent:ok|adjacent:ok|innerText:ok|again:ok|outerText:ok|setHTMLUnsafe:ok|id:ok|other id:ok|name:ok|no name:ok|iframe id:ok|adopted:ok|fragment:ok|range:ok|unnamed rows scan nothing:true")
        );
    }

    #[test]
    fn form_parentnode_media_storage_stubs() {
        // sweep4 batch: ParentNode insertion (prepend/append), <input> stepUp/stepDown/select/
        // setSelectionRange, <video> play/addTextTrack, and StorageEvent.initStorageEvent.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var r = [];
                    var p = document.createElement("div"); document.body.appendChild(p);
                    var a = document.createElement("span"); a.textContent = "A";
                    var b = document.createElement("span"); b.textContent = "B";
                    p.append(a); p.prepend(b);
                    r.push("pre:" + p.firstChild.textContent + ":" + p.lastChild.textContent);
                    var inp = document.createElement("input"); inp.type = "number";
                    inp.setAttribute("value", "5"); inp.setAttribute("step", "2"); inp.value = "5";
                    inp.stepUp(); r.push("up:" + inp.value);
                    inp.stepDown(3); r.push("down:" + inp.value);
                    inp.type = "text"; inp.value = "hello"; inp.select(); r.push("sel:" + inp.selectionStart + ":" + inp.selectionEnd);
                    inp.setSelectionRange(1, 3); r.push("ssr:" + inp.selectionStart + ":" + inp.selectionEnd);
                    var v = document.createElement("video");
                    r.push("play:" + (typeof v.play().then) + ":" + v.addTextTrack("subtitles").kind);
                    var se = new StorageEvent("storage");
                    se.initStorageEvent("storage", false, false, "k", "o", "n", "http://x/", null);
                    r.push("se:" + se.key + ":" + se.oldValue + ":" + se.newValue);
                    r.join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("pre:B:A|up:7|down:1|sel:0:5|ssr:1:3|play:function:subtitles|se:k:o:n")
        );
    }

    #[test]
    fn range_extract_and_delete_contents() {
        // Range.extractContents moves the selected content into a fragment (trimming char-data
        // boundaries); deleteContents leaves the same tree state without returning it.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var r = [];
                    var p = document.createElement("p"); p.textContent = "hello world"; document.body.appendChild(p);
                    var rng = document.createRange(); rng.setStart(p.firstChild, 3); rng.setEnd(p.firstChild, 8);
                    var frag = rng.extractContents();
                    r.push("ex:" + frag.textContent + ":" + p.textContent);
                    var div = document.createElement("div"); div.innerHTML = "<b>aa</b><i>bb</i><u>cc</u>"; document.body.appendChild(div);
                    var rng2 = document.createRange(); rng2.setStartBefore(div.children[1]); rng2.setEndAfter(div.children[1]);
                    rng2.deleteContents();
                    r.push("del:" + div.innerHTML);
                    var div2 = document.createElement("div"); div2.innerHTML = "<span>x</span><span>y</span>"; document.body.appendChild(div2);
                    var rng3 = document.createRange(); rng3.selectNode(div2.children[0]);
                    var frag3 = rng3.extractContents();
                    r.push("ext2:" + frag3.childNodes.length + ":" + div2.innerHTML);
                    r.join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("ex:lo wo:helrld|del:<b>aa</b><u>cc</u>|ext2:1:<span>y</span>")
        );
    }

    #[test]
    fn selection_caret_api() {
        // Selection.collapse/extend/selectAllChildren/collapseToStart over the Range model — the
        // editing tests lean heavily on these (collapse alone was ~531 "is not a function" hits).
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var r = [];
                    var p = document.createElement("p"); p.textContent = "hello world"; document.body.appendChild(p);
                    var t = p.firstChild, sel = getSelection();
                    sel.collapse(t, 3); r.push("c:" + sel.anchorOffset + ":" + sel.type);
                    sel.extend(t, 8); r.push("e:" + sel.toString());
                    sel.selectAllChildren(p); r.push("a:" + sel.type + ":" + (sel.anchorNode === p));
                    sel.collapseToStart(); r.push("s:" + sel.type);
                    sel.setBaseAndExtent(t, 8, t, 2);
                    r.push("b:" + sel.anchorOffset + ":" + sel.focusOffset + ":" + sel.toString());
                    var detached = document.createTextNode("away");
                    sel.removeAllRanges(); sel.setBaseAndExtent(detached, 0, detached, 1);
                    r.push("d:" + sel.rangeCount);
                    try { sel.setBaseAndExtent(t, 0, t, 99); } catch (e) { r.push("x:" + e.name); }
                    r.join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("c:3:Caret|e:lo wo|a:Range:true|s:Caret|b:8:2:llo wo|d:0|x:IndexSizeError")
        );
    }

    #[test]
    fn more_stubbed_apis_respond() {
        // Tail of the "is not a function" sweep: TextEvent.initTextEvent, Element.attachInternals
        // (minimal ElementInternals), and Animation.commitStyles.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var r = [];
                    var te = new TextEvent("t"); te.initTextEvent("textInput", true, false, window, "hi");
                    r.push("te:" + te.type + ":" + te.data);
                    class XY { static formAssociated = true; } customElements.define("x-y", XY);
                    var ai = document.createElement("x-y").attachInternals();
                    ai.setFormValue("v"); r.push("ai:" + ai.checkValidity() + ":" + (typeof ai.states.add));
                    var an = document.body.animate({ opacity: [0, 1] }, 1); an.commitStyles(); an.persist();
                    r.push("an:ok");
                    r.join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("te:textInput:hi|ai:true:function|an:ok")
        );
    }

    #[test]
    fn legacy_event_init_and_document_node_methods() {
        // Second "is not a function" batch: legacy Event init* methods set their members, and the
        // document (not an element) answers getRootNode/isSameNode.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var r = [];
                    var me = new MouseEvent("x");
                    me.initMouseEvent("click", true, true, window, 1, 10, 20, 30, 40, false, false, true, false, 0, null);
                    r.push("me:" + me.type + ":" + me.clientX + ":" + me.clientY + ":" + me.shiftKey + ":" + me.bubbles);
                    var ue = new UIEvent("y"); ue.initUIEvent("custom", true, false, window, 5);
                    r.push("ue:" + ue.type + ":" + ue.detail);
                    var ke = new KeyboardEvent("z"); ke.initKeyboardEvent("keydown", true, true, window, "Enter", 0, true, false, false, false);
                    r.push("ke:" + ke.type + ":" + ke.key + ":" + ke.ctrlKey);
                    r.push("doc:" + (document.getRootNode() === document) + ":" + document.isSameNode(document));
                    var detached = document.implementation.createHTMLDocument("");
                    var attr = document.createAttribute("data-value");
                    r.push("identity:" + detached.isSameNode(detached) + ":" + detached.isSameNode(document) + ":" + attr.isSameNode(attr) + ":" + attr.isSameNode(document.createAttribute("data-value")));
                    r.join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("me:click:30:40:true:true|ue:custom:5|ke:keydown:Enter:true|doc:true:true|identity:true:false:true:false")
        );
    }

    // --- createElement / createElementNS / createAttribute / namespaces ------------------

    #[test]
    fn create_element_lowercases_and_uppercases_tagname() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var e = document.createElement("DiV");
                    [e.localName, e.tagName, e.nodeName, e.prefix, e.namespaceURI].join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("div|DIV|DIV||http://www.w3.org/1999/xhtml")
        );
    }

    #[test]
    fn create_element_invalid_name_throws_invalid_character_error() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var name="", code=null, isDom=false;
                    try { document.createElement("1foo"); }
                    catch (e) { name=e.name; code=e.code; isDom=(e instanceof DOMException); }
                    [name, code, isDom].join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("InvalidCharacterError|5|true")
        );
    }

    // --- HTML IDL attribute reflection ---------------------------------------------------------

    #[test]
    fn draggable_reflects_boolean_and_live_auto_state() {
        let (doc, _) = doc_with_body("");
        let (_,out) = run_with_dom(doc,vec![r#"
            const a = document.createElement('a'), img = document.createElement('img');
            const values = [Object.hasOwn(HTMLElement.prototype,'draggable'), a.draggable, img.draggable];
            if (document.createElement('image').draggable !== false || 'draggable' in document.createElementNS('http://www.w3.org/2000/svg', 'image')) throw Error('wrong image prototype');
            a.setAttribute('href','');
            values.push(a.draggable);
            a.setAttribute('draggable','FaLsE');
            values.push(a.draggable);
            a.removeAttribute('draggable');
            values.push(a.draggable);
            a.removeAttribute('href');
            values.push(a.draggable);
            img.draggable = 0;
            values.push(img.getAttribute('draggable'));
            img.setAttribute('draggable','invalid');
            values.push(img.draggable);
            a.draggable = 'false';
            values.push(a.getAttribute('draggable'));
            values.join('|')
        "#.into()],"https://example.com/");
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|false|true|true|false|true|false|false|true|true")
        );
    }

    #[test]
    fn hidden_reflection_supports_until_found_and_custom_accessors() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const el = document.createElement("div");
            const descriptor = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "hidden");
            const results = [el.hasOwnProperty("hidden"), el.hidden];
            el.setAttribute("hidden", "UNTIL-FOUND");
            results.push(el.hidden);
            el.hidden = "false";
            results.push(el.hidden, el.getAttribute("hidden") === "");
            el.hidden = "";
            results.push(el.hasAttribute("hidden"));
            class Box extends HTMLElement {
                static get observedAttributes() { return ["hidden"]; }
                attributeChangedCallback(name, old, value) { results.push("attr=" + value); }
                set hidden(value) { results.push("custom=" + value); }
            }
            customElements.define("x-box", Box);
            const box = document.createElement("x-box");
            box.hidden = true;
            results.push(box.hasAttribute("hidden"));
            descriptor.set.call(box, "Until-Found");
            descriptor.set.call(box, false);
            results.join("|")
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("false|false|until-found|true|true|false|custom=true|false|attr=until-found|attr=null"));
    }

    #[test]
    fn reflected_numeric_constraints_and_nullable_keywords() {
        let out = env_eval(
            "https://example.test/",
            r#"
            let input=document.createElement("input"), area=document.createElement("textarea");
            let video=document.createElement("video"), progress=document.createElement("progress");
            let result=[input.size, area.rows, video.crossOrigin===null];
            input.size=4294967301;
            area.rows=0;
            video.crossOrigin="USE-CREDENTIALS";
            result.push(input.size,area.getAttribute("rows"),video.crossOrigin);
            video.crossOrigin=null;
            result.push(video.hasAttribute("crossorigin"));
            progress.setAttribute("max"," +.25e2trailing");
            progress.max=-5;
            result.push(progress.max);
            progress.setAttribute("max","1e999");
            result.push(progress.max);
            try {input.size=0;}catch(e){result.push(e.name,input.size);}
            result.join("|")
        "#,
        );
        assert_eq!(out.error, None);
        assert_eq!(
            out.value.as_deref(),
            Some("20|2|true|5|2|use-credentials|false|25|1|IndexSizeError|5")
        );
    }

    #[test]
    fn reflected_accessors_are_shared_but_state_is_per_element() {
        let out = env_eval(
            "https://example.test/",
            r#"
            let a=document.createElement("link"),b=document.createElement("link");
            let descriptor=el=>Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el),"href");
            a.nonce="secret";
            b.setAttribute("nonce","attribute");
            descriptor(a).set.call(b,"/styles.css");
            [descriptor(a).get===descriptor(b).get,a.href,b.href,a.nonce,b.nonce,a.hasAttribute("nonce")].join("|")
        "#,
        );
        assert_eq!(out.error, None);
        assert_eq!(
            out.value.as_deref(),
            Some("true||https://example.test/styles.css|secret|attribute|false")
        );
    }

    #[test]
    fn token_lists_preserve_identity_and_reentrant_changes() {
        let out = env_eval(
            "https://example.test/",
            r#"
            let e=document.createElement("link"), list=e.relList, result=[];
            e.relList="first second";
            let it=list.values();
            result.push(list instanceof DOMTokenList, list===e.relList, it.next().value);
            e.rel="new other";
            result.push(it.next().value);
            list.add({toString(){e.rel="changed";return "last"}});
            try {list.add("extra","bad token")}catch(e){result.push(e.name)}
            result.push(list.value, 1 in list, "01" in list);
            let output=document.createElement("output");
            output.htmlFor="a b";
            result.push(output.htmlFor[1],output.getAttribute("for"));
            let svg=document.createElementNS("http://www.w3.org/2000/svg","a");
            result.push(svg.relList===svg.relList);
            result.join("|")
        "#,
        );
        assert_eq!(out.error, None);
        assert_eq!(
            out.value.as_deref(),
            Some("true|true|first|other|InvalidCharacterError|changed last|true|false|b|a b|true")
        );
    }

    #[test]
    fn resizing_canvas_resets_commands_and_reflects_unsigned_defaults() {
        let out = env_eval(
            "https://example.test/",
            r#"
            let canvas=document.createElement("canvas"), ctx=canvas.getContext("2d");
            ctx.fillRect(0,0,1,1);
            let drawn=ctx.__list.length>0;
            canvas.width=-1;
            canvas.height=4294967310;
            [drawn,ctx.__list.length,canvas.width,canvas.height,canvas.getAttribute("width")].join("|")
        "#,
        );
        assert_eq!(out.error, None);
        assert_eq!(out.value.as_deref(), Some("true|0|300|14|300"));
    }

    #[test]
    fn reflection_global_string_boolean_long_attributes() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var e = document.createElement("div");
                var r = [];
                // DOMString: getter "" when absent, live both ways.
                r.push(typeof e.id);                    // string
                r.push(e.title);                        // ""
                e.title = "hi"; r.push(e.getAttribute("title")); // hi
                e.setAttribute("title", "yo"); r.push(e.title);  // yo
                // boolean (hidden): presence of attribute.
                r.push(typeof e.hidden);                // boolean
                r.push(e.hidden);                       // false
                e.hidden = true; r.push(e.hasAttribute("hidden")); // true
                e.hidden = false; r.push(e.hasAttribute("hidden")); // false
                // long (tabIndex).
                r.push(typeof e.tabIndex);              // number
                e.setAttribute("tabindex", "5"); r.push(e.tabIndex); // 5
                e.setAttribute("tabindex", "x"); r.push(e.tabIndex); // -1 (invalid)
                r.join("|");
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("string||hi|yo|boolean|false|true|false|number|5|-1")
        );
    }

    #[test]
    fn tabindex_fallback_tracks_element_type_and_summary_order() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                var make = tag => document.createElement(tag);
                var r = ["div", "yt-dialog", "a", "button", "input", "iframe"].map(tag => make(tag).tabIndex);
                var annotation = document.createElementNS("http://www.w3.org/1998/Math/MathML", "annotation");
                r.push(annotation.tabIndex);
                annotation.tabIndex = 6;
                r.push(annotation.tabIndex);
                annotation.setAttribute("tabindex", "");
                r.push(annotation.tabIndex);
                annotation.removeAttribute("tabindex");
                r.push(annotation.tabIndex);
                var details = make("details"), a = make("summary"), b = make("summary");
                details.appendChild(make("div"));
                details.appendChild(a);
                details.appendChild(b);
                r.push(a.tabIndex, b.tabIndex);
                details.removeChild(a);
                r.push(a.tabIndex, b.tabIndex);
                b.setAttribute("tabindex", "-3");
                r.push(b.tabIndex);
                b.setAttribute("tabindex", "2147483648");
                r.push(b.tabIndex);
                r.join(",");
            "#.to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("-1,-1,0,0,0,0,-1,6,-1,-1,0,-1,-1,0,-3,0")
        );
    }

    #[test]
    fn reflection_anchor_url_and_target() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var a = document.createElement("a");
                var r = [];
                r.push(typeof a.href);                  // string
                a.setAttribute("href", "/foo");
                r.push(a.href.indexOf("/foo") >= 0);    // true (resolved absolute)
                r.push(a.target);                       // "" (plain DOMString)
                a.target = "_blank"; r.push(a.getAttribute("target")); // _blank
                r.join("|");
            "#
            .to_string()],
            "https://example.com/base/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("string|true||_blank"));
    }

    #[test]
    fn hyperlink_username_password_reflect_userinfo() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var a = document.createElement("a");
                a.href = "http://user:pass@example.test/path";
                var r = [a.username, a.password];
                a.username = "new user";
                a.password = "p@ss word";
                r.push(a.username, a.password, a.href);

                var area = document.createElement("area");
                area.href = "https://area:secret@example.test/map";
                r.push(area.username, area.password);

                a.href = "mailto:name@example.test";
                a.username = "ignored";
                a.password = "also-ignored";
                r.push(a.href, a.username, a.password);
                r.join("|");
            "#
            .to_string()],
            "https://example.com/base/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("user|pass|new%20user|p%40ss%20word|http://new%20user:p%40ss%20word@example.test/path|area|secret|mailto:name@example.test||")
        );
    }

    #[test]
    fn file_inputs_expose_distinct_branded_lists_and_reset_on_type_change() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const a = document.createElement("input");
            const b = document.createElement("input");
            const checks = [a.files === null];
            a.type = b.type = "file";
            const list = a.files;
            checks.push(list instanceof FileList, list.length === 0, list.item(0) === null,
                list[0] === undefined, list === a.files, list !== b.files, [...list].length === 0);
            b.files = list;
            checks.push(b.files === list);
            b.files = null;
            checks.push(b.files === list);
            a.type = "text";
            a.type = "file";
            checks.push(a.files !== list);
            for (const f of [() => new FileList(), () => list.item(), () => a.files = [],
                            () => FileList.prototype.item.call(document.links, 0)]) {
                try { f(); checks.push(false) } catch (e) { checks.push(e instanceof TypeError) }
            }
            checks.join(",")
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.unwrap(), ["true"; 15].join(","));
    }

    #[test]
    fn reflection_input_enum_boolean_limited_long() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var i = document.createElement("input");
                var r = [];
                r.push(i.type);                         // text (missing default)
                i.setAttribute("type", "HAT"); r.push(i.type); // text (invalid -> default)
                i.setAttribute("type", "EMAIL"); r.push(i.type); // email (canonicalized)
                r.push(typeof i.disabled);              // boolean
                i.disabled = true; r.push(i.hasAttribute("disabled")); // true
                r.push(i.maxLength);                    // -1 (limited long default)
                i.setAttribute("maxlength", "5"); r.push(i.maxLength); // 5
                r.join("|");
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("text|text|email|boolean|true|-1|5")
        );
    }

    #[test]
    fn reflection_td_clamped_unsigned_long_colspan() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var c = document.createElement("td");
                var r = [];
                r.push(c.colSpan);                      // 1 (default)
                c.setAttribute("colspan", "3"); r.push(c.colSpan); // 3
                c.setAttribute("colspan", "0"); r.push(c.colSpan); // 1 (clamped to min)
                c.setAttribute("colspan", "x"); r.push(c.colSpan); // 1 (invalid -> default)
                r.join("|");
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("1|3|1|1"));
    }

    #[test]
    fn aria_string_reflection_maps_names_and_keeps_elements_separate() {
        // The ARIA name table is shared by every element, so check the lowercased content attribute
        // names, both directions, null removal, and that two elements don't share state.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var r = [];
                    var a = document.createElement("div"), b = document.createElement("input");
                    r.push(a.ariaLabel === null);
                    a.ariaLabel = "one"; b.ariaBrailleRoleDescription = "two";
                    r.push(a.getAttribute("aria-label"));
                    r.push(b.getAttribute("aria-brailleroledescription"));
                    r.push(b.ariaLabel === null);
                    b.setAttribute("aria-colindextext", "three");
                    r.push(b.ariaColIndexText);
                    r.push(a.ariaColIndexText === null);
                    a.ariaLabel = null;
                    r.push(a.hasAttribute("aria-label"));
                    r.push("ariaValueText" in a);
                    r.join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|one|two|true|three|true|false|true")
        );
    }

    #[test]
    fn reflected_attributes_live_on_interface_prototypes() {
        let doc = html::parse("<html><body></body></html>");
        let (_d, out) = run_with_dom(
            doc,
            vec![r#"
                (function () {
                    var r = [];
                    var own = function (o, k) { return Object.prototype.hasOwnProperty.call(o, k); };
                    var div = document.createElement("div"), td = document.createElement("td");
                    // Declared once, by the interface that owns them.
                    r.push(!own(div, "title") && own(HTMLElement.prototype, "title"));
                    r.push(!own(div, "ariaLabel") && own(Element.prototype, "ariaLabel"));
                    r.push(!own(td, "colSpan") && own(HTMLTableCellElement.prototype, "colSpan"));
                    r.push(!("colSpan" in div));
                    // Each element still reads and writes its own attributes.
                    var other = document.createElement("td");
                    td.colSpan = 3; other.title = "t";
                    r.push(td.getAttribute("colspan") === "3" && other.colSpan === 1 && td.title === "");
                    // Attributes with their own behaviour keep it.
                    var input = document.createElement("input");
                    input.value = "typed"; input.name = "n";
                    r.push(input.value === "typed" && input.getAttribute("name") === "n");
                    // The namespace, not the tag name, decides which attributes an element has.
                    var svgA = document.createElementNS("http://www.w3.org/2000/svg", "a");
                    r.push(!("title" in svgA) && "tabIndex" in svgA && "ariaLabel" in svgA);
                    var feFuncR = document.createElementNS("http://www.w3.org/2000/svg", "feFuncR");
                    r.push(feFuncR instanceof SVGElement && "ariaLabel" in feFuncR);
                    r.push(!("ariaLabel" in document.createTextNode("x")));
                    // An attribute has no meaning without an element.
                    try { HTMLElement.prototype.title; r.push(false); } catch (e) { r.push(e instanceof TypeError); }
                    return r.join(",");
                })();
            "#
            .to_string()],
            "",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("true,true,true,true,true,true,true,true,true,true"),
            "err: {:?}",
            out[0].error
        );
    }

    #[test]
    fn reflected_accessors_refuse_elements_of_other_interfaces() {
        let doc = html::parse("<html><body></body></html>");
        let (_d, out) = run_with_dom(
            doc,
            vec![r#"
                (function () {
                    var r = [];
                    function accessor(ctor, name) { return Object.getOwnPropertyDescriptor(ctor.prototype, name); }
                    function refuses(f) { try { f(); return false; } catch (e) { return e instanceof TypeError; } }
                    var span = accessor(HTMLTableCellElement, "colSpan").set;
                    var div = document.createElement("div");
                    r.push("div:" + refuses(function () { span.call(div, 3); }) + ":" + div.hasAttribute("colspan"));
                    var original = Object.getPrototypeOf(HTMLDivElement.prototype);
                    try {
                        Object.setPrototypeOf(HTMLDivElement.prototype, HTMLTableCellElement.prototype);
                        if (!refuses(function () { span.call(div, 3); }) || div.hasAttribute("colspan")) return "forged interface";
                    } finally {
                        Object.setPrototypeOf(HTMLDivElement.prototype, original);
                    }
                    var row = document.createElement("tr");
                    ["td", "th"].forEach(function (tag) { span.call(row.appendChild(document.createElement(tag)), 3); });
                    r.push(row.innerHTML);
                    // What the element is counts, not the prototype that script gave its wrapper.
                    Object.setPrototypeOf(div, HTMLTableCellElement.prototype);
                    r.push("as td:" + refuses(function () { div.colSpan = 3; }) + ":" + div.hasAttribute("colspan"));
                    Object.setPrototypeOf(row.firstChild, null);
                    span.call(row.firstChild, 4);
                    r.push(row.innerHTML);
                    // Neither is an object that inherits from an element that element.
                    var td = document.createElement("td");
                    r.push("heir:" + refuses(function () { span.call(Object.create(td), 3); }) + ":" + td.hasAttribute("colspan"));
                    // An element implements the interfaces its own one inherits from, and no others.
                    var svg = document.createElementNS("http://www.w3.org/2000/svg", "a");
                    var title = accessor(HTMLElement, "title").get, label = accessor(Element, "ariaLabel").get;
                    r.push("title:" + title.call(row) + ":" + refuses(function () { title.call(svg); }));
                    r.push("ariaLabel:" + label.call(row) + ":" + label.call(svg));
                    r.push("others:" + [document.createTextNode("x"), document, {}, null].every(function (o) {
                        return refuses(function () { label.call(o); });
                    }));
                    // Elements found through a collection may still be waiting for their members.
                    var body = document.body;
                    body.innerHTML = "<table><tr><td></td><td></td><td></td><th></th></tr></table><p></p><p></p>";
                    span.call(body.getElementsByTagName("td")[2], 5);
                    r.push("found:" + body.querySelectorAll("td")[2].colSpan);
                    r.push("found p:" + refuses(function () { span.call(body.getElementsByTagName("p")[1], 5); }));
                    return r.join("|");
                })();
            "#
            .to_string()],
            "",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some(
                "div:true:false|<td colspan=\"3\"></td><th colspan=\"3\"></th>|as td:true:false|\
                 <td colspan=\"4\"></td><th colspan=\"3\"></th>|heir:true:false|title::true|ariaLabel:null:null|\
                 others:true|found:5|found p:true"
            ),
            "err: {:?}",
            out[0].error
        );
    }

    #[test]
    fn elements_keep_their_interface_when_a_page_reuses_its_name() {
        let doc = html::parse("<html><body></body></html>");
        let (_d, out) = run_with_dom(
            doc,
            vec![r#"
                var HTMLTableCellElement = function () {}, HTMLElement = {}, SVGAElement = null;
                window.Element = function Element() {};
                var td = document.createElement("td"), custom = document.createElement("x-a");
                var a = document.createElementNS("http://www.w3.org/2000/svg", "a");
                td.colSpan = 3; custom.title = "t"; a.ariaLabel = "l";
                [td.outerHTML, custom.getAttribute("title"), a.getAttribute("aria-label")].join("|");
            "#
            .to_string()],
            "",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("<td colspan=\"3\"></td>|t|l"),
            "err: {:?}",
            out[0].error
        );
    }

    #[test]
    fn aria_element_references_work_on_non_extensible_elements() {
        let doc = html::parse("<html><body></body></html>");
        let (_d, out) = run_with_dom(
            doc,
            vec![r#"
                (function () {
                    var r = [];
                    var label = document.body.appendChild(document.createElement("span"));
                    label.id = "name";
                    var el = Object.preventExtensions(document.body.appendChild(document.createElement("div")));
                    r.push(el.ariaLabelledByElements === null && el.ariaActiveDescendantElement === null);
                    el.ariaLabelledByElements = [label];
                    el.ariaActiveDescendantElement = label;
                    r.push(el.ariaLabelledByElements[0] === label && el.ariaActiveDescendantElement === label);
                    r.push(el.ariaLabelledByElements === el.ariaLabelledByElements);
                    el.setAttribute("aria-labelledby", "nobody");
                    r.push(el.ariaLabelledByElements.length === 0);
                    el.setAttribute("aria-labelledby", "name");
                    r.push(el.ariaLabelledByElements[0] === label);
                    return r.join("|");
                })();
            "#
            .to_string()],
            "",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|true|true|true|true"),
            "err: {:?}",
            out[0].error
        );
    }

    #[test]
    fn option_constructor_keeps_default_and_live_selection_independent() {
        let (_, out) = run_with_dom(
            html::parse("<select></select>"),
            vec![r#"
                const a = new Option("One", "1", true);
                const b = new Option("Two", undefined, false, true);
                const c = new Option(null, null);
                const result = [Option.prototype === HTMLOptionElement.prototype,
                    a instanceof Option, a.defaultSelected, a.selected, b.selected,
                    b.hasAttribute("value"), b.value, c.text, c.value, new Option().childNodes.length];
                const select = document.querySelector("select");
                select.add(a);
                select.appendChild(b);
                result.push(select.options.length, select.value);
                try { Option(); } catch (e) { result.push(e.name); }
                result.join("|")
            "#.to_string()],
            "https://example.com/",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|true|true|false|true|false|Two|null|null|0|2|Two|TypeError"),
            "{:?}",
            out[0].error
        );
    }

    #[test]
    fn image_constructor_returns_an_insertable_img_element() {
        let doc = html::parse("<html><body></body></html>");
        let (_d, out) = run_with_dom(
            doc,
            vec![r#"
                var img = new Image(3, 4);
                img.alt = "a"; img.src = "x.png";
                document.body.appendChild(img);
                [img.tagName, img instanceof HTMLImageElement, Image.prototype === HTMLImageElement.prototype,
                 img.width, img.height, img.src, new Image().complete, img.complete,
                 document.body.innerHTML].join("|");
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some(
                "IMG|true|true|3|4|https://example.com/x.png|true|false|\
                 <img width=\"3\" height=\"4\" alt=\"a\" src=\"x.png\">"
            ),
            "err: {:?}",
            out[0].error
        );
    }

    #[test]
    fn custom_element_class_can_define_a_reflected_attribute() {
        let doc = html::parse("<html><body></body></html>");
        let (_d, out) = run_with_dom(
            doc,
            vec![r#"
                customElements.define("x-card", class extends HTMLElement {
                    get title() { return "card:" + (this.getAttribute("title") || ""); }
                    set title(v) { this.setAttribute("title", v + "!"); }
                });
                var card = document.createElement("x-card");
                card.title = "a";
                card.title + "|" + card.getAttribute("title");
            "#
            .to_string()],
            "",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("card:a!|a!"),
            "err: {:?}",
            out[0].error
        );
    }

    #[test]
    fn aria_element_reflection_single_and_array() {
        // ARIA element reflection: ariaActiveDescendantElement (single Element) and the
        // FrozenArray<Element> family. Covers content-attribute fallback, IDL set emptying the
        // content attribute + storing the reference, null clearing it, and a setAttribute reset.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var p = document.createElement("div");
                var a = document.createElement("div"); a.id = "a";
                var b = document.createElement("div"); b.id = "b";
                document.body.appendChild(p);
                document.body.appendChild(a);
                document.body.appendChild(b);
                var r = [];
                // Content-attribute fallback resolves the IDREF to the element.
                p.setAttribute("aria-activedescendant", "a");
                r.push(p.ariaActiveDescendantElement === a);     // true
                // IDL set stores the reference and empties the content attribute.
                p.ariaActiveDescendantElement = b;
                r.push(p.getAttribute("aria-activedescendant")); // ""
                r.push(p.ariaActiveDescendantElement === b);     // true
                // setAttribute clears the explicit reference (falls back to IDREF lookup).
                p.setAttribute("aria-activedescendant", "a");
                r.push(p.ariaActiveDescendantElement === a);     // true
                // null removes the content attribute.
                p.ariaActiveDescendantElement = null;
                r.push(p.hasAttribute("aria-activedescendant")); // false
                // FrozenArray family: parsed IDREF list, caching invariant, and type checking.
                p.setAttribute("aria-describedby", "a b");
                r.push(p.ariaDescribedByElements.length);        // 2
                r.push(p.ariaDescribedByElements === p.ariaDescribedByElements); // true (cached)
                p.ariaDescribedByElements = [b];
                r.push(p.getAttribute("aria-describedby"));      // ""
                r.push(p.ariaDescribedByElements[0] === b);      // true
                var threw = false;
                try { p.ariaControlsElements = [1]; } catch (e) { threw = e instanceof TypeError; }
                r.push(threw);                                   // true
                r.join("|");
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true||true|true|false|2|true||true|true")
        );
    }

    #[test]
    fn create_element_ns_records_namespace_prefix_localname_and_preserves_case() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                r#"var e = document.createElementNS("http://www.w3.org/2000/svg", "svg:Rect");
                    [e.namespaceURI, e.prefix, e.localName, e.tagName, e.nodeName].join("|")"#
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        // Non-HTML namespace preserves the qualifiedName case for tagName/nodeName.
        assert_eq!(
            out[0].value.as_deref(),
            Some("http://www.w3.org/2000/svg|svg|Rect|svg:Rect|svg:Rect")
        );
    }

    #[test]
    fn create_element_ns_prefix_without_namespace_throws_namespace_error() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var name=null, code=null;
                    try { document.createElementNS(null, "p:foo"); }
                    catch (e) { name=e.name; code=e.code; }
                    [name, code].join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("NamespaceError|14"));
    }

    #[test]
    fn attributes_and_child_collections_work_on_non_extensible_nodes() {
        // These are created on first read, which may come after script has made the wrapper
        // non-extensible.
        let doc = html::parse("<html><body></body></html>");
        let (_d, out) = run_with_dom(
            doc,
            vec![r##"
                (function () {
                    var r = [], xlink = "http://www.w3.org/1999/xlink";
                    var el = Object.preventExtensions(document.createElement("div"));
                    var map = el.attributes;
                    r.push(map === el.attributes && map.length === 0);
                    el.setAttributeNS(xlink, "xlink:href", "#a");
                    r.push(map.length === 1 && map[0].namespaceURI === xlink && map[0].localName === "href");
                    r.push(map.getNamedItemNS(xlink, "href") === map[0] && el.getAttributeNS(xlink, "href") === "#a");
                    el.setAttributeNS(xlink, "xlink:href", "#b");
                    r.push(map[0].value === "#b");
                    el.removeAttributeNS(xlink, "href");
                    r.push(map.length === 0 && map === el.attributes);
                    [el, Object.preventExtensions(document.createDocumentFragment())].forEach(function (node) {
                        var children = node.children, childNodes = node.childNodes;
                        r.push(children === node.children && childNodes === node.childNodes);
                        node.append("text", document.createElement("b"));
                        r.push(children.length === 1 && childNodes.length === 2);
                    });
                    r.push(!Object.isExtensible(el));
                    return r.join("|");
                })();
            "##
            .to_string()],
            "",
        );
        assert_eq!(
            out[0].value,
            Some(["true"; 10].join("|")),
            "err: {:?}",
            out[0].error
        );
    }

    #[test]
    fn node_members_refuse_receivers_of_other_interfaces() {
        let doc = html::parse("<!doctype html><html><body></body></html>");
        let (_d, out) = run_with_dom(
            doc,
            vec![r#"
                (function () {
                    function refuses(f) { try { f(); return false; } catch (e) { return e instanceof TypeError; } }
                    function accessor(ctor, name) { return Object.getOwnPropertyDescriptor(ctor.prototype, name); }
                    var text = document.createTextNode("x"), div = document.createElement("div");
                    var fragment = document.createDocumentFragment();
                    var content = document.createElement("template").content, other = document.implementation.createHTMLDocument("t");
                    return [
                      refuses(function () { accessor(Element, "innerHTML").set.call(text, "<b></b>"); }) && !text.hasChildNodes(),
                      refuses(function () { accessor(Element, "attributes").get.call(text); }),
                      refuses(function () { Element.prototype.setAttribute.call(fragment, "a", "b"); }),
                      refuses(function () { accessor(CharacterData, "data").set.call(div, "x"); }) && div.innerHTML === "",
                      refuses(function () { Text.prototype.splitText.call(document.createComment("x"), 0); }),
                      refuses(function () { accessor(DocumentType, "name").get.call(div); }),
                      refuses(function () { DocumentFragment.prototype.append.call(text, "y"); }) && text.data === "x",
                      refuses(function () { Node.prototype.contains.call({}, div); }),
                      // An object that inherits from a node is not that node, whether wrap made it or not.
                      refuses(function () { Element.prototype.setAttribute.call(Object.create(div), "id", "changed"); }) && !div.hasAttribute("id"),
                      refuses(function () { accessor(Node, "textContent").set.call(Object.create(div), "x"); }) && div.innerHTML === "",
                      refuses(function () { Node.prototype.appendChild.call(Object.create(content), text); }) && !content.hasChildNodes(),
                      refuses(function () { accessor(Node, "childNodes").get.call(Object.create(other)); }) && other.childNodes.length > 0,
                      // Node's own members take every node, documents included.
                      Node.prototype.contains.call(document, document.body),
                      accessor(Node, "nodeType").get.call(document) === 9,
                      accessor(DocumentType, "name").get.call(document.doctype) === "html"
                    ].join("|");
                })();
            "#
            .to_string()],
            "",
        );
        assert_eq!(
            out[0].value,
            Some(["true"; 15].join("|")),
            "err: {:?}",
            out[0].error
        );
    }

    #[test]
    fn nodes_keep_their_members_when_a_page_reuses_an_interface_name() {
        let doc = html::parse("<html><body>text<!--comment--><p>p</p></body></html>");
        let (_d, out) = run_with_dom(
            doc,
            vec![r#"
                var Text = function () {}, Comment = {}, Node = null;
                window.Element = window.HTMLParagraphElement = function () {};
                var parts = Array.prototype.slice.call(document.body.childNodes);
                parts.push(document.createTextNode("new"), document.createDocumentFragment());
                parts.map(function (n) { return [n.nodeType, n.nodeValue, n.childNodes.length].join(":"); }).join("|");
            "#
            .to_string()],
            "",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("3:text:0|8:comment:0|1::1|3:new:0|11::0"),
            "err: {:?}",
            out[0].error
        );
    }

    #[test]
    fn template_content_inherits_members_that_act_on_the_template_children() {
        // The content fragment is not made by wrap, and its children are kept on the template.
        let doc =
            html::parse("<html><body><i></i><template><p>a</p>b</template><b></b></body></html>");
        let (_d, out) = run_with_dom(
            doc,
            vec![r##"
                (function () {
                    var template = document.querySelector("template"), content = template.content;
                    function inherited(name) {
                        return (Object.getOwnPropertyDescriptor(Node.prototype, name) ||
                            Object.getOwnPropertyDescriptor(DocumentFragment.prototype, name)).get.call(content);
                    }
                    for (const key of ["parentNode", "parentElement", "previousSibling", "nextSibling"]) {
                        if (inherited(key) !== null) return key;
                    }
                    var r = [inherited("nodeType") === 11 && inherited("nodeName") === "#document-fragment"];
                    r.push(inherited("childNodes").length === 2 && inherited("textContent") === "ab");
                    r.push(inherited("firstChild") === content.firstChild, inherited("children").length === 1);
                    r.push(content.contains(content.lastChild), content.hasChildNodes());
                    content.replaceChildren(document.createElement("i"));
                    r.push(template.innerHTML === "<i></i>" && content.childNodes.length === 1);
                    document.body.appendChild(content);
                    r.push(document.body.lastChild.tagName === "I" && !content.hasChildNodes());
                    return r.join("|");
                })();
            "##
            .to_string()],
            "",
        );
        assert_eq!(
            out[0].value,
            Some(["true"; 8].join("|")),
            "err: {:?}",
            out[0].error
        );
    }

    #[test]
    fn create_attribute_lowercases_in_html_document() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var a = document.createAttribute("Foo");
                    [a.name, a.localName, a.value, a.nodeName, a.namespaceURI, a.prefix].join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("foo|foo||foo||"));
    }

    #[test]
    fn node_members_live_on_interface_prototypes() {
        let doc = html::parse("<html><body><div id=a>x<p id=b></p></div></body></html>");
        let (_d, out) = run_with_dom(
            doc,
            vec![r#"
                (function () {
                    var r = [];
                    var a = document.getElementById("a"), b = document.getElementById("b"), text = a.firstChild;
                    // A wrapper has nothing of its own for script to see.
                    r.push(Object.keys(a).length === 0 && Object.keys(text).length === 0);
                    r.push("getAttribute" in Element.prototype && !("getAttribute" in text));
                    r.push("data" in CharacterData.prototype && !("data" in a) && "splitText" in Text.prototype);
                    r.push("querySelector" in DocumentFragment.prototype && !("querySelector" in text));
                    // Attribute nodes, namespaced attributes and collections stay per element.
                    a.setAttributeNS("urn:x", "x:k", "1"); a.setAttribute("k", "2");
                    r.push(a.getAttributeNS("urn:x", "k") === "1" && a.getAttribute("x:k") === "1" && a.getAttribute("k") === "2");
                    r.push(!b.hasAttribute("k") && b.attributes.length === 1 && a.attributes === a.attributes);
                    r.push(a.getAttributeNode("k") === a.attributes.k && a.attributes.k.ownerElement === a);
                    r.push(a.childNodes === a.childNodes && a.childNodes !== b.childNodes && a.children[0] === b);
                    // Interface methods work on any receiver, and reject what isn't a node.
                    Node.prototype.appendChild.call(b, document.createTextNode("y"));
                    r.push(b.textContent === "y" && a.lastChild === b && text.nextSibling === b);
                    [function () { Node.prototype.nodeType; },
                     function () { Element.prototype.getAttribute.call({}, "id"); },
                     function () { Node.prototype.appendChild.call({}, b); },
                     function () { a.appendChild({}); }].forEach(function (f) {
                        try { f(); r.push(false); } catch (e) { r.push(e instanceof TypeError); }
                    });
                    // An override on the interface is used, as is one in a custom element class.
                    var original = Element.prototype.setAttribute;
                    Element.prototype.setAttribute = function (n, v) { return original.call(this, n, v + "!"); };
                    b.setAttribute("q", "1"); Element.prototype.setAttribute = original;
                    r.push(b.getAttribute("q") === "1!");
                    customElements.define("x-list", class extends HTMLElement { append(v) { this.last = v; } });
                    var list = document.createElement("x-list"); list.append("item");
                    r.push(list.last === "item" && list.childNodes.length === 0);
                    // Nodes outside the arena answer too.
                    var bare = new Document(), attr = a.getAttributeNode("k");
                    r.push(bare.nodeType === 9 && bare.childNodes.length === 0);
                    r.push(attr.parentNode === null && attr.childNodes.length === 0);
                    var copy = document.importNode(attr);
                    r.push(copy !== attr && copy.name === "k" && copy.value === "2" && copy.ownerElement === null);
                    var pi = document.createProcessingInstruction("t", 'a="1"');
                    r.push(typeof pi.getAttribute === "function" && !("attributes" in pi));
                    b.setAttributeNS("urn:x", "toString", "1");
                    r.push(typeof b.attributes.toString === "function");
                    return r.indexOf(false) + "/" + r.length;
                })();
            "#
            .to_string()],
            "",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("-1/20"),
            "err: {:?}",
            out[0].error
        );
    }

    #[test]
    fn get_elements_by_tag_name_ns_matches_namespace_and_localname() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var svg = document.createElementNS("http://www.w3.org/2000/svg", "rect");
                    var html = document.createElement("rect");
                    document.body.appendChild(svg);
                    document.body.appendChild(html);
                    var svgMatches = document.getElementsByTagNameNS("http://www.w3.org/2000/svg", "rect");
                    var starMatches = document.getElementsByTagNameNS("*", "rect");
                    [svgMatches.length, svgMatches[0].namespaceURI, starMatches.length].join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("1|http://www.w3.org/2000/svg|2")
        );
    }

    #[test]
    fn element_members_live_on_interface_prototypes() {
        let doc = html::parse("<html><body><div id=a><p id=b></p></div></body></html>");
        let (_d, out) = run_with_dom(
            doc,
            vec![r#"
                (function () {
                    var r = [];
                    var own = function (o, k) { return Object.prototype.hasOwnProperty.call(o, k); };
                    var a = document.getElementById("a"), b = document.getElementById("b");
                    ["classList", "dataset", "scrollTop", "getBoundingClientRect", "onclick",
                     "addEventListener", "ownerDocument"].forEach(function (k) {
                        r.push(!own(a, k) && k in a);
                    });
                    // Listener state is per element, and handlers still run in tree order.
                    var log = [];
                    a.addEventListener("click", function () { log.push("a"); });
                    b.onclick = function () { log.push("b"); };
                    r.push(a.onclick === null && HTMLElement.prototype.hasOwnProperty("onclick"));
                    b.click();
                    r.push(log.join("") === "ba");
                    // Per-element objects keep their identity and don't leak between elements.
                    a.classList.add("x"); a.dataset.k = "v"; a.style.color = "red";
                    r.push(a.classList === a.classList && b.className === "" && b.dataset.k === undefined);
                    r.push(a.dataset === a.dataset && a.style === a.style && b.style.color === "");
                    // Members only exist where the interface has them.
                    var text = document.createTextNode("t");
                    r.push(!("classList" in text) && !("onclick" in text) && "addEventListener" in text);
                    r.push(!("submit" in a) && "submit" in document.createElement("form"));
                    r.push(!("play" in a) && "play" in document.createElement("video"));
                    // Patching the interface reaches every element, as analytics scripts expect.
                    var click = Element.prototype.click;
                    Element.prototype.click = function () { log.push("patched"); return click.call(this); };
                    b.click(); Element.prototype.click = click;
                    r.push(log.join() === "b,a,patched,b,a");
                    try { EventTarget.prototype.addEventListener.call({}, "x", function () {}); r.push(false); }
                    catch (e) { r.push(e instanceof TypeError); }
                    try { Element.prototype.classList; r.push(false); } catch (e) { r.push(e instanceof TypeError); }
                    return r.indexOf(false) + "/" + r.length;
                })();
            "#
            .to_string()],
            "",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("-1/17"),
            "err: {:?}",
            out[0].error
        );
    }

    #[test]
    fn parsed_html_element_reports_html_namespace_and_case() {
        // Elements that came from parsed HTML (no createElement metadata) still report the HTML
        // namespace, a lowercase localName and an uppercase tagName.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var b = document.body;
                    [b.namespaceURI, b.localName, b.tagName, b.prefix].join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("http://www.w3.org/1999/xhtml|body|BODY|")
        );
    }

    #[test]
    fn captured_element_attribute_methods_bypass_overrides_and_preserve_reactions() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const {getAttribute, setAttribute, removeAttribute, hasAttribute} = Element.prototype;
            const changes = [];
            class Item extends HTMLElement {
                static get observedAttributes() { return ["data-v"]; }
                attributeChangedCallback(k, old, value) { changes.push(old + ">" + value); }
                setAttribute() { throw new Error("unexpected override"); }
            }
            customElements.define("x-item", Item);
            const el = document.createElement("x-item");
            setAttribute.call(el, "DATA-V", 42);
            const value = getAttribute.call(el, "data-v");
            removeAttribute.call(el, "data-v");
            let rejected = false;
            try { getAttribute.call(document.createTextNode(""), "id"); }
            catch (e) { rejected = e instanceof TypeError; }
            [Object.hasOwn(el, "setAttribute"), value, hasAttribute.call(el, "data-v"),
             changes.join(","), rejected].join("|")
            "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("false|42|false|null>42,42>null|true")
        );
    }

    #[test]
    fn set_attribute_lowercases_name_on_html_element() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var d = document.createElement("div");
                    d.setAttribute("DATA-X", "1");
                    [d.attributes[0].localName, d.getAttribute("data-x")].join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("data-x|1"));
    }

    #[test]
    fn window_self_globalthis_are_aliased_objects() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                "typeof window === 'object' && typeof self === 'object' && window === self && window === globalThis"
                    .to_string(),
                "window.foo = 123; foo".to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true"));
        // Setting a property on `window` creates a global.
        assert_eq!(out[1].value.as_deref(), Some("123"));
    }

    #[test]
    fn event_subclasses_and_legacy_factories_keep_independent_state() {
        let out = env_eval(
            "https://example.test/",
            r#"
            class Gesture extends PointerEvent { label() { return this.pointerType; } }
            let e=new Gesture("tap",{pointerType:"pen",clientX:12,ctrlKey:true});
            let result=[e instanceof Gesture,e instanceof MouseEvent,e.label(),e.clientX,e.getModifierState("Control")];
            let a=new MessageEvent("x"), b=document.createEvent("MessageEvent");
            result.push(a.ports!==b.ports);
            let items=[{name:"session"}], change=new CookieChangeEvent("change",{changed:items});
            items.length=0;
            result.push(Object.isFrozen(change.changed), change.changed===change.changed, change.changed.length);
            try {Event.prototype.stopPropagation.call(Object.create(e));}catch(err){result.push(err.name);}
            result.join("|")
        "#,
        );
        assert_eq!(out.error, None);
        assert_eq!(
            out.value.as_deref(),
            Some("true|true|pen|12|true|true|true|true|1|TypeError")
        );
    }

    #[test]
    fn listeners_work_on_non_extensible_nodes() {
        // Nodes get their listener and handler maps on first use, which may come after a page has
        // made the wrapper non-extensible.
        let doc = html::parse("<html><body></body></html>");
        let (_d, out) = run_with_dom(
            doc,
            vec![r#"
                (function () {
                    var r = [];
                    [document.createElement("div"), document.createTextNode("t")].forEach(function (node) {
                        Object.preventExtensions(node);
                        var calls = [];
                        function note(ev) { calls.push(ev.type + (ev.currentTarget === node && this === node)); }
                        node.addEventListener("a", note);
                        node.addEventListener("b", note, { once: true });
                        ["a", "b", "b"].forEach(function (type) { node.dispatchEvent(new Event(type)); });
                        node.removeEventListener("a", note);
                        node.dispatchEvent(new Event("a"));
                        r.push(calls.join(" "));
                    });
                    var el = Object.preventExtensions(document.createElement("div")), clicks = 0;
                    function handler() { clicks++; }
                    r.push(el.onclick === null);
                    el.onclick = handler;
                    el.click();
                    r.push(el.onclick === handler && clicks === 1);
                    el.onclick = null;
                    el.click();
                    r.push(el.onclick === null && clicks === 1);
                    r.push(Object.isExtensible(el));
                    return r.join("|");
                })();
            "#
            .to_string()],
            "",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("atrue btrue|atrue btrue|true|true|true|false"),
            "err: {:?}",
            out[0].error
        );
    }

    #[test]
    fn listeners_are_refused_for_objects_that_inherit_from_a_target() {
        let doc = html::parse("<html><body><i></i><i></i></body></html>");
        let (_d, out) = run_with_dom(
            doc,
            vec![r#"
                (function () {
                    function refuses(f) { try { f(); return false; } catch (e) { return e instanceof TypeError; } }
                    var proto = EventTarget.prototype, onclick = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "onclick");
                    var el = document.createElement("div"), proxyCalls = 0;
                    var proxy = new Proxy(el, {});
                    if (!refuses(function () {
                        proto.addEventListener.call(proxy, "x", function () { proxyCalls++; });
                    })) return "accepted proxy";
                    el.dispatchEvent(new Event("x"));
                    if (proxyCalls !== 0) return "proxy registered a listener";
                    var items = document.getElementsByTagName("i");
                    var first = items[0], second = items[1], calls = 0;
                    proto.addEventListener.call(second, "x", function () { calls++; });
                    second.dispatchEvent(new Event("x"));
                    if (calls !== 1 || first === second) return "deferred receiver";
                    // A node without listeners, one that may have some, and targets that are no nodes.
                    return [document.createElement("div"), document.body, new EventTarget(), window].map(function (target) {
                        var calls = 0, heir = Object.create(target);
                        function cb() { calls++; }
                        var refused = refuses(function () { proto.addEventListener.call(heir, "x", cb); });
                        target.dispatchEvent(new Event("x"));
                        var early = calls;
                        target.addEventListener("x", cb);
                        refused = refused && refuses(function () { proto.removeEventListener.call(heir, "x", cb); }) &&
                          refuses(function () { proto.dispatchEvent.call(heir, new Event("x")); });
                        target.dispatchEvent(new Event("x"));
                        target.removeEventListener("x", cb);
                        return [refused, early, calls].join(":");
                    }).concat([
                        refuses(function () { onclick.get.call(Object.create(document.body)); }),
                        refuses(function () { onclick.set.call(Object.create(document.body), function () {}); }) && document.body.onclick === null
                    ]).join("|");
                })();
            "#
            .to_string()],
            "",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("true:0:1|true:0:1|true:0:1|true:0:1|true|true"),
            "err: {:?}",
            out[0].error
        );
    }

    #[test]
    fn style_class_list_and_dataset_work_on_non_extensible_elements() {
        let doc = html::parse("<html><body></body></html>");
        let (_d, out) = run_with_dom(
            doc,
            vec![r#"
                (function () {
                    var el = Object.preventExtensions(document.createElement("div"));
                    el.style.color = "red"; el.classList.add("a"); el.dataset.kind = "k";
                    return [el.style === el.style, el.classList === el.classList, el.dataset === el.dataset,
                      el.style.color, el.className, el.getAttribute("data-kind")].join("|");
                })();
            "#
            .to_string()],
            "",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|true|true|red|a|k"),
            "err: {:?}",
            out[0].error
        );
    }

    #[test]
    fn element_members_refuse_receivers_of_other_interfaces() {
        let doc = html::parse("<html><body></body></html>");
        let (_d, out) = run_with_dom(
            doc,
            vec![r#"
                (function () {
                    function refuses(f) { try { f(); return false; } catch (e) { return e instanceof TypeError; } }
                    function get(proto, name, o) { return Object.getOwnPropertyDescriptor(proto, name).get.call(o); }
                    var text = document.createTextNode("x"), div = document.createElement("div");
                    var input = document.createElement("input"), sent = 0;
                    input.type = "number"; div.value = "1"; input.value = "1";
                    document.body.addEventListener("submit", function () { sent++; });
                    return [
                      refuses(function () { Element.prototype.getBoundingClientRect.call(text); }),
                      refuses(function () { get(Element.prototype, "classList", text); }),
                      refuses(function () { get(Element.prototype, "clientWidth", document); }),
                      refuses(function () { HTMLInputElement.prototype.stepUp.call(div); }) && div.value === "1",
                      refuses(function () { HTMLFormElement.prototype.requestSubmit.call(document.body.appendChild(div)); }) && sent === 0,
                      refuses(function () { EventTarget.prototype.addEventListener.call({}, "a", function () {}); }),
                      ["focus", "blur", "scrollIntoView", "checkVisibility"].filter(function (name) {
                        return !refuses(function () { Element.prototype[name].call(text); });
                      }).join(),
                      refuses(function () { HTMLInputElement.prototype.setSelectionRange.call(div, 0, 1); }) && !("selectionStart" in div),
                      (HTMLInputElement.prototype.stepUp.call(input), input.value)
                    ].join("|");
                })();
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|true|true|true|true|true||true|2"),
            "err: {:?}",
            out[0].error
        );
    }

    #[test]
    fn listener_identity_includes_type_and_capture_and_preserves_insertion_order() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const target = new EventTarget(), log = [];
            const first = () => log.push("a");
            const second = () => log.push("b");
            target.addEventListener("x", first);
            target.addEventListener("x", first, {once:true});
            target.addEventListener("x", second);
            target.addEventListener("x", first, true);
            target.addEventListener("y", first);
            target.dispatchEvent(new Event("x"));
            target.dispatchEvent(new Event("x"));
            target.removeEventListener("x", first);
            target.addEventListener("x", first);
            target.dispatchEvent(new Event("x"));
            target.dispatchEvent(new Event("y"));
            log.join("")
        "#,
        );
        assert_eq!(out.error, None);
        assert_eq!(out.value.as_deref(), Some("aabaababaa"));
    }

    #[test]
    fn event_dispatch_handles_listener_replacement_and_passive_cancelation() {
        let out = env_eval(
            "https://example.test/",
            r#"
            let t=new EventTarget(), seen=[];
            const last=()=>seen.push("last");
            t.addEventListener("x", e=>{
                t.removeEventListener("x",last);
                t.addEventListener("x",last);
                e.preventDefault(); e.returnValue=false;
                seen.push(e.defaultPrevented);
                t.dispatchEvent(new Event("x"));
            },{once:true,passive:true});
            t.addEventListener("x",last);
            seen.push(t.dispatchEvent(new Event("x",{cancelable:true})));
            t.dispatchEvent(new Event("x"));
            seen.join("|")
        "#,
        );
        assert_eq!(out.error, None);
        assert_eq!(out.value.as_deref(), Some("false|last|true|last"));
    }

    #[test]
    fn load_path_stops_at_document_without_hiding_window_load_or_image_error() {
        let out = env_eval(
            "https://example.test/",
            r#"
            let img = document.createElement("img"), log = [];
            document.body.appendChild(img);
            window.addEventListener("load", () => log.push("window"), true);
            document.addEventListener("load", e => {
                log.push(e.target === img ? "image" : "document",
                         e.composedPath().at(-1) === document);
            }, true);
            window.addEventListener("error", () => log.push("error"), true);
            img.dispatchEvent(new Event("load"));
            document.dispatchEvent(new Event("load", {bubbles: true}));
            window.dispatchEvent(new Event("load"));
            img.dispatchEvent(new Event("error"));
            log.join("|")
        "#,
        );
        assert_eq!(out.error, None);
        assert_eq!(
            out.value.as_deref(),
            Some("image|true|document|true|window|error")
        );
    }

    #[test]
    fn detached_event_path_is_scoped_snapshotted_and_cleared() {
        let out = env_eval(
            "https://example.test/",
            r#"
            let p=document.createElement("div"), c=document.createElement("span"), log=[];
            p.appendChild(c);
            document.addEventListener("probe",()=>log.push("document"),true);
            p.addEventListener("probe",e=>{log.push(e.eventPhase); c.remove();},true);
            c.addEventListener("probe",e=>{
                let path=e.composedPath();
                log.push(path[0]===c,path[1]===p,path.length);
                path.pop();
            });
            p.addEventListener("probe",e=>log.push(e.eventPhase,e.composedPath().length));
            let e=new Event("probe",{bubbles:true});
            c.dispatchEvent(e);
            log.push(e.eventPhase,e.currentTarget===null,e.composedPath().length);
            log.join("|")
        "#,
        );
        assert_eq!(out.error, None);
        assert_eq!(out.value.as_deref(), Some("1|true|true|2|3|2|0|true|0"));
    }

    #[test]
    fn event_abort_composition_preserves_first_reason_and_removes_listener() {
        let out = env_eval(
            "https://example.test/",
            r#"
            let a=new AbortController(), b=new AbortController(), t=new EventTarget(), seen=[];
            let signal=AbortSignal.any(new Set([a.signal,b.signal]));
            seen.push(signal instanceof EventTarget,signal.aborted);
            t.addEventListener("ping",()=>seen.push("ping"),{signal});
            t.dispatchEvent(new Event("ping"));
            const reason={id:1};
            b.abort(reason); a.abort("ignored");
            t.dispatchEvent(new Event("ping"));
            try {signal.throwIfAborted()}catch(e){seen.push(e===reason)}
            seen.push(AbortSignal.any([b.signal]).reason===reason);
            seen.join("|")
        "#,
        );
        assert_eq!(out.error, None);
        assert_eq!(out.value.as_deref(), Some("true|false|ping|true|true"));
    }

    #[test]
    fn event_constructor_props_and_prevent_default() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var e = new Event("x", { bubbles: true, cancelable: true });
                var ok = e.type === "x" && e.bubbles === true && e.cancelable === true &&
                         e.composed === false && e.defaultPrevented === false &&
                         e.eventPhase === 0 && e.target === null && e.isTrusted === false &&
                         e.returnValue === true && typeof e.timeStamp === "number" &&
                         Event.NONE === 0 && Event.CAPTURING_PHASE === 1 &&
                         Event.AT_TARGET === 2 && Event.BUBBLING_PHASE === 3;
                e.preventDefault();
                [ok, e.defaultPrevented, e.returnValue].join(",")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true,true,false"));
    }

    #[test]
    fn custom_event_detail() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var e = new CustomEvent("y", { detail: 42 });
                [e.detail === 42, e instanceof Event, e instanceof CustomEvent].join(",")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true,true,true"));
    }

    #[test]
    fn mouse_derived_events_preserve_fractional_coordinates() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                const init = { clientX: -0.333333333333, clientY: 0.444444444444,
                    screenX: 1.125, screenY: -2.25, pageX: 3, offsetY: 12 };
                const events = [new PointerEvent("pointerdown", init),
                    new PointerEvent("click", init), new MouseEvent("mousemove", init),
                    new DragEvent("drag", init), new WheelEvent("wheel", init)];
                const legacy = document.createEvent("MouseEvents");
                legacy.initMouseEvent("mousemove", true, true, null, 0, init.screenX, init.screenY,
                    init.clientX, init.clientY);
                events.push(legacy);
                events.every(e => e.clientX === init.clientX && e.clientY === init.clientY &&
                    e.x === e.clientX && e.y === e.clientY && e.screenX === init.screenX &&
                    e.screenY === init.screenY && e.pageX === e.x && e.pageY === e.y &&
                    e.offsetX === e.x && e.offsetY === e.y)
            "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].value.as_deref(), Some("true"), "{:?}", out[0]);
    }

    #[test]
    fn mouse_event_init_and_instanceof_chain() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var e = new MouseEvent("click", { clientX: 5 });
                [e.clientX === 5, e instanceof MouseEvent, e instanceof UIEvent,
                 e instanceof Event].join(",")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true,true,true,true"));
    }

    #[test]
    fn ui_event_view_wrong_type_throws() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var threw = false;
                try { new UIEvent("x", { view: 7 }); } catch (e) { threw = (e instanceof TypeError); }
                threw
            "#.to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true"));
    }

    #[test]
    fn create_event_init_and_dispatch_fires_listener() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var ev = document.createEvent("Event");
                var preType = ev.type;
                ev.initEvent("ping", true, true);
                var fired = 0;
                document.addEventListener("ping", function () { fired++; });
                var ret = document.dispatchEvent(ev);
                [preType === "", ev.type === "ping", fired, ret,
                 ev instanceof Event].join(",")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true,true,1,true,true"));
    }

    #[test]
    fn desktop_touch_detection_preserves_synthetic_listeners() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const root = document.documentElement;
            const handlers = ["ontouchstart", "ontouchmove", "ontouchend", "ontouchcancel"];
            const advertised = [window, document, root].some(t => handlers.some(h => h in t));
            let received = 0;
            root.addEventListener("touchstart", () => received++);
            root.dispatchEvent(new TouchEvent("touchstart"));
            [navigator.maxTouchPoints, advertised, received, "onwheel" in root].join("|")
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("0|false|1|true"));
    }

    #[test]
    fn global_handlers_are_accessors_with_independent_callbacks() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                const owners = [window, Document.prototype, HTMLElement.prototype, SVGElement.prototype];
                const accessors = owners.every(owner => {
                    const d = Object.getOwnPropertyDescriptor(owner, "onabort");
                    return typeof d.get === "function" && typeof d.set === "function" && d.enumerable;
                });
                const targets = [window, document, document.createElement("meta"),
                    document.createElementNS("http://www.w3.org/2000/svg", "g")];
                let calls = 0;
                const handlers = targets.map(target => e => {
                    if (e.currentTarget === target) calls++;
                });
                const defaults = targets.every(target => target.onabort === null);
                targets.forEach((target, i) => target.onabort = handlers[i]);
                const assigned = targets.every((target, i) => target.onabort === handlers[i]);
                for (const target of targets) {
                    target.dispatchEvent(new Event("abort"));
                    target.onabort = null;
                    target.dispatchEvent(new Event("abort"));
                }
                [accessors, "onabort" in Element.prototype, "onclick" in Node.prototype,
                    defaults, assigned, calls].join("|")
            "#.into()],
            "https://example.com/",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|false|false|true|true|4"),
            "{:?}",
            out[0]
        );
    }

    #[test]
    fn webkit_prefixed_event_handlers_use_prefixed_event_types() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var div = document.createElement("div");
                var hits = [];
                var lower = false;
                var upper = false;
                div.addEventListener("webkitAnimationStart", function () { hits.push("listener"); });
                div.addEventListener("webkitanimationstart", function () { lower = true; });
                div.addEventListener("WEBKITANIMATIONSTART", function () { upper = true; });
                var initial = [
                    div.onanimationstart === null,
                    div.onwebkitanimationstart === null
                ].join("|");
                div.onanimationstart = function () { hits.push("unprefixed"); };
                div.onwebkitanimationstart = function () { hits.push("prefixed"); };
                var distinct = div.onanimationstart !== div.onwebkitanimationstart;
                div.dispatchEvent(new AnimationEvent("webkitAnimationStart"));
                div.dispatchEvent(new AnimationEvent("animationstart"));
                [
                    initial,
                    distinct,
                    hits.join("|"),
                    lower,
                    upper,
                    window.onwebkittransitionend === null,
                    document.onwebkitanimationend === null
                ].join(",")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|true,true,listener|prefixed|unprefixed,false,false,true,true")
        );
    }

    #[test]
    fn dispatch_event_rejects_invalid_and_active_events() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var invalidType = false;
                try { document.dispatchEvent(null); }
                catch (e) { invalidType = e instanceof TypeError; }
                var plainObjectType = false;
                try { document.dispatchEvent({ type: "ping" }); }
                catch (e) { plainObjectType = e instanceof TypeError; }

                var uninitialized = document.createEvent("Event");
                var invalidState = false;
                try { document.dispatchEvent(uninitialized); }
                catch (e) { invalidState = e.name === "InvalidStateError"; }

                var target = document.createElement("div");
                var event = new Event("ping");
                var nestedInvalidState = false;
                target.addEventListener("ping", function () {
                    try { target.dispatchEvent(event); }
                    catch (e) { nestedInvalidState = e.name === "InvalidStateError"; }
                });
                var first = target.dispatchEvent(event);
                var second = target.dispatchEvent(event);
                [invalidType, plainObjectType, invalidState, nestedInvalidState,
                 first, second].join(",")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true,true,true,true,true,true")
        );
    }

    #[test]
    fn dispatch_event_returns_false_only_when_canceled() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var target = document.createElement("div");
                target.addEventListener("cancel", function (event) { event.preventDefault(); });
                var uncancelable = target.dispatchEvent(new Event("cancel"));
                var canceled = target.dispatchEvent(new Event("cancel", { cancelable: true }));
                [uncancelable, canceled].join(",")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true,false"));
    }

    #[test]
    fn create_event_unknown_throws_not_supported() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var name = "";
                try { document.createEvent("nope"); }
                catch (e) { name = e.name; }
                name
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("NotSupportedError"));
    }

    #[test]
    fn create_event_prototype_matches_interface() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                [Object.getPrototypeOf(document.createEvent("Event")) === Event.prototype,
                 Object.getPrototypeOf(document.createEvent("mouseevent")) === MouseEvent.prototype,
                 Object.getPrototypeOf(document.createEvent("HTMLEvents")) === Event.prototype,
                 Object.getPrototypeOf(document.createEvent("CustomEvent")) === CustomEvent.prototype].join(",")
            "#.to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true,true,true,true"));
    }

    #[test]
    fn bubbling_event_reaches_ancestor_listener() {
        // A bubbling event dispatched on a child element must reach a listener on an ancestor.
        let (mut doc, body) = doc_with_body("");
        let parent = doc.append_element(body, "div");
        let child = doc.append_element(parent, "span");
        if let dom::NodeData::Element(e) = &mut doc.get_mut(parent).data {
            e.attrs.insert("id".to_string(), "par".to_string());
        }
        if let dom::NodeData::Element(e) = &mut doc.get_mut(child).data {
            e.attrs.insert("id".to_string(), "kid".to_string());
        }
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var par = document.getElementById("par");
                var kid = document.getElementById("kid");
                var hits = [];
                par.addEventListener("boom", function (e) {
                    hits.push("par:" + e.eventPhase + ":" + (e.currentTarget === par) + ":" + (e.target === kid));
                });
                var ev = new Event("boom", { bubbles: true });
                kid.dispatchEvent(ev);
                hits.join("|")
            "#.to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        // ancestor handler ran in bubble phase (3), currentTarget=parent, target=child.
        assert_eq!(out[0].value.as_deref(), Some("par:3:true:true"));
    }

    #[test]
    fn capture_listener_runs_in_capture_phase() {
        let (mut doc, body) = doc_with_body("");
        let child = doc.append_element(body, "div");
        if let dom::NodeData::Element(e) = &mut doc.get_mut(child).data {
            e.attrs.insert("id".to_string(), "c".to_string());
        }
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var c = document.getElementById("c");
                var phase = -1;
                document.addEventListener("zap", function (e) { phase = e.eventPhase; }, true);
                c.dispatchEvent(new Event("zap", { bubbles: true }));
                phase
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        // document's capture listener fires during the capture phase (1).
        assert_eq!(out[0].value.as_deref(), Some("1"));
    }

    #[test]
    fn stop_propagation_blocks_ancestors() {
        let (mut doc, body) = doc_with_body("");
        let parent = doc.append_element(body, "div");
        let child = doc.append_element(parent, "span");
        if let dom::NodeData::Element(e) = &mut doc.get_mut(parent).data {
            e.attrs.insert("id".to_string(), "p".to_string());
        }
        if let dom::NodeData::Element(e) = &mut doc.get_mut(child).data {
            e.attrs.insert("id".to_string(), "k".to_string());
        }
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var p = document.getElementById("p");
                var k = document.getElementById("k");
                var reached = 0;
                k.addEventListener("t", function (e) { e.stopPropagation(); });
                p.addEventListener("t", function () { reached++; });
                k.dispatchEvent(new Event("t", { bubbles: true }));
                reached
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("0"));
    }

    #[test]
    fn document_lookup_follows_tree_order_and_qualified_names() {
        let (doc, _) = doc_with_body("lookup");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                const body = document.body;
                const foreign = document.createElementNS("urn:other", "body");
                document.documentElement.insertBefore(foreign, body);
                const section = document.createElement("section");
                const first = document.createElement("p");
                const second = document.createElement("p");
                first.id = second.id = "café";
                first.appendChild(document.createTextNode("a🌱"));
                section.appendChild(first);
                body.appendChild(section);
                body.appendChild(second);
                const found = document.getElementById("café");
                const initial = found.textContent;
                first.appendChild(document.createComment("skip"));
                first.appendChild(document.createTextNode("b"));
                body.removeChild(section);
                [document.body === body, found === first, initial, found.textContent,
                 document.getElementById("café") === second].join("|")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true|true|a🌱|a🌱b|true"));
    }

    #[test]
    fn get_element_by_id_text_content_mutation_is_visible() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let html = doc.append_element(root, "html");
        let body = doc.append_element(html, "body");
        let p = doc.append_element(body, "p");
        doc.get_mut(p).data = match doc.get(p).data.clone() {
            dom::NodeData::Element(mut e) => {
                e.attrs.insert("id".to_string(), "t".to_string());
                dom::NodeData::Element(e)
            }
            other => other,
        };
        doc.append_child(p, dom::NodeData::Text("old".to_string()));

        let (doc, out) = run_with_dom(
            doc,
            vec![r#"document.getElementById("t").textContent = "new""#.to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(text_content(&doc, p), "new");
    }

    #[test]
    fn canvas_clip_preserves_destination_during_copy_and_xor() {
        const GREEN: [u8; 4] = [0, 255, 0, 255];
        const RED: [u8; 4] = [255, 0, 0, 255];
        const CLEAR: [u8; 4] = [0; 4];
        for (mode, inside) in [("copy", [RED, CLEAR]), ("xor", [CLEAR, GREEN])] {
            let js = r#"
                const ctx = document.querySelector('canvas').getContext('2d');
                ctx.fillStyle = 'lime';
                ctx.fillRect(0,0,4,1);
                ctx.save();
                ctx.globalCompositeOperation = 'MODE';
                ctx.globalCompositeOperation = 'invalid';
                ctx.rect(1,0,2,1);
                ctx.clip();
                ctx.fillStyle = 'red';
                ctx.fillRect(0,0,2,1);
                ctx.restore();
                const data = ctx.getImageData(0,0,4,1).data;
                JSON.stringify([ctx.globalCompositeOperation, Array.from(data), hostTestBridge.__canvasLists()]);
            "#
            .replace("MODE", mode);
            let (_, out) = run_with_dom(
                html::parse("<canvas width='4' height='1'></canvas>"),
                vec![js],
                "https://example.com/",
            );
            assert_eq!(out[0].error, None, "{out:?}");
            let result: serde_json::Value =
                serde_json::from_str(out[0].value.as_deref().unwrap()).unwrap();
            assert_eq!(result[0], "source-over");
            let expected = [GREEN, inside[0], inside[1], GREEN].concat();
            assert_eq!(result[1], serde_json::json!(expected), "{mode} readback");
            let lists = paint::canvas::parse_canvas_lists(&result[2].to_string());
            let image = paint::canvas::rasterize_canvas(&lists[0], None, &HashMap::new());
            assert_eq!(image.rgba, expected, "{mode} frame");
        }
    }

    /// A <canvas> drawImage/clip/dashed-stroke/putImageData records the expected display-list
    /// commands (the engine rasterizes these; tested in the engine crate).
    #[test]
    fn canvas_records_draw_image_clip_dash_putimagedata() {
        let (mut doc, body) = doc_with_body("");
        let cv = doc.append_element(body, "canvas");
        if let dom::NodeData::Element(e) = &mut doc.get_mut(cv).data {
            e.attrs.insert("width".to_string(), "100".to_string());
            e.attrs.insert("height".to_string(), "100".to_string());
        }
        let img = doc.append_element(body, "img");
        if let dom::NodeData::Element(e) = &mut doc.get_mut(img).data {
            e.attrs.insert("id".to_string(), "src".to_string());
        }
        let src = r#"
            var c = document.querySelector('canvas');
            var ctx = c.getContext('2d');
            // clip to a rect, then fill (the fill command should carry the clip).
            ctx.beginPath(); ctx.rect(10, 10, 30, 30); ctx.clip();
            ctx.fillStyle = '#ff0000'; ctx.fillRect(0, 0, 100, 100);
            // dashed stroke
            ctx.setLineDash([5, 5]);
            ctx.beginPath(); ctx.moveTo(0, 50); ctx.lineTo(100, 50); ctx.stroke();
            // drawImage of the <img> by ref
            var im = document.getElementById('src');
            ctx.drawImage(im, 0, 0, 20, 20);
            // putImageData of a 2x2 block
            var id = ctx.createImageData(2, 2);
            for (var i = 0; i < id.data.length; i += 4) { id.data[i] = 255; id.data[i+3] = 255; }
            ctx.putImageData(id, 5, 5);
            JSON.stringify((hostTestBridge.__canvasLists||function(){return[]})());
        "#;
        let (_doc, out) = run_with_dom(doc, vec![src.to_string()], "https://example.com/");
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        let json = out[0].value.clone().unwrap_or_default();
        assert!(
            json.contains("\"op\":\"fillRect\"") && json.contains("\"clip\""),
            "no clipped fill: {json}"
        );
        assert!(json.contains("\"dash\""), "no dash on stroke: {json}");
        assert!(
            json.contains("\"op\":\"drawImage\""),
            "no drawImage cmd: {json}"
        );
        assert!(
            json.contains("\"op\":\"putImageData\""),
            "no putImageData cmd: {json}"
        );
        assert!(!json.contains("getLineDash")); // sanity: no leaked fn names
    }

    /// getLineDash mirrors setLineDash; lineDashOffset round-trips; getImageData returns the engine
    /// pixels pushed via set_canvas_pixels (the round-trip).
    #[test]
    fn canvas_path2d_reuses_geometry_without_replacing_current_path() {
        let src = r#"
            const c = document.querySelector('canvas').getContext('2d');
            c.rect(0, 0, 1, 1);
            const p = new Path2D();
            p.moveTo(1, 2); p.lineTo(3, 4); p.closePath();
            const copy = new Path2D(p);
            p.rect(5, 6, 7, 8);
            const combined = new Path2D('M0 0 L2 1');
            combined.addPath(copy, {e: 10});
            c.translate(2, 3);
            c.stroke(combined);
            c.fill(copy);
            c.clip(p);
            c.fill();
            JSON.stringify(hostTestBridge.__canvasLists());
        "#;
        let (_, out) = run_with_dom(
            html::parse("<canvas></canvas>"),
            vec![src.into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{out:?}");
        let list = out[0].value.as_deref().unwrap();
        for expected in [
            r#""polylines":[[2,3,4,4],[13,5,15,7,13,5]]"#,
            r#""polygons":[[3,5,5,7,3,5]]"#,
            r#""polygons":[[0,0,1,0,1,1,0,1,0,0]]"#,
            r#""clip":[3,5,11,12]"#,
        ] {
            assert!(list.contains(expected), "{list}");
        }
    }

    #[test]
    fn canvas_round_rect_keeps_a_closed_outline_and_a_separate_current_point() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const c=new OffscreenCanvas(100,50).getContext('2d');
            c.translate(2,3);
            c.moveTo(3,4);
            c.roundRect(10,20,100,50,[new DOMPoint(40,20),0,{x:10,y:5},0]);
            c.fill();
            c.lineTo(11,21);
            c.stroke();
            const [old,outline,tail]=c.__list[1].polylines;
            const p=new Path2D();
            p.roundRect(100,50,-100,-50,40);
            p.lineTo(99,49);
            c.stroke(p);
            const [flipped,end]=c.__list[2].polylines;
            [old,outline.slice(0,4),outline.slice(-2),tail,flipped.slice(0,2),end].join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("5,7|52,23,112,23|52,23|12,23,13,24|77,53|102,53,101,52"),
            "{out:?}"
        );
    }

    #[test]
    fn canvas_round_rect_invalid_radii_do_not_change_the_path() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const c=new OffscreenCanvas(100,50).getContext('2d');
            c.moveTo(1,2);
            const errors=[];
            for(const r of [[],[1,2,3,4,5],-1,{x:1,y:-2},[new DOMPoint(-2,3)],0n,{x:0n}]){
                try{c.roundRect(0,0,100,50,r)}catch(e){errors.push(e.name)}
            }
            c.roundRect(Infinity,0,10,10,1);
            c.roundRect(0,0,10,10,[NaN]);
            c.roundRect(0,0,10,10,[{get x(){c.lineTo(3,4);return -Infinity}}]);
            c.lineTo(5,6);c.stroke();
            errors.join(',')+'|'+JSON.stringify(c.__list[0].polylines)
        "#,
        );
        assert_eq!(out.value.as_deref(),Some("RangeError,RangeError,RangeError,RangeError,RangeError,TypeError,TypeError|[[1,2,3,4,5,6]]"),"{out:?}");
    }

    #[test]
    fn canvas_round_rect_rasterizes_corners_and_the_following_round_cap() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const c=new OffscreenCanvas(100,50).getContext('2d');
            const pixel=(x,y)=>c.getImageData(x,y,1,1).data.join(',');
            c.fillStyle='#f00';c.fillRect(0,0,100,50);
            c.fillStyle='#0f0';c.roundRect(0,0,100,50,[{x:40,y:20},0]);c.fill();
            const result=[pixel(1,1),pixel(98,1),pixel(98,48),pixel(1,48)];
            c.beginPath();c.strokeStyle='#0f0';c.lineWidth=450;
            c.save();c.lineCap='round';c.roundRect(150,150,2000,2000,0);
            c.lineTo(160,160);c.stroke();c.restore();
            result.push(pixel(1,1),pixel(98,48),c.lineCap);
            result.join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("255,0,0,255|0,255,0,255|255,0,0,255|0,255,0,255|0,255,0,255|0,255,0,255|butt"),
            "{out:?}"
        );
    }

    #[test]
    fn canvas_round_rect_closing_join_and_degenerate_edges() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const c=new OffscreenCanvas(100,50).getContext('2d');
            c.lineWidth=200;c.strokeStyle='#0f0';c.roundRect(100,50,100,100);c.stroke();
            const pixel=()=>c.getImageData(50,25,1,1).data.join(',');
            const result=[pixel()];
            c.beginPath();c.strokeStyle='#f00';
            c.roundRect(50,25,0,0);c.roundRect(100,25,1000,0);c.stroke();
            result.push(pixel());result.join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("0,255,0,255|0,255,0,255"),
            "{out:?}"
        );
    }

    #[test]
    fn canvas_line_dash_accessors() {
        let (mut doc, body) = doc_with_body("");
        doc.append_element(body, "canvas");
        let src = r#"
            var ctx = document.querySelector('canvas').getContext('2d');
            ctx.setLineDash([4, 2]); ctx.lineDashOffset = 3;
            JSON.stringify({ dash: ctx.getLineDash(), off: ctx.lineDashOffset });
        "#;
        let (_doc, out) = run_with_dom(doc, vec![src.to_string()], "https://example.com/");
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some(r#"{"dash":[4,2],"off":3}"#));
    }

    #[test]
    fn computed_style_display_block_for_div_inline_for_span() {
        let (mut doc, body) = doc_with_body("");
        doc.append_element(body, "div");
        doc.append_element(body, "span");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                "getComputedStyle(document.querySelectorAll('div')[0]).display".to_string(),
                "getComputedStyle(document.querySelectorAll('span')[0]).display".to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("block"));
        assert_eq!(out[1].value.as_deref(), Some("inline"));
    }

    #[test]
    fn computed_grid_gap_aliases_survive_grid_reset() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const box = document.createElement('div');
            document.body.appendChild(box);
            box.style.cssText='display:grid;grid-row-gap:20px;grid-column-gap:10px';
            box.style.grid='auto / auto';
            const s=getComputedStyle(box);
            [s.gridGap,s.gridRowGap,s['grid-column-gap'],s.gap].join("|")
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("20px 10px|20px|10px|20px 10px")
        );
    }

    #[test]
    fn grid_container_query_updates_after_resizing_the_parent() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(doc,vec![r#"
            document.body.innerHTML = '<style>#panel{height:12px}@container (width < 120px){#panel{display:none}}</style><div id="grid" style="display:grid;width:80px"><div style="container-type:inline-size;width:100%"><div id="panel"></div></div></div>';
            var grid=document.getElementById("grid"), panel=document.getElementById("panel");
            var results=[getComputedStyle(panel).display,panel.offsetHeight];
            grid.style.width="160px";
            results.push(panel.offsetHeight,getComputedStyle(panel).display);
            grid.style.width="80px";
            results.push(panel.offsetHeight);
            results.join("|")
        "#.into()], "https://example.com/");
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("none|0|12|block|0"));
    }

    #[test]
    fn computed_grid_item_minimum_skips_contents_ancestors() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(doc,vec![r#"
            document.body.innerHTML = '<div style="display:grid"><div style="display:contents"><div id="child" style="min-width:auto;min-height:auto"></div></div></div>';
            var s=getComputedStyle(document.getElementById("child"));
            [s.minWidth,s.minHeight].join("|")
        "#.into()], "https://example.com/");
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("auto|auto"));
    }

    #[test]
    fn computed_grid_tracks_serialize_as_expanded_used_pixels() {
        let (mut doc, body) = doc_with_body("");
        let grid = doc.append_element(body, "div");
        if let dom::NodeData::Element(element) = &mut doc.get_mut(grid).data {
            element.attrs.insert(
                "style".to_string(),
                "display:grid;width:300px;height:120px;grid-template-columns:repeat(3,1fr);grid-template-rows:1fr 2fr"
                    .to_string(),
            );
        }
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                "var s=getComputedStyle(document.querySelector('div')); [s.gridTemplateColumns,s.gridTemplateRows,s.gridTemplate].join('|')"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("100px 100px 100px|40px 80px|1fr 2fr / repeat(3, 1fr)")
        );
    }

    #[test]
    fn computed_style_inline_color_serializes_rgb() {
        let (mut doc, body) = doc_with_body("");
        let p = doc.append_element(body, "p");
        if let dom::NodeData::Element(e) = &mut doc.get_mut(p).data {
            e.attrs.insert("style".to_string(), "color:red".to_string());
        }
        let (_doc, out) = run_with_dom(
            doc,
            vec!["getComputedStyle(document.querySelectorAll('p')[0]).color".to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("rgb(255, 0, 0)"));
    }

    #[test]
    fn computed_border_shorthands_match_their_longhands() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                const el = document.body.appendChild(document.createElement('div'));
                const cs = getComputedStyle(el);
                el.style.cssText = 'border-bottom:2px solid black';
                const one = [cs.borderBottom, cs.borderTop, cs.border].join('|');
                el.style.cssText = 'border:1px dotted red';
                [one, cs.getPropertyValue('border'), cs.borderStyle].join('|')
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("2px solid rgb(0, 0, 0)|0px none rgb(0, 0, 0)||1px dotted rgb(255, 0, 0)|dotted")
        );
    }

    #[test]
    fn computed_style_get_property_value_font_size_in_px() {
        let (mut doc, body) = doc_with_body("");
        let p = doc.append_element(body, "p");
        if let dom::NodeData::Element(e) = &mut doc.get_mut(p).data {
            e.attrs
                .insert("style".to_string(), "font-size:18px".to_string());
        }
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                "getComputedStyle(document.querySelectorAll('p')[0]).getPropertyValue('font-size')"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("18px"));
    }

    #[test]
    fn checkbox_layout_refresh_reuses_link_until_href_changes() {
        let doc = html::parse(
            r#"<link rel="stylesheet" href="a.css"><body><input type="checkbox"><div></div></body>"#,
        );
        let entry = "https://x/main.js".to_string();
        let script = r#"
            const box = document.querySelector("input");
            const panel = document.querySelector("div");
            const width = () => panel.getBoundingClientRect().width;
            const sizes = [width()];
            for (let i = 0; i < 2; i++) {
                box.click();
                sizes.push(width(), width());
            }
            document.querySelector("link").setAttribute("href", "b.css");
            sizes.push(width());
            console.log(sizes.join(","));
        "#;
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        let fetcher = Box::new(move |url: &str| {
            seen.lock().unwrap().push(url.to_owned());
            let css = match url {
                "https://x/a.css" => "div { width: 30px } input:checked + div { width: 90px }",
                "https://x/b.css" => "div { width: 60px }",
                _ => return None,
            };
            Some((css.to_string(), "text/css".to_string()))
        });
        let (_, out) = run_modules(
            doc,
            "https://x/",
            vec![entry.clone()],
            HashMap::from([(entry, script.to_string())]),
            fetcher,
            no_request(),
            noop_cookie_get(),
            noop_cookie_set(),
        );
        assert_eq!(all_console(&out), ["30,90,90,30,30,60"], "{out:?}");
        assert_eq!(
            &*requests.lock().unwrap(),
            &["https://x/a.css", "https://x/b.css"]
        );
    }

    #[test]
    fn linked_css_reuses_only_successful_active_links_at_the_same_url() {
        let mut doc = html::parse(r#"<link rel="stylesheet" href="a.css"><body></body>"#);
        let link = find_by_tag(&doc, doc.root(), "link").unwrap();
        let requests = Rc::new(RefCell::new(Vec::new()));
        let seen = Rc::clone(&requests);
        let fetcher: Rc<dyn Fn(&str) -> Option<(String, String)>> = Rc::new(move |url| {
            let mut log = seen.borrow_mut();
            log.push(url.to_owned());
            (log.len() > 1).then(|| ("body { color: red }".into(), "text/css".into()))
        });
        let mut cache = LinkedCss::default();
        let mut count = |doc: &dom::Document, base: &str| {
            collect_author_sheets(doc, &fetcher, base, &mut cache).len()
        };
        let base = "https://x/";
        assert_eq!(count(&doc, base), 0);
        assert_eq!(count(&doc, base), 1);
        let body = find_by_tag(&doc, doc.root(), "body").unwrap();
        doc.append_element(body, "div");
        assert_eq!(count(&doc, base), 1);
        if let dom::NodeData::Element(e) = &mut doc.get_mut(link).data {
            e.attrs.insert("href".into(), "b.css".into());
        }
        assert_eq!(count(&doc, base), 1);
        assert_eq!(count(&doc, "https://y/"), 1);
        if let dom::NodeData::Element(e) = &mut doc.get_mut(link).data {
            e.attrs.insert("disabled".into(), String::new());
        }
        assert_eq!(count(&doc, "https://y/"), 0);
        if let dom::NodeData::Element(e) = &mut doc.get_mut(link).data {
            e.attrs.shift_remove("disabled");
        }
        assert_eq!(count(&doc, "https://y/"), 1);
        assert_eq!(
            &*requests.borrow(),
            &[
                "https://x/a.css",
                "https://x/a.css",
                "https://x/b.css",
                "https://y/b.css",
                "https://y/b.css"
            ]
        );
    }

    #[test]
    fn script_styles_include_nested_imports_before_the_owner_and_break_cycles() {
        let doc =
            html::parse(r#"<link rel="stylesheet" href="css/home.css"><body><div></div></body>"#);
        let calls = Rc::new(RefCell::new(Vec::new()));
        let requests = calls.clone();
        let fetcher: Rc<dyn Fn(&str) -> Option<(String, String)>> = Rc::new(move |url| {
            requests.borrow_mut().push(url.to_owned());
            let body = match url {
                "https://example.test/css/home.css" => {
                    r#"@import "base/layout.css"; div {height:30px}"#
                }
                "https://example.test/css/base/layout.css" => {
                    r#"@import "../home.css"; div {width:80px;height:10px}"#
                }
                _ => return None,
            };
            Some((body.to_owned(), "text/css".into()))
        });
        let mut cache = LinkedCss::default();
        let node = find_by_tag(&doc, doc.root(), "div").unwrap();
        for _ in 0..2 {
            let sheets = collect_author_sheets(&doc, &fetcher, "https://example.test/", &mut cache);
            assert_eq!(sheets.len(), 2);
            let styles = style::cascade(&doc, &sheets);
            assert_eq!(styles[&node].width, Some(80.));
            assert_eq!(styles[&node].height, Some(30.));
        }
        assert_eq!(calls.borrow().len(), 2);
    }

    #[test]
    fn author_import_conditions_participate_in_computed_style() {
        let fetcher: Rc<dyn Fn(&str) -> Option<(String, String)>> =
            Rc::new(|_| Some(("p { width: 73px }".into(), "text/css".into())));
        let mut cache = LinkedCss::default();
        for media in ["screen", "print", "screen"] {
            let doc = html::parse(&format!(
                "<style>@import 'size.css' print; @import 'size.css' {media};</style><p>text</p>"
            ));
            let node = find_by_tag(&doc, doc.root(), "p").unwrap();
            let sheets = collect_author_sheets(&doc, &fetcher, "https://example.test/", &mut cache);
            let styles = style::cascade(&doc, &sheets);
            assert_eq!(styles[&node].width, (media == "screen").then_some(73.));
        }
    }

    #[test]
    fn linked_parse_reuses_navigation_rules_with_live_owner_metadata() {
        let base = "https://example.test/";
        let url = "https://example.test/site.css";
        let text = "p{width:12px}";
        let mut sheet = css::parse_with_base(text, url);
        sheet.owner_media = Some("print".into());
        sheet.import_media.push("not all".into());
        sheet.shadow_root = Some(42);
        let rules = sheet.rules.clone();
        let doc = html::parse("<link rel=stylesheet href=site.css media=screen><p>Hello</p>");
        let node = (0..doc.len())
            .map(dom::NodeId)
            .find(|&id| matches!(&doc.get(id).data, dom::NodeData::Element(e) if e.tag == "link"))
            .unwrap();
        let seed = |cache: &mut LinkedCss, mime: &str| {
            cache.seed_link(LinkedStyle {
                node,
                url: url.into(),
                mime: mime.into(),
                text: text.into(),
                parsed: Some(sheet.clone()),
            })
        };
        let fetcher: Rc<dyn Fn(&str) -> Option<(String, String)>> = Rc::new(|url| {
            assert_eq!(url, "https://example.test/other.css");
            Some(("p{width:24px}".into(), "text/css".into()))
        });
        let mut cache = LinkedCss::default();
        seed(&mut cache, "text/css");
        let active = collect_author_sheets(&doc, &fetcher, base, &mut cache);
        assert!(std::sync::Arc::ptr_eq(&active[0].rules, &rules));
        assert_eq!(active[0].owner_media.as_deref(), Some("screen"));
        assert!(active[0].import_media.is_empty());
        assert_eq!(active[0].shadow_root, None);

        let mut rejected = LinkedCss::default();
        seed(&mut rejected, "text/html");
        assert!(collect_author_sheets(&doc, &fetcher, base, &mut rejected).is_empty());
        let mut changed = LinkedCss::default();
        seed(&mut changed, "text/css");
        let other = html::parse("<link rel=stylesheet href=other.css>");
        let fresh = collect_author_sheets(&other, &fetcher, base, &mut changed);
        assert_eq!(fresh[0].rules[0].declarations[0].1, "24px");
    }

    #[test]
    fn author_sheets_reuse_only_matching_ordered_parse_inputs() {
        let fetcher: Rc<dyn Fn(&str) -> Option<(String, String)>> = Rc::new(|_| None);
        let mut cache = LinkedCss::default();
        let mut read = |markup: &str, base: &str| {
            collect_author_sheets(&html::parse(markup), &fetcher, base, &mut cache)
        };
        let base = "https://example.test/";
        let initial = read("<style>p{width:1px}</style><p>one</p>", base);
        let edited = read("<style>p{width:1px}</style><div>two</div>", base);
        assert!(Rc::ptr_eq(&initial, &edited));
        let changed = read("<style>p{width:2px}</style>", base);
        assert!(!Rc::ptr_eq(&edited, &changed));
        let print = "<style media=print>p{width:2px}</style>";
        let media = read(print, base);
        assert_eq!(media[0].owner_media.as_deref(), Some("print"));
        let moved = read(print, "https://example.test/sub/");
        assert_eq!(
            moved[0].rules[0].base_url.as_deref(),
            Some("https://example.test/sub/")
        );
        let pair = read(
            "<style>p{width:1px}</style><style>p{width:2px}</style>",
            base,
        );
        let swapped = read(
            "<style>p{width:2px}</style><style>p{width:1px}</style>",
            base,
        );
        assert!(!Rc::ptr_eq(&pair, &swapped));
        assert!(read("<p>removed</p>", base).is_empty());
    }

    #[test]
    fn linked_stylesheet_cascade_fetches_relative_href_against_document_base() {
        let doc = html::parse(
            r#"<html><head><base href="../assets/"><link rel="stylesheet" href="app.css"></head>
               <body><div class="app"></div></body></html>"#,
        );
        let requests = Rc::new(RefCell::new(Vec::new()));
        let seen = Rc::clone(&requests);
        let fetcher: Rc<dyn Fn(&str) -> Option<(String, String)>> = Rc::new(move |url| {
            seen.borrow_mut().push(url.to_owned());
            (url == "https://example.test/assets/app.css").then(|| {
                (
                    ".app { position: relative; }".to_owned(),
                    "text/css".to_owned(),
                )
            })
        });
        let sheets = collect_author_sheets(
            &doc,
            &fetcher,
            "https://example.test/demo/index.html",
            &mut LinkedCss::default(),
        );
        let styles = style::cascade(&doc, &sheets);
        let app = find_by_tag(&doc, doc.root(), "div").unwrap();
        assert_eq!(styles[&app].position, style::Position::Relative);
        assert_eq!(
            &*requests.borrow(),
            &["https://example.test/assets/app.css"]
        );
    }

    #[test]
    fn computed_style_applies_style_element_rule() {
        // A `<style>` rule `.x{display:flex}` is collected in-Session and applied via the cascade.
        let (mut doc, body) = doc_with_body("");
        // <style> in <head>
        let head = doc.get(doc.get(body).parent.unwrap()).children[0]; // html -> head
        let style_el = doc.append_element(head, "style");
        doc.append_child(
            style_el,
            dom::NodeData::Text(".x{display:flex}".to_string()),
        );
        let d = doc.append_element(body, "div");
        if let dom::NodeData::Element(e) = &mut doc.get_mut(d).data {
            e.attrs.insert("class".to_string(), "x".to_string());
        }
        let (_doc, out) = run_with_dom(
            doc,
            vec!["getComputedStyle(document.querySelectorAll('div')[0]).display".to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("flex"));
    }

    #[test]
    fn typed_values_can_be_constructed_before_property_tests_are_registered() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                const keyword = new CSSKeywordValue('initial');
                const variable = new CSSUnparsedValue([' ', new CSSVariableReferenceValue('--x')]);
                const sum = new CSSMathSum(CSS.px(1), new CSSUnitValue(2, 'em'));
                const turn = new CSSRotate(new CSSUnitValue(45, 'deg'));
                const transform = new CSSTransformValue([new CSSTranslate(CSS.px(1), CSS.px(2)), turn]);
                [keyword instanceof CSSStyleValue, CSS.px(1) instanceof CSSNumericValue,
                    keyword, variable, sum, transform].join('|');
            "#.to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|true|initial| var(--x)|calc(1px + 2em)|translate(1px, 2px) rotate(45deg)")
        );
    }

    #[test]
    fn inline_style_map_shares_the_live_declaration() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                const el = document.createElement('div');
                const map = el.attributeStyleMap;
                map.set('width', CSS.px(12));
                const width = el.style.width;
                el.style.width = '50%';
                const value = map.get('width');
                let invalid = false;
                try { map.set('width', new CSSUnitValue(1, 'deg')) } catch(e) { invalid = e instanceof TypeError; }
                [width, map === el.attributeStyleMap, value instanceof CSSUnitValue,
                    value.value, value.unit, invalid, el.style.width].join('|');
            "#.to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("12px|true|true|50|percent|true|50%")
        );
    }

    #[test]
    fn inline_style_serializes_values_canonically() {
        // The inline CSSStyleDeclaration normalizes numeric tokens (leading zero, negative zero) and
        // `url()` quoting, per the CSSOM "serialize a value" rules.
        let (mut doc, body) = doc_with_body("");
        doc.append_element(body, "div");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var el = document.querySelectorAll('div')[0];
                el.style.top = ".5%";
                el.style.left = "-.1em";
                el.style.right = "-0px";
                el.style.backgroundImage = "url(http://localhost/)";
                [el.style.top, el.style.left, el.style.right, el.style.backgroundImage].join("|");
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some(r#"0.5%|-0.1em|0px|url("http://localhost/")"#)
        );
    }

    #[test]
    fn webkit_transform_writes_the_standard_transform() {
        let (mut doc, body) = doc_with_body("");
        doc.append_element(body, "div");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            var s = document.querySelector('div').style;
            s.webkitTransform = 'translate(-600px, 0px)';
            [s.transform, s.getPropertyValue('-webkit-transform')].join('|');
        "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("translate(-600px, 0px)|translate(-600px, 0px)")
        );
    }

    #[test]
    fn inline_style_serializes_lab_colors_canonically() {
        let (mut doc, body) = doc_with_body("");
        doc.append_element(body, "div");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var el = document.querySelectorAll('div')[0];
                var results = [];
                el.style['color'] = "lab(0 0 0 / 1)";
                results.push(el.style['color']);
                el.style['color'] = "lab(50 40 30 / 0.5)";
                results.push(el.style['color']);
                el.style['color'] = "lab(50% 40% -20% / 50%)";
                results.push(el.style['color']);
                el.style['color'] = "lab(-10 0 0 / 100%)";
                results.push(el.style['color']);
                el.style['color'] = "lab(120 0 0 / 2)";
                results.push(el.style['color']);
                el.style['color'] = "lab(none none none / none)";
                results.push(el.style['color']);
                el.style['color'] = "lab(0, 0, 0)";
                results.push(el.style['color']);
                results.join("|");
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some(
                "lab(0 0 0)|lab(50 40 30 / 0.5)|lab(50 50 -25 / 0.5)|lab(0 0 0)|lab(100 0 0)|lab(none none none / none)|lab(none none none / none)"
            )
        );
    }

    #[test]
    fn webkit_flex_properties_are_true_aliases() {
        let (mut doc, body) = doc_with_body("");
        doc.append_element(body, "div");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var s = document.querySelectorAll('div')[0].style;
                s.setProperty('-webkit-flex', 'inherit');
                var a = [s.getPropertyValue('-webkit-flex'), s.getPropertyValue('flex'), s.cssText];
                s.cssText = '';
                s.setProperty('-webkit-flex-grow', 'inherit');
                a = a.concat([s.getPropertyValue('-webkit-flex-grow'), s.getPropertyValue('flex-grow'), s.cssText]);
                s.cssText = '';
                s.setProperty('-webkit-flex', 'var(--v)');
                a.concat([s.getPropertyValue('flex')]).join('|');
            "#.to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("inherit|inherit|flex: inherit;|inherit|inherit|flex-grow: inherit;|var(--v)")
        );
    }

    #[test]
    fn css_text_properties_reach_computed_style() {
        let (mut doc, body) = doc_with_body("");
        doc.append_element(body, "div");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var e = document.querySelectorAll('div')[0];
                e.style.hyphens = 'auto';
                [e.getAttribute('style'), getComputedStyle(e).hyphens].join('|');
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("hyphens: auto;|auto"));
    }

    #[test]
    fn static_element_inset_resolves_to_auto() {
        // getComputedStyle of a `position: static` element: insets resolve to the computed value;
        // `auto` (the default) stays `auto`.
        let (mut doc, body) = doc_with_body("");
        doc.append_element(body, "div");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var el = document.querySelectorAll('div')[0];
                el.style.cssText = "position: static; top: 5px";
                var cs = getComputedStyle(el);
                [cs.top, cs.left].join("|");
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        // static keeps the computed value (top: 5px) and the unset left as auto.
        assert_eq!(out[0].value.as_deref(), Some("5px|auto"));
    }

    #[test]
    fn css_style_rule_selector_text_roundtrip() {
        // `cssRules[0].selectorText` getter/setter: a valid selector is normalized and re-applied;
        // an invalid one leaves the rule unchanged.
        let (mut doc, body) = doc_with_body("");
        let head = doc.get(doc.get(body).parent.unwrap()).children[0];
        let style_el = doc.append_element(head, "style");
        doc.append_child(
            style_el,
            dom::NodeData::Text(".a { color: red }".to_string()),
        );
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var rule = document.querySelectorAll('style')[0].sheet.cssRules[0];
                var r = [rule.selectorText];
                rule.selectorText = "  span  >  div  ";   // normalized
                r.push(rule.selectorText);
                rule.selectorText = "!!invalid";          // rejected, unchanged
                r.push(rule.selectorText);
                rule.selectorText = ":after";             // pseudo-class -> pseudo-element form
                r.push(rule.selectorText);
                r.join("|");
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some(".a|span > div|span > div|::after")
        );
    }

    #[test]
    fn computed_style_mutating_inline_style_invalidates_cache() {
        // Read once, mutate the inline style, read again -> must reflect the NEW value (the
        // dom_version bump on setAttribute invalidates the cached cascade).
        let (mut doc, body) = doc_with_body("");
        doc.append_element(body, "div");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var el = document.querySelectorAll('div')[0];
                   var before = getComputedStyle(el).color;
                   el.style.color = 'rgb(1, 2, 3)';
                   var after = getComputedStyle(el).color;
                   before + '|' + after"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        // `before` is the inherited default; `after` is the freshly-set inline color.
        let v = out[0].value.as_deref().unwrap();
        assert!(
            v.ends_with("|rgb(1, 2, 3)"),
            "expected new color after mutation, got {v}"
        );
        assert_ne!(
            v, "rgb(1, 2, 3)|rgb(1, 2, 3)",
            "before should differ from after"
        );
    }

    #[test]
    fn computed_style_pseudo_element_argument() {
        // getComputedStyle(el, "::before") reflects the pseudo's cascaded style; an unknown
        // double-colon pseudo yields an empty style; the no-arg form is unchanged.
        let (mut doc, body) = doc_with_body("");
        let head = doc.get(doc.get(body).parent.unwrap()).children[0];
        let style_el = doc.append_element(head, "style");
        doc.append_child(
            style_el,
            dom::NodeData::Text(
                "#x { color: rgb(0, 0, 1) } #x::before { color: red; content: \"x\" }".to_string(),
            ),
        );
        let el = doc.append_element(body, "div");
        if let dom::NodeData::Element(e) = &mut doc.get_mut(el).data {
            e.attrs.insert("id".to_string(), "x".to_string());
        }
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                r#"var el = document.querySelectorAll('div')[0];
                   var b = getComputedStyle(el, "::before");
                   [
                     b.color,                              // pseudo's cascaded color
                     b.content,                            // pseudo's content
                     getComputedStyle(el, ":before").color,// legacy single-colon
                     String(getComputedStyle(el, "::totallynotapseudo").length), // unknown -> empty
                     String(getComputedStyle(el, "before").color === getComputedStyle(el).color), // no-colon -> element
                     getComputedStyle(el).color            // no-arg unchanged
                   ].join("|")"#
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("rgb(255, 0, 0)|\"x\"|rgb(255, 0, 0)|0|true|rgb(0, 0, 1)"),
        );
    }

    #[test]
    fn computed_style_pseudo_is_immutable() {
        // Writing a CSS property on a computed style throws NoModificationAllowedError.
        let (mut doc, body) = doc_with_body("");
        doc.append_element(body, "div");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                r#"var s = getComputedStyle(document.querySelectorAll('div')[0], "::before");
                   try { s.color = "1"; "no-throw"; }
                   catch (e) { e.name; }"#
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("NoModificationAllowedError"));
    }

    #[test]
    fn computed_cursor_defaults_to_auto_and_untracked_transition_is_empty() {
        let (mut doc, body) = doc_with_body("");
        doc.append_element(body, "div");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                "var s = getComputedStyle(document.querySelectorAll('div')[0]); \
                 [s.cursor, s.getPropertyValue('transition')].join(',')"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("auto,"));
    }

    #[test]
    fn computed_style_length_and_item_backed_by_names() {
        let (mut doc, body) = doc_with_body("");
        doc.append_element(body, "div");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                // A computed (resolved) CSSStyleDeclaration is read-only: length/item work, but
                // setProperty throws NoModificationAllowedError (per CSSOM).
                "var s = getComputedStyle(document.querySelectorAll('div')[0]); \
                 var threw = false; try { s.setProperty('color','blue'); } catch (e) { threw = (e.name === 'NoModificationAllowedError'); } \
                 (s.length > 0) && (typeof s.item(0) === 'string') && (s.item(0).length > 0) && threw"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true"));
    }

    #[test]
    fn inline_style_shorthand_margin_expands_and_serializes() {
        let (doc, _) = doc_with_body("");
        let (_d, out) = run_with_dom(
            doc,
            vec![
                "var s = document.createElement('div').style; s.margin = '1px 2px'; \
                 [s.marginTop, s.marginRight, s.marginBottom, s.marginLeft, s.getPropertyValue('margin')].join('|')"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("1px|2px|1px|2px|1px 2px"));
    }

    #[test]
    fn inline_style_all_shorthand_sets_longhands() {
        let (doc, _) = doc_with_body("");
        let (_d, out) = run_with_dom(
            doc,
            vec![
                "var s = document.createElement('div').style; s.cssText = 'all: inherit'; \
                 [s.getPropertyValue('width'), s.getPropertyValue('color'), s.getPropertyValue('all')].join('|')"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("inherit|inherit|inherit"));
    }

    #[test]
    fn inline_style_flex_shorthand_serializes() {
        let (doc, _) = doc_with_body("");
        let (_d, out) = run_with_dom(
            doc,
            vec![
                // flex: 0 -> grow 0, shrink 1, basis 0%; cssText collapses to the flex shorthand.
                "var s = document.createElement('div').style; s.cssText = 'flex: 0'; s.cssText"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("flex: 0 1 0%;"));
    }

    #[test]
    fn huge_css_value_round_trips_within_runtime_budget() {
        // Regression for grid-template-columns-crash.html: repeated flattening of the growing
        // result used to hang the engine. Keep the full 40,000-token fixture and check every
        // byte returned by the real CSS setter/getter. run_with_dom already enforces the runtime
        // deadline; a separate four-second wall-clock assertion was flaky on Intel macOS debug
        // runners and cannot establish algorithmic complexity. Build the fixture outside JS so
        // its string appends don't consume that deadline.
        let value: String = (0..40000)
            .map(|i| format!(" repeat(1000, {i}px)"))
            .collect();
        let (doc, _) = doc_with_body("");
        let (_d, out) = run_with_dom(
            doc,
            vec![format!(
                "var v={value:?}; \
                 document.body.style.gridTemplateColumns=v; \
                 document.body.style.gridTemplateColumns"
            )],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some(value.trim()));
    }

    #[test]
    fn inline_style_cached_reads_follow_attribute_changes_and_mutations() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                var el = document.createElement('div'), s = el.style;
                function check(ok, message) { if (!ok) throw new Error(message); }
                var observer = new MutationObserver(function () {});
                observer.observe(el, {attributes: true, attributeOldValue: true});
                s.color = 'red';
                check(s.color === 'red', 'setter/getter');
                check(observer.takeRecords().length === 1, 'first setter writes');
                s.color = 'red';
                s.setProperty('not-a-property', 'invalid');
                check(observer.takeRecords().length === 0, 'no-op setters do not write');
                s.color = 'blue';
                check(s.color === 'blue' && el.getAttribute('style') === 'color: blue;',
                      'setter must not mutate cached comparison state');
                check(observer.takeRecords().length === 1, 'changed setter writes');
                el.setAttribute('style', 'color: green !important; margin: 1px 2px');
                check(s.color === 'green' && s.getPropertyPriority('color') === 'important',
                      'external attribute replacement');
                check(s.marginLeft === '2px', 'external shorthand expansion');
                check(s.removeProperty('color') === 'green' && s.color === '', 'remove property');
                el.removeAttribute('style');
                check(s.length === 0 && s.marginLeft === '', 'external attribute removal');
                s.cssText = 'padding: 3px; color: red';
                check(s.paddingTop === '3px' && s.color === 'red', 'cssText replaces cache');
                observer.takeRecords();
                s.cssText = s.cssText;
                check(observer.takeRecords().length === 1, 'equal cssText still writes');
                observer.disconnect();
                'ok'
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("ok"));
    }

    #[test]
    fn inline_style_overflow_collapses_to_shorthand() {
        let (doc, _) = doc_with_body("");
        let (_d, out) = run_with_dom(
            doc,
            vec!["var s = document.createElement('div').style; \
                 s.cssText = 'overflow-x: initial; overflow-y: initial'; s.cssText"
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("overflow: initial;"));
    }

    #[test]
    fn inline_style_escaped_custom_property_roundtrips() {
        let (doc, _) = doc_with_body("");
        let (_d, out) = run_with_dom(
            doc,
            vec![
                // `--a\;b` (escaped semicolon) is one custom property; the name unescapes for the
                // indexed getter and re-escapes on cssText serialization.
                "var e = document.createElement('span'); e.style = '--a\\\\;b: value'; \
                 [e.style.length, e.style[0], e.style.getPropertyValue('--a;b'), e.style.cssText].join('|')"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("1|--a;b|value|--a\\;b: value;")
        );
    }

    #[test]
    fn media_list_append_and_delete_medium() {
        let (doc, _) = doc_with_body("");
        let (_d, out) = run_with_dom(
            doc,
            vec!["var sheet = new CSSStyleSheet(); var m = sheet.media; \
                 m.appendMedium('screen'); m.appendMedium('print'); var a = m.mediaText; \
                 m.deleteMedium('screen'); [a, m.mediaText, m.length, m.item(0)].join('|')"
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("screen, print|print|1|print"));
    }

    #[test]
    fn nth_child_selector_serializes_canonically() {
        let (doc, _) = doc_with_body("");
        let (_d, out) = run_with_dom(
            doc,
            vec![
                "var ss = new CSSStyleSheet(); ss.insertRule(':nth-child(  3n - 0){color:red}'); \
                 var a = ss.cssRules[0].selectorText; \
                 ss.insertRule(':nth-child(even){color:red}', 1); \
                 [a, ss.cssRules[1].selectorText].join('|')"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some(":nth-child(3n)|:nth-child(2n)")
        );
    }

    #[test]
    fn page_rule_selector_text_and_style() {
        let (doc, _) = doc_with_body("");
        let (_d, out) = run_with_dom(
            doc,
            vec![
                "var ss = new CSSStyleSheet(); ss.insertRule('@page :left { margin: 1px; }'); \
                 var r = ss.cssRules[0]; \
                 [r.type, r.selectorText, r.style.getPropertyValue('margin-top'), r.cssText].join('|')"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("6|:left|1px|@page :left { margin: 1px; }")
        );
    }

    #[test]
    fn constructed_stylesheet_replace_sync() {
        // `new CSSStyleSheet()` then replaceSync(".a{color:red}") -> one rule. @import is stripped.
        let (doc, _) = doc_with_body("");
        let (_d, out) = run_with_dom(
            doc,
            vec![
                "var ss = new CSSStyleSheet(); ss.replaceSync('.a{color:red}'); \
                 var n1 = ss.cssRules.length; \
                 ss.replaceSync('@import url(x.css); .b{color:blue}'); \
                 [n1, ss.cssRules.length, ss.cssRules[0].selectorText].join('|')"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("1|1|.b"));
    }

    #[test]
    fn replace_sync_on_regular_sheet_throws_not_allowed() {
        // replaceSync on a <style>'s live (non-constructed) sheet throws NotAllowedError.
        let (mut doc, body) = doc_with_body("");
        let style = doc.append_element(body, "style");
        doc.append_child(style, dom::NodeData::Text(".a { color: red }".to_string()));
        let (_d, out) = run_with_dom(
            doc,
            vec!["var s = document.querySelector('style').sheet; \
                 var name = ''; try { s.replaceSync('.b{color:blue}'); name = 'no-throw'; } \
                 catch (e) { name = e.name; } name"
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("NotAllowedError"));
    }

    #[test]
    fn constructed_sheet_insert_import_throws_syntax_error() {
        let (doc, _) = doc_with_body("");
        let (_d, out) = run_with_dom(
            doc,
            vec![
                "var name = ''; try { (new CSSStyleSheet()).insertRule('@import url(x.css)'); name = 'no-throw'; } \
                 catch (e) { name = e.name; } name"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("SyntaxError"));
    }

    #[test]
    fn adopted_stylesheets_accepts_constructed_and_document_sheets() {
        // Setting document.adoptedStyleSheets to a constructed sheet works; a same-document
        // non-constructed (live <style>) sheet is also accepted (csswg-drafts #10013, tentative).
        let (mut doc, body) = doc_with_body("");
        let style = doc.append_element(body, "style");
        doc.append_child(style, dom::NodeData::Text(".a { color: red }".to_string()));
        let (_d, out) = run_with_dom(
            doc,
            vec![
                "var c = new CSSStyleSheet(); c.replaceSync('.a{color:red}'); \
                 document.adoptedStyleSheets = [c]; \
                 var okLen = document.adoptedStyleSheets.length; \
                 var same = document.adoptedStyleSheets[0] === c; \
                 var reg = document.querySelector('style').sheet; \
                 var name = ''; try { document.adoptedStyleSheets = [reg]; name = 'no-throw'; } \
                 catch (e) { name = e.name; } \
                 [okLen, same, name].join('|')"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("1|true|no-throw"));
    }

    #[test]
    fn inline_style_custom_property_roundtrips() {
        let (doc, _) = doc_with_body("");
        let (_d, out) = run_with_dom(
            doc,
            vec![
                "var s = document.createElement('div').style; s.setProperty('--x', '5px'); \
                 [s.getPropertyValue('--x'), s.cssText].join('|')"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("5px|--x: 5px;"));
    }

    #[test]
    fn computed_style_reflects_inline_custom_property() {
        let (doc, _) = doc_with_body("");
        let (_d, out) = run_with_dom(
            doc,
            vec![
                "var d = document.createElement('div'); document.body.appendChild(d); \
                 d.style.setProperty('--my', '42px'); \
                 getComputedStyle(d).getPropertyValue('--my')"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("42px"));
    }

    #[test]
    fn inline_style_removeproperty_shorthand_removes_longhands() {
        let (doc, _) = doc_with_body("");
        let (_d, out) = run_with_dom(
            doc,
            vec![
                "var s = document.createElement('div').style; s.margin = '1px 2px 3px 4px'; \
                 s.removeProperty('margin'); \
                 [s.getPropertyValue('margin-top'), s.length].join('|')"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("|0"));
    }

    #[test]
    fn document_element_children_are_live_and_skip_non_elements() {
        let doc = html::parse("<!doctype html><!--before--><html><body></body></html><!--after-->");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                const root = document.documentElement;
                const list = document.children;
                const other = document.implementation.createHTMLDocument("");
                const checks = [
                    list === document.children, list instanceof HTMLCollection,
                    Array.from(list)[0] === root, list.length === 1,
                    document.childElementCount === 1,
                    document.firstElementChild === root, document.lastElementChild === root,
                    document.firstChild === document.doctype,
                    other.children[0] === other.documentElement,
                    other.children !== list
                ];
                root.remove();
                checks.push(list.length === 0, document.childElementCount === 0,
                    document.firstElementChild === null, document.lastElementChild === null,
                    other.children.length === 1);
                checks.every(Boolean)
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true"));
    }

    #[test]
    fn document_title_returns_title_text() {
        let (doc, _) = doc_with_body("My Page");
        let (_doc, out) = run_with_dom(
            doc,
            vec!["document.title".to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("My Page"));
    }

    #[test]
    fn document_title_collapses_ascii_whitespace_without_changing_title_text() {
        let raw = "\n  FFmpeg\t\r\nTools\u{000c}and\u{00a0}Libraries  ";
        let (doc, _) = doc_with_body(raw);
        let (_, out) = run_with_dom(
            doc,
            vec![
                "document.title".to_string(),
                "document.querySelector('title').textContent".to_string(),
                "document.title = '  \\n\\t '; document.title".to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("FFmpeg Tools and\u{00a0}Libraries")
        );
        assert_eq!(out[1].value.as_deref(), Some(raw));
        assert_eq!(out[2].value.as_deref(), Some(""));
    }

    #[test]
    fn create_element_and_append_child_shows_up_in_document() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![
                r#"var el = document.createElement("span"); el.textContent = "hi"; document.body.appendChild(el);"#
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        // The body now has a span child whose text is "hi".
        let children = &doc.get(body).children;
        assert_eq!(children.len(), 1, "expected one child under body");
        let span = children[0];
        match &doc.get(span).data {
            dom::NodeData::Element(e) => assert_eq!(e.tag, "span"),
            other => panic!("expected span element, got {other:?}"),
        }
        assert_eq!(text_content(&doc, span), "hi");
    }

    #[test]
    fn inner_html_setter_parses_into_real_child_nodes() {
        // Vue's template compiler relies on this: assigning markup must build navigable
        // element/text nodes, not a single flattened Text node.
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var el = document.createElement("div");
                   el.innerHTML = '<div foo="bar">hi</div>';
                   [el.children.length,
                    el.children[0].tagName,
                    el.children[0].getAttribute("foo"),
                    el.children[0].textContent].join("|")"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("1|DIV|bar|hi"));
    }

    #[test]
    fn cdata_section_inherits_text_split_text() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var xd = document.implementation.createDocument(null, 'root');
                   var cdata = xd.createCDATASection('abcd');
                   xd.documentElement.appendChild(cdata);
                   var tail = cdata.splitText(2);
                   [cdata.data, tail.data, tail.nodeType, tail.previousSibling === cdata].join('|')"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("ab|cd|3|true"));
    }

    #[test]
    fn is_equal_node_compares_all_node_wrappers_structurally() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var left = document.createElement('section');
                   var right = document.createElement('section');
                   left.setAttribute('data-x', '1'); right.setAttribute('data-x', '1');
                   left.appendChild(document.createTextNode('same'));
                   right.appendChild(document.createTextNode('same'));
                   var equalTrees = left.isEqualNode(right);
                   var equalText = left.firstChild.isEqualNode(right.firstChild);
                   right.firstChild.data = 'different';
                   var differentTrees = left.isEqualNode(right);
                   var leftAttr = document.createAttribute('data-x'); leftAttr.value = '1';
                   var rightAttr = document.createAttribute('data-x'); rightAttr.value = '1';
                   var equalAttrs = leftAttr.isEqualNode(rightAttr);
                   rightAttr.value = '2';
                   var differentAttrs = leftAttr.isEqualNode(rightAttr);
                   var leftDoc = document.implementation.createHTMLDocument('');
                   var rightDoc = document.implementation.createHTMLDocument('');
                   var equalDocs = leftDoc.isEqualNode(rightDoc);
                   rightDoc.body.appendChild(rightDoc.createElement('p'));
                   var differentDocs = leftDoc.isEqualNode(rightDoc);
                   var xml = document.implementation.createDocument(null, 'root');
                   var cdata = xml.createCDATASection('same');
                   var equalCdata = cdata.isEqualNode(xml.createCDATASection('same'));
                   [equalTrees, equalText, differentTrees, equalAttrs, differentAttrs,
                    equalDocs, differentDocs, equalCdata].join('|')"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|true|false|true|false|true|false|true")
        );
    }

    #[test]
    fn range_insert_node_splits_text_and_updates_collapsed_end() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var p = document.createElement('p');
                   var text = document.createTextNode('abcd');
                   var mark = document.createElement('mark');
                   p.appendChild(text);
                   var r = document.createRange();
                   r.setStart(text, 2); r.setEnd(text, 2);
                   r.insertNode(mark);
                   [p.childNodes.length, p.childNodes[0].data,
                    p.childNodes[1] === mark, p.childNodes[2].data,
                    r.startContainer === text, r.startOffset,
                    r.endContainer === p, r.endOffset].join('|')"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("3|ab|true|cd|true|2|true|2"));
    }

    #[test]
    fn range_insert_node_preserves_offsets_when_moving_boundary_child() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var p = document.createElement('p');
                   var text = document.createTextNode('text');
                   p.appendChild(text);
                   var r = document.createRange();
                   r.setStart(p, 0); r.setEnd(p, 1);
                   r.insertNode(text);
                   [p.childNodes.length, p.firstChild === text,
                    r.startContainer === p, r.startOffset,
                    r.endContainer === p, r.endOffset].join('|')"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("1|true|true|0|true|1"));
    }

    #[test]
    fn range_insert_node_rejects_moving_existing_document_doctype() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                r#"var other = document.implementation.createHTMLDocument('');
                   var tail = other.createComment('tail'); other.appendChild(tail);
                   var r = other.createRange(); r.setStart(other, 1); r.setEnd(tail, 2);
                   var name = ''; try { r.insertNode(other.doctype); } catch (e) { name = e.name; }
                   [name, other.firstChild === other.doctype,
                    r.startContainer === other, r.startOffset,
                    r.endContainer === tail, r.endOffset].join('|')"#
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("HierarchyRequestError|true|true|1|true|2")
        );
    }

    #[test]
    fn range_insert_node_rejects_parentless_text_boundary() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var text = document.createTextNode('abcd');
                   var r = document.createRange();
                   r.setStart(text, 2); r.setEnd(text, 2);
                   var name = ''; try { r.insertNode(document.createElement('i')); } catch (e) { name = e.name; }
                   [name, text.data].join('|')"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("HierarchyRequestError|abcd"));
    }

    #[test]
    fn range_surround_contents_wraps_selection_and_selects_parent() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var p = document.createElement('p');
                   var text = p.appendChild(document.createTextNode('abcd'));
                   var wrapper = document.createElement('strong');
                   wrapper.appendChild(document.createTextNode('discarded'));
                   var r = document.createRange(); r.setStart(text, 1); r.setEnd(text, 3);
                   r.surroundContents(wrapper);
                   [p.childNodes.length, p.childNodes[0].data,
                    p.childNodes[1] === wrapper, wrapper.textContent, p.childNodes[2].data,
                    r.startContainer === p, r.startOffset,
                    r.endContainer === p, r.endOffset].join('|')"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("3|a|true|bc|d|true|1|true|2"));
    }

    #[test]
    fn range_surround_contents_rejects_partial_elements_before_mutating() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var p = document.createElement('p');
                   var bold = p.appendChild(document.createElement('b'));
                   var text = bold.appendChild(document.createTextNode('ab'));
                   p.appendChild(document.createElement('i')).textContent = 'cd';
                   var r = document.createRange(); r.setStart(text, 1); r.setEnd(p, 1);
                   var wrapper = document.createElement('span');
                   var name = ''; try { r.surroundContents(wrapper); } catch (e) { name = e.name; }
                   [name, p.firstChild === bold, text.data, wrapper.parentNode === null].join('|')"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("InvalidStateError|true|ab|true")
        );
    }

    #[test]
    fn range_extraction_rejects_contained_doctype_before_mutating() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                r#"var other = document.implementation.createHTMLDocument('');
                   var originalDoctype = other.doctype;
                   var originalElement = other.documentElement;
                   var r = other.createRange(); r.setStart(other, 0); r.setEnd(other, 1);
                   var name = ''; try { r.extractContents(); } catch (e) { name = e.name; }
                   [name, other.childNodes.length,
                    other.firstChild === originalDoctype,
                    other.lastChild === originalElement,
                    r.startContainer === other, r.startOffset, r.endOffset].join('|')"#
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("HierarchyRequestError|2|true|true|true|0|1")
        );
    }

    #[test]
    fn document_element_inner_html_preserves_head_and_body() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"document.documentElement.innerHTML = '<head><title>x</title></head><body><p id="marker">inside</p></body>';
                   [document.head.tagName,
                    document.body.tagName,
                    document.body.querySelector('#marker').textContent].join('|')"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("HEAD|BODY|inside"));
    }

    // --- Timer / event-loop APIs --------------------------------------------------------

    #[test]
    fn timer_apis_are_defined() {
        let mut rt = Runtime::new();
        let out = rt.eval(
            "[typeof setTimeout, typeof setInterval, typeof clearTimeout, typeof clearInterval, \
             typeof queueMicrotask, typeof requestAnimationFrame, typeof cancelAnimationFrame].join(',')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("function,function,function,function,function,function,function")
        );
    }

    #[test]
    fn set_timeout_callback_runs_and_logs() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"setTimeout(() => console.log("tick"), 0);"#.to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        let all: Vec<String> = out.iter().flat_map(|o| o.console.clone()).collect();
        assert!(
            all.iter().any(|l| l == "tick"),
            "expected 'tick' in {all:?}"
        );
    }

    #[test]
    fn webassembly_instantiates_browser_response_bytes() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                // (module (func (export "answer") (result i32) i32.const 42))
                const bytes = Uint8Array.of(
                    0,97,115,109,1,0,0,0, 1,5,1,96,0,1,127, 3,2,1,0,
                    7,10,1,6,97,110,115,119,101,114,0,0, 10,6,1,4,0,65,42,11
                );
                const response = new Response(bytes);
                response.arrayBuffer().then(buffer => WebAssembly.instantiate(buffer))
                    .then(({instance}) => console.log([
                        instance instanceof WebAssembly.Instance, instance.exports.answer(),
                        response.bodyUsed, typeof fetch, typeof __wasm
                    ].join())).catch(e => console.log(String(e)));
            "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None);
        assert_eq!(out[0].console, ["true,42,true,function,undefined"]);
    }

    #[test]
    fn load_clock_does_not_fast_forward_long_timeouts() {
        // The load-time virtual clock fast-forwards to fire pending short timers, but must NOT skip
        // across a far-future timer. Regression for testdriver tests: a page awaiting external input
        // (e.g. test_driver.Actions().send()) leaves only a multi-second testharness timeout pending;
        // fast-forwarding to it would fire "Test timed out" during load. A short (0ms) timer still
        // runs; a long (10s) timer is deferred (fires later on the real clock, not during load).
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"setTimeout(() => console.log("short"), 0);
                    setTimeout(() => setTimeout(() => console.log("chained"), 3000), 3000);
                    setTimeout(() => console.log("LONG-fired"), 10000);"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        let all: Vec<String> = out.iter().flat_map(|o| o.console.clone()).collect();
        assert!(
            all.iter().any(|l| l == "short"),
            "short timer should run: {all:?}"
        );
        assert!(
            !all.iter().any(|l| l == "LONG-fired" || l == "chained"),
            "long deadlines must wait even after shorter timers fire: {all:?}"
        );
    }

    #[test]
    fn element_animate_returns_animation_with_settling_finished() {
        // Minimal Web Animations: Element.animate() returns an Animation whose `finished` promise
        // resolves after the effect duration. Unblocks WPT's `waitForCompositorReady`
        // (`body.animate({opacity:[0,1]},{duration:1}).finished`) and any test awaiting an animation
        // to sync a frame, which otherwise error with "animate is not a function".
        let (doc, body) = doc_with_body("");
        let _ = body;
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                "var a = document.body.animate({opacity:[0,1]}, {duration:1}); \
                 a.finished.then(function(){ console.log('finished:' + a.playState); }); \
                 [typeof document.body.animate, a.finished instanceof Promise, \
                  document.body.getAnimations().length].join(',')"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("function,true,1"));
        let all: Vec<String> = out.iter().flat_map(|o| o.console.clone()).collect();
        assert!(
            all.iter().any(|l| l == "finished:finished"),
            "animation finished promise did not resolve: {all:?}"
        );
    }

    #[test]
    fn transition_uses_controls_written_after_last_style_flush() {
        let doc = html::parse("<body><div></div></body>");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const el=document.querySelector('div');
            el.style.clear='initial';
            getComputedStyle(el).clear;
            el.style.transitionDuration='100s';
            el.style.transitionDelay='-50s';
            el.style.transitionTimingFunction='steps(1, end)';
            el.style.transitionProperty='all';
            el.style.transitionBehavior='allow-discrete';
            el.style.clear='both';
            [el.style.clear, getComputedStyle(el).clear].join('|')
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("both|none"));
    }

    #[test]
    fn discrete_transitions_require_opt_in_and_switch_at_half_time() {
        let doc = html::parse("<style>div{transition:clear 1s linear allow-discrete, float 1s linear}</style><body><div></div></body>");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const el=document.querySelector('div');
            void el.offsetWidth;
            el.style.clear='both';
            el.style.float='left';
            const list=el.getAnimations();
            const a=list[0];
            a.pause();
            a.currentTime=499;
            const first=getComputedStyle(el).clear;
            a.currentTime=500;
            [list.length,first,getComputedStyle(el).clear].join('|')
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("1|none|both"));
    }

    #[test]
    fn inline_css_transitions_can_be_sought_without_rewriting_the_destination() {
        let doc = html::parse("<style>div{transition: width 1s linear, transform 2s linear; width:10px; transform:translateX(4px)}</style><body><div></div></body>");
        let (_,out)=run_with_dom(doc,vec![r#"
            const el=document.querySelector('div');
            void el.offsetWidth;
            el.style.width='50px';
            el.style.transform='translateX(44px)';
            const list=el.getAnimations();
            for(const a of list){a.pause();a.currentTime=500}
            const answer=[list.length,el.style.width,getComputedStyle(el).width,getComputedStyle(el).transform];
            list[0].cancel();
            answer.push(getComputedStyle(el).width);
            answer.join('|')
        "#.into()],"https://example.com/");
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("2|50px|30px|matrix(1, 0, 0, 1, 14, 0)|50px")
        );
    }

    #[test]
    fn grid_neutral_animation_tracks_cascaded_value_until_cancelled() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const target=document.body;
            target.style.gridTemplateColumns='1fr 200px';
            const anim=target.animate([{}, {gridTemplateColumns:'30px 300px'}],1000);
            anim.pause();
            anim.currentTime=500;
            const read=()=>getComputedStyle(target).gridTemplateColumns;
            const before=read();
            target.style.gridTemplateColumns='20px 200px';
            const after=read();
            anim.cancel();
            [before,after,read()].join('|')
        "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("30px 250px|25px 250px|20px 200px")
        );
    }

    #[test]
    fn web_animation_exposes_prototypes_effect_and_interpolated_style() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                "var a=document.body.animate([{width:'10px'},{width:'30px'}],{duration:1000}); \
                 a.pause(); a.currentTime=500; \
                 [typeof Element.prototype.animate, a instanceof Animation, \
                  a.effect instanceof KeyframeEffect, a.effect.getKeyframes().length, \
                  getComputedStyle(document.body).width].join(',')"
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("function,true,true,2,20px"));
    }

    #[test]
    fn window_post_message_dispatches_message_event() {
        // `window.postMessage` delivers a `message` MessageEvent to the window asynchronously, with
        // data structured-cloned, the window's own origin, and source === window. WPT's
        // testdriver.js (`test_driver.message_test`) relies on this to reach the testharness context;
        // without it, testdriver tests error out at setup with "window.postMessage is not a function".
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![concat!(
                "console.log('typeof=' + typeof window.postMessage);",
                "window.addEventListener('message', function (e) {",
                "  console.log('msg:' + e.data + '|origin=' + e.origin + '|self=' + (e.source === window));",
                "});",
                "window.onmessage = function (e) { console.log('on:' + e.data); };",
                "window.postMessage('hello', '*');"
            )
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        let all: Vec<String> = out.iter().flat_map(|o| o.console.clone()).collect();
        assert!(all.iter().any(|l| l == "typeof=function"), "{all:?}");
        assert!(
            all.iter()
                .any(|l| l == "msg:hello|origin=https://example.com|self=true"),
            "addEventListener('message') did not fire correctly: {all:?}"
        );
        assert!(
            all.iter().any(|l| l == "on:hello"),
            "onmessage did not fire: {all:?}"
        );
    }

    #[test]
    fn timers_run_in_delay_order() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"setTimeout(() => console.log("slow"), 50); setTimeout(() => console.log("fast"), 10);"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        let all: Vec<String> = out.iter().flat_map(|o| o.console.clone()).collect();
        let fast = all.iter().position(|l| l == "fast");
        let slow = all.iter().position(|l| l == "slow");
        assert!(fast.is_some() && slow.is_some(), "got {all:?}");
        assert!(
            fast < slow,
            "fast (10ms) must run before slow (50ms): {all:?}"
        );
    }

    #[test]
    fn clear_timeout_cancels_callback() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                r#"var id = setTimeout(() => console.log("nope"), 0); clearTimeout(id);"#
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        let all: Vec<String> = out.iter().flat_map(|o| o.console.clone()).collect();
        assert!(
            !all.iter().any(|l| l == "nope"),
            "cancelled callback ran: {all:?}"
        );
    }

    #[test]
    fn set_interval_is_bounded_and_does_not_hang() {
        // A repeating timer fires AT MOST ONCE per drain — so even a self-perpetuating interval
        // can never spin or hang during a load (it continues over real time via Engine::tick;
        // see `session_timer_runs_on_tick`). One-shots and rAF still run freely.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"globalThis.n = 0; setInterval(() => { globalThis.n++; console.log("tick" + globalThis.n); }, 1);"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        let all: Vec<String> = out.iter().flat_map(|o| o.console.clone()).collect();
        assert_eq!(
            all.iter().filter(|l| l.starts_with("tick")).count(),
            1,
            "interval should fire exactly once per load drain: {all:?}"
        );
        assert!(
            all.iter().any(|l| l == "tick1"),
            "interval should fire once: {all:?}"
        );
    }

    #[test]
    fn queue_microtask_runs_before_timers() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"setTimeout(() => console.log("timer"), 0); queueMicrotask(() => console.log("micro"));"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        let all: Vec<String> = out.iter().flat_map(|o| o.console.clone()).collect();
        let micro = all.iter().position(|l| l == "micro");
        let timer = all.iter().position(|l| l == "timer");
        assert!(micro.is_some() && timer.is_some(), "got {all:?}");
        assert!(micro < timer, "microtask must run before timer: {all:?}");
    }

    #[test]
    fn throwing_timer_does_not_kill_loop_and_is_reported() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"setTimeout(() => { throw new Error("boom"); }, 0); setTimeout(() => console.log("after"), 5);"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        let all: Vec<String> = out.iter().flat_map(|o| o.console.clone()).collect();
        // The later timer still ran despite the earlier one throwing.
        assert!(
            all.iter().any(|l| l == "after"),
            "loop died on throw: {all:?}"
        );
        // The error surfaced (prefixed with the warning marker).
        assert!(
            all.iter().any(|l| l.contains('⚠') && l.contains("boom")),
            "error not reported: {all:?}"
        );
    }

    #[test]
    fn idle_callbacks_get_bounded_time_and_report_errors() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(doc, vec![r#"
            const events = [];
            requestIdleCallback(deadline => {
                const left = deadline.timeRemaining();
                if (!deadline.didTimeout && left > 0 && left <= 50 && deadline.timeRemaining() <= left) {
                    events.push("work");
                }
                setTimeout(() => console.log(events.join(",") + "|" + deadline.timeRemaining()), 100);
            });
            const cancelled = requestIdleCallback(() => events.push("cancelled"));
            cancelIdleCallback(cancelled);
            setTimeout(() => events.push("timer"), 0);
            requestIdleCallback(() => { throw new Error("idle failure"); });
        "#.into()], "https://example.com/");
        let lines: Vec<_> = out.iter().flat_map(|o| &o.console).collect();
        assert!(
            lines.iter().any(|s| s.as_str() == "timer,work|0"),
            "{out:?}"
        );
        assert!(lines.iter().any(|s| s.contains("idle failure")), "{out:?}");
    }

    #[test]
    fn idle_deadlines_respect_timeouts_and_pending_tasks() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                requestIdleCallback(d => console.log("expired:" + d.didTimeout + ":" + d.timeRemaining()), {timeout:1});
                requestIdleCallback(d => console.log("bounded:" + (d.timeRemaining() <= 15)));
                setTimeout(() => {}, 16);
            "#.into()],
            "https://example.com/",
        );
        let lines: Vec<_> = out
            .iter()
            .flat_map(|o| &o.console)
            .map(String::as_str)
            .collect();
        assert_eq!(lines, ["expired:true:0", "bounded:true"]);
    }

    #[test]
    fn request_animation_frame_runs_and_cancel_works() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"requestAnimationFrame(() => console.log("raf")); var c = requestAnimationFrame(() => console.log("cancelled")); cancelAnimationFrame(c);"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        let all: Vec<String> = out.iter().flat_map(|o| o.console.clone()).collect();
        assert!(all.iter().any(|l| l == "raf"), "rAF did not run: {all:?}");
        assert!(
            !all.iter().any(|l| l == "cancelled"),
            "cancelAnimationFrame failed: {all:?}"
        );
    }

    #[test]
    fn set_attribute_and_class_name_round_trip() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                r#"var b = document.body; b.setAttribute("data-x", "y"); b.className = "a b"; b.getAttribute("data-x") + "|" + b.className"#
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("y|a b"));
    }

    #[test]
    fn lookup_namespace_uri_and_is_default() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
              var e = document.createElementNS('fooNamespace', 'prefix:elem');
              var r = [];
              r.push(e.lookupNamespaceURI('prefix'));          // fooNamespace
              r.push(e.lookupNamespaceURI('xml'));             // XML built-in
              r.push(String(e.lookupNamespaceURI('nope')));    // null
              r.push(e.isDefaultNamespace('http://www.w3.org/1999/xhtml')); // false here
              e.setAttributeNS('http://www.w3.org/2000/xmlns/', 'xmlns', 'bazURI');
              r.push(e.lookupNamespaceURI(null));              // bazURI
              r.push(e.lookupPrefix('fooNamespace'));          // prefix
              r.join('|')
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("fooNamespace|http://www.w3.org/XML/1998/namespace|null|false|bazURI|prefix")
        );
    }

    #[test]
    fn create_document_type_and_doctype() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
              var dt = document.implementation.createDocumentType('html', 'pub', 'sys');
              [dt.name, dt.nodeName, dt.publicId, dt.systemId, dt.nodeType,
               String(dt.nodeValue), String(dt.textContent)].join('|')
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("html|html|pub|sys|10|null|null")
        );
    }

    #[test]
    fn created_html_document_body_is_live_and_settable() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                function emptyHTMLDocument() {
                    var doc = document.implementation.createHTMLDocument("");
                    doc.removeChild(doc.documentElement);
                    return doc;
                }

                var childless = emptyHTMLDocument();
                var childlessBody = childless.body === null;

                var noBody = emptyHTMLDocument();
                noBody.appendChild(noBody.createElement("html"));
                var emptyHtmlBody = noBody.body === null;

                var doc = emptyHTMLDocument();
                var html = doc.appendChild(doc.createElement("html"));
                var frameset = html.appendChild(doc.createElement("frameset"));
                var body = html.appendChild(doc.createElement("body"));
                var firstBody = doc.body === frameset;
                var replacement = doc.createElement("body");
                doc.body = replacement;

                var noRoot = emptyHTMLDocument();
                var noRootError = "";
                try { noRoot.body = noRoot.createElement("body"); }
                catch (e) { noRootError = e.name; }

                var badType = "";
                try { document.body = "text"; }
                catch (e) { badType = e.name; }

                var badElement = "";
                try { document.body = document.createElement("div"); }
                catch (e) { badElement = e.name; }

                [
                    childlessBody,
                    emptyHtmlBody,
                    firstBody,
                    frameset instanceof HTMLFrameSetElement,
                    frameset.parentNode === null,
                    doc.body === replacement,
                    replacement instanceof HTMLBodyElement,
                    body.parentNode === html,
                    noRootError,
                    badType,
                    badElement
                ].join(",")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true,true,true,true,true,true,true,true,HierarchyRequestError,TypeError,HierarchyRequestError")
        );
    }

    #[test]
    fn create_range_is_available_on_every_document() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var foreign = document.implementation.createHTMLDocument("");
                var xml = document.implementation.createDocument(null, null, null);
                var bare = new Document();
                var docs = [document, foreign, xml, bare];
                docs.map(function (doc) {
                    var range = doc.createRange();
                    return typeof doc.createRange === "function" &&
                           range instanceof Range && range instanceof AbstractRange &&
                           range.startContainer === doc && range.startOffset === 0 &&
                           range.endContainer === doc && range.endOffset === 0 &&
                           range.collapsed;
                }).join(",")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true,true,true,true"));
    }

    #[test]
    fn foreign_node_owner_document_creates_range_in_that_document() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var foreign = document.implementation.createHTMLDocument("");
                var child = foreign.createElement("p");
                foreign.body.appendChild(child);
                var owner = child.ownerDocument;
                var first = owner.createRange();
                var second = owner.createRange();
                [owner === foreign, first.startContainer === foreign,
                 first.endContainer === foreign, first !== second].join(",")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true,true,true,true"));
    }

    #[test]
    fn static_range_constructor_stores_boundary_points() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var div = document.createElement("div");
                div.append("abc", document.createElement("span"), "ghi");
                document.body.appendChild(div);
                var text = div.firstChild;
                var range = new StaticRange({
                    startContainer: div,
                    startOffset: 1,
                    endContainer: text,
                    endOffset: 20
                });
                var collapsed = new StaticRange({
                    startContainer: div,
                    startOffset: 0,
                    endContainer: div,
                    endOffset: 0
                });
                var errors = [];
                function capture(fn) {
                    try { fn(); errors.push("none"); }
                    catch (e) { errors.push(e.name + ":" + (e instanceof DOMException)); }
                }
                capture(function () { new StaticRange(); });
                capture(function () { new StaticRange({ startOffset: 0, endContainer: div, endOffset: 0 }); });
                capture(function () {
                    var dt = document.implementation.createDocumentType("html", "", "");
                    new StaticRange({ startContainer: dt, startOffset: 0, endContainer: div, endOffset: 0 });
                });
                capture(function () {
                    var attr = document.createAttribute("id");
                    new StaticRange({ startContainer: attr, startOffset: 0, endContainer: attr, endOffset: 0 });
                });
                [
                    range instanceof StaticRange,
                    range instanceof AbstractRange,
                    range.startContainer === div,
                    range.startOffset,
                    range.endContainer === text,
                    range.endOffset,
                    range.collapsed,
                    collapsed.collapsed,
                    errors.join("|")
                ].join(",")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true,true,true,1,true,20,false,true,TypeError:false|TypeError:false|InvalidNodeTypeError:true|InvalidNodeTypeError:true")
        );
    }

    #[test]
    fn document_encoding_matches_decoded_html_across_chunks() {
        for (bytes, expected) in [
            (&b"<meta charset=shift_jis><title>\x89\xbf\x8ai</title>"[..], "Shift_JIS|価格"),
            (&b"<meta content='text/html; charset=windows-1255' http-equiv=Content-Type><title>\xf8\xe5\xe8\xf8</title>"[..], "windows-1255|רוטר"),
        ] {
            let mut parser = html::StreamParser::new();
            for byte in bytes {
                parser.feed(std::slice::from_ref(byte));
            }
            let (_, out) = run_with_dom(
                parser.finish(),
                vec!["document.characterSet + '|' + document.title".to_string()],
                "https://example.com/",
            );
            assert_eq!(out[0].value.as_deref(), Some(expected));
        }
    }

    #[test]
    fn parsed_document_has_independent_live_collections() {
        let (doc, _) = doc_with_body("");
        let (_,out) = run_with_dom(doc,vec![r#"
            const page = new DOMParser().parseFromString('<html><head><script></script></head><body><a href="/">Home</a><img><form></form></body></html>', 'text/html');
            const scripts = page.scripts;
            const other = document.implementation.createHTMLDocument();
            const links = other.links;
            const result = [scripts === page.scripts, [...scripts].length, document.scripts.length, page.images.length, page.forms.length, page.plugins === page.embeds];
            other.body.append(page.links[0]);
            document.head.append(...page.head.children);
            result.concat([links.length, page.links.length, scripts.length, document.scripts.length]).join('|')
        "#.to_string()],"https://example.com/");
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true|1|0|1|1|true|1|0|0|1"));
    }

    #[test]
    fn parsed_doctype_is_document_doctype() {
        // The parser produces a DocumentType node named "html" for `<!DOCTYPE html>`.
        let doc = html::parse("<!DOCTYPE html><html><head></head><body></body></html>");
        let (_doc, out) = run_with_dom(
            doc,
            vec!["document.doctype ? document.doctype.name + '|' + document.doctype.nodeType : 'none'".to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("html|10"));
    }

    #[test]
    fn css_escape_serializes_identifier() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                r#"[CSS.escape(".foo#bar"), CSS.escape("0abc"), CSS.escape("-")].join('|')"#
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        // "." and '#' are escaped with a backslash; a leading digit becomes "\\3N "; lone "-" -> "\\-".
        assert_eq!(out[0].value.as_deref(), Some(r#"\.foo\#bar|\30 abc|\-"#));
    }

    #[test]
    fn get_and_set_attribute_node() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
              var el = document.createElement('div');
              el.setAttribute('foo', 'bar');
              var a = el.getAttributeNode('foo');
              var same = a === el.attributes[0];
              el.removeAttributeNode(a);                // detaches, keeps value
              var el2 = document.createElement('div');
              el2.setAttributeNode(a);
              [same, a.value, el2.getAttribute('foo'), a.ownerElement === el2,
               a === el2.getAttributeNode('foo')].join('|')
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true|bar|bar|true|true"));
    }

    #[test]
    fn rel_list_reflects_rel_attribute() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
              var a = document.createElement('a');
              a.relList.add('noopener');
              a.relList.add('noreferrer');
              var area = document.createElement('div');     // div has no relList
              [a.getAttribute('rel'), Object.prototype.toString.call(a.relList),
               (area.relList === undefined)].join('|')
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("noopener noreferrer|[object DOMTokenList]|true")
        );
    }

    #[test]
    fn rel_list_feature_detection_does_not_throw_for_unsupported_hints() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(doc, vec![r#"
            var link = document.createElement('link');
            var classThrows = false;
            try { link.classList.supports('anything'); } catch (e) { classThrows = e instanceof TypeError; }
            [link.relList.supports('stylesheet'), link.relList.supports('STYLESHEET'),
             link.relList.supports('modulepreload'), link.relList.supports('MODULEPRELOAD'),
             document.createElement('a').relList.supports('modulepreload'), link.relList.supports('unknown'),
             document.createElement('a').relList.supports('unknown'), classThrows].join('|')
        "#.into()], "https://example.com/");
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|true|true|true|false|false|false|true")
        );
    }

    #[test]
    fn native_keyboard_legacy_codes_and_cancellation() {
        let doc = html::parse("<input id=f>");
        let (_, out) = run_with_dom(doc, vec![r#"
            var input = document.getElementById('f'), events = [], cancel = '';
            ['keydown', 'keypress', 'keyup'].forEach(function(type) {
                input.addEventListener(type, function(e) {
                    events.push([e.type, e instanceof KeyboardEvent, e.keyCode, e.charCode, e.which].join(':'));
                    if(e.type === cancel) e.preventDefault();
                });
            });
            hostTestBridge.__handleKeyInput(input.__node, 'a', 'KeyA');
            cancel = 'keypress';
            hostTestBridge.__handleKeyInput(input.__node, 'Enter', 'Enter');
            cancel = 'keydown';
            hostTestBridge.__handleKeyInput(input.__node, 'b', 'KeyB');
            input.value + '|' + events.join(',')
        "#.into()], "https://example.com/");
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some(concat!(
                "a|keydown:true:65:0:65,keypress:true:97:97:97,keyup:true:65:0:65,",
                "keydown:true:13:0:13,keypress:true:13:13:13,keyup:true:13:0:13,",
                "keydown:true:66:0:66,keyup:true:66:0:66"
            ))
        );
    }

    #[test]
    fn attribute_insertion_order_preserved() {
        // IndexMap-backed attrs expose attributes in insertion order.
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
              var el = document.createElement('div');
              el.toggleAttribute('a'); el.toggleAttribute('b');
              el.setAttribute('a', 'thing'); el.toggleAttribute('c');
              el.getAttributeNames().join(',')
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("a,b,c"));
    }

    #[test]
    fn element_has_attributes_tracks_attribute_list() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
              var el = document.createElement('div');
              var values = [el.hasAttributes()];
              el.setAttribute('data-value', 'yes'); values.push(el.hasAttributes());
              el.removeAttribute('data-value'); values.push(el.hasAttributes());
              values.join('|')
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("false|true|false"));
    }

    #[test]
    fn toggle_attribute_removes_first_same_named_attribute() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
              var el = document.createElement('div');
              el.setAttributeNS('first', 'attr', 'one');
              el.setAttributeNS('second', 'attr', 'two');
              var result = el.toggleAttribute('attr');
              [result, el.attributes.length, el.attributes[0].name,
               el.attributes[0].namespaceURI, el.attributes[0].value].join('|')
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("false|1|attr|second|two"));
    }

    #[test]
    fn node_is_connected_tracks_document_membership() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
              var parent = document.createElement('div');
              var child = document.createTextNode('value'); parent.appendChild(child);
              var values = [parent.isConnected, child.isConnected];
              document.body.appendChild(parent); values.push(parent.isConnected, child.isConnected);
              parent.remove(); values.push(parent.isConnected, child.isConnected);
              var detachedDocument = document.implementation.createHTMLDocument('');
              values.push(detachedDocument.isConnected, detachedDocument.body.isConnected);
              values.join('|')
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("false|false|true|true|false|false|true|true")
        );
    }

    #[test]
    fn fragment_links_follow_history_url_before_activation() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                const a = document.createElement('a');
                a.href = '#abstract';
                history.pushState({}, '', '/articles/123/');
                const pushed = [document.baseURI, a.href];
                history.replaceState({}, '', '/articles/456/');
                pushed.concat([a.baseURI, a.href]).join('|')
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None);
        assert_eq!(
            out[0].value.as_deref(),
            Some(concat!(
                "https://example.com/articles/123/|https://example.com/articles/123/#abstract|",
                "https://example.com/articles/456/|https://example.com/articles/456/#abstract"
            ))
        );
    }

    #[test]
    fn reflected_urls_follow_only_the_first_document_base_href() {
        let doc = html::parse("<!doctype html><html><head></head><body><div></div><a href='card'>card</a></body></html>");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const link=document.querySelector('a');
            const shadow=document.querySelector('div').attachShadow({mode:'open'});
            const hidden=document.createElement('base');
            hidden.href='https://example.org/private/';
            shadow.appendChild(hidden);
            const result=[link.href];
            const first=document.createElement('base');
            first.href='';
            document.body.appendChild(first);
            const second=document.createElement('base');
            second.href='/world/';
            document.body.appendChild(second);
            result.push(link.href);
            first.remove();
            result.push(link.href);
            second.href='/news/';
            result.push(link.href);
            second.remove();
            result.push(link.href);
            result.join('|')
        "#
            .into()],
            "https://example.com/home/index.html",
        );
        assert_eq!(out[0].value.as_deref(), Some(concat!(
            "https://example.com/home/card|https://example.com/home/card|",
            "https://example.com/world/card|https://example.com/news/card|https://example.com/home/card"
        )));
    }

    #[test]
    fn node_base_uri_tracks_the_document_base_url() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
              var el = document.createElement('div');
              var attr = document.createAttribute('data-value');
              var before = [el.baseURI, attr.baseURI];
              var base = document.createElement('base'); base.setAttribute('href', '/assets/');
              document.head.appendChild(base);
              before.concat([el.baseURI, document.createTextNode('').baseURI]).join('|')
            "#
            .to_string()],
            "https://example.com/path/page.html",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("https://example.com/path/page.html|https://example.com/path/page.html|https://example.com/assets/|https://example.com/assets/")
        );
    }

    #[test]
    fn node_normalize_merges_text_and_preserves_ranges() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
              var div = document.createElement('div');
              var first = div.appendChild(document.createTextNode('a'));
              var second = div.appendChild(document.createTextNode('bc'));
              div.appendChild(document.createTextNode(''));
              var inside = document.createRange(); inside.setStart(second, 1); inside.setEnd(second, 2);
              var between = document.createRange(); between.setStart(div, 1); between.collapse(true);
              div.normalize();
              [div.childNodes.length, first.data,
               inside.startContainer === first, inside.startOffset, inside.endOffset,
               between.startContainer === first, between.startOffset].join('|')
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("1|abc|true|2|3|true|1"));
    }

    #[test]
    fn node_mutations_validate_and_replace_document_children() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
              var parent = document.createElement('div');
              var type = ''; try { parent.insertBefore(document.createTextNode('x'), {}); } catch (e) { type = e.name; }
              var first = parent.appendChild(document.createElement('a'));
              parent.appendChild(document.createElement('b')); parent.insertBefore(first, first);
              var d1 = document.implementation.createHTMLDocument('one');
              var d2 = document.implementation.createHTMLDocument('two');
              var old = d1.doctype, replacement = d2.doctype;
              d1.replaceChild(replacement, old);
              [type, parent.firstChild === first, d1.childNodes.length,
               d1.firstChild === replacement, d2.childNodes.length,
               old.parentNode === null, replacement.parentNode === d1].join('|')
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("TypeError|true|2|true|1|true|true")
        );
    }

    #[test]
    fn character_data_edits_update_shared_live_ranges_before_observer_delivery() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const text = document.createTextNode("abcdefghij");
            const other = document.createTextNode("other");
            function range(node, start, end) {
                const r = document.createRange();
                r.setStart(node, start);
                r.setEnd(node, end);
                return r;
            }
            const outer = range(text, 2, 8);
            const inner = range(text, 4, 5);
            const untouched = range(other, 1, 3);
            function report() {
                const offsets = (r, node) => {
                    if (r.startContainer !== node || r.endContainer !== node)
                        throw new Error("range changed containers");
                    return r.startOffset + "-" + r.endOffset;
                };
                console.log(offsets(outer, text), offsets(inner, text), offsets(untouched, other));
            }
            let deliveries = 0;
            const observer = new MutationObserver(() => {
                report();
                if (++deliveries === 1) {
                    text.textContent = "reset";
                    queueMicrotask(() => console.log("after reset"));
                }
            });
            observer.observe(text, {characterData: true});
            text.insertData(0, "🙂");
            report();
            text.replaceData(5, 3, "X");
            report();
            text.deleteData(0, 2);
            report();
            text.appendData("!");
            text.deleteData(7, 1);
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.console,
            [
                "4-10 6-7 1-3",
                "4-8 5-5 1-3",
                "2-6 3-3 1-3",
                "2-6 3-3 1-3",
                "0-0 0-0 1-3",
                "after reset"
            ]
        );
    }

    #[test]
    fn replace_child_with_itself_runs_live_range_mutation_steps() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var parent = document.createElement('div');
                   var child = parent.appendChild(document.createElement('p'));
                   parent.appendChild(document.createElement('span'));
                   var inside = document.createRange(); inside.setStart(child, 0); inside.setEnd(child, 0);
                   var between = document.createRange(); between.setStart(parent, 1); between.setEnd(parent, 2);
                   var returned = parent.replaceChild(child, child);
                   [returned === child, parent.firstChild === child,
                    inside.startContainer === parent, inside.startOffset, inside.endOffset,
                    between.startOffset, between.endOffset].join('|')"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true|true|true|0|0|0|2"));
    }

    // --- Browser environment (`install_browser_env`) ------------------------------------

    /// Convenience: run one expression source against a fresh doc+body at the given URL and
    /// return its [`EvalOutput`].
    fn env_eval(url: &str, src: &str) -> EvalOutput {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(doc, vec![src.to_string()], url);
        out.into_iter().next().unwrap()
    }

    #[test]
    fn embedder_clipboard_requires_permission_on_each_operation() {
        #[derive(Default)]
        struct Clipboard(std::sync::Mutex<String>);
        impl ClipboardBridge for Clipboard {
            fn read_text(&self) -> Option<String> {
                Some(self.0.lock().unwrap().clone())
            }
            fn write_text(&self, text: &str) {
                *self.0.lock().unwrap() = text.to_string();
            }
        }
        let host = HostContext::default();
        let _guard = host.enter();
        let clipboard = Arc::new(Clipboard::default());
        host.set_clipboard_bridge(Some(clipboard.clone()));
        host.set_permission_handler(Some(Arc::new(|kind, origin, _| {
            assert_eq!(origin, "https://example.test");
            match kind {
                PermissionKind::ClipboardWrite => PermissionStatus::Granted,
                _ => PermissionStatus::Denied,
            }
        })));
        let script="var reason; navigator.clipboard.writeText('test');navigator.clipboard.readText().catch(e=>reason=e.name)";
        let (session, _, outputs) = Session::new(
            html::parse("<body></body>"),
            vec![script.to_owned()],
            Vec::new(),
            HashMap::new(),
            "https://example.test/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs[0].error.is_none(), "{:?}", outputs[0]);

        assert_eq!(clipboard.read_text().as_deref(), Some("test"));
        assert_eq!(session.repl_eval("reason").0, "NotAllowedError");
        host.set_permission_handler(Some(Arc::new(|_, _, _| PermissionStatus::Granted)));
        session.repl_eval("navigator.clipboard.readText().then(t=>reason=t)");
        assert_eq!(session.repl_eval("reason").0, "test");
    }

    #[test]
    fn embedder_fullscreen_requires_a_connected_element_and_consumes_activation() {
        let host = HostContext::default();
        let _guard = host.enter();
        let changes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sent = changes.clone();
        host.set_fullscreen_handler(Some(Arc::new(move |entered| {
            sent.lock().unwrap().push(entered);
        })));
        let script = r#"
            var target = document.body, events = [];
            function request(element, label) {
                element.requestFullscreen().then(
                    () => events.push(label + ':ok'),
                    e => events.push(label + ':' + e.name)
                );
            }
            function exitAndRecord() {
                events.length = 0;
                document.exitFullscreen().then(() => events.push('exit:ok'));
                events.push('exit:returned');
                return document.fullscreenElement === null;
            }
            document.addEventListener('fullscreenchange', () => {
                events.push(document.fullscreenElement ? 'enter:change' : 'exit:change');
            });
            request(target, 'load');
            target.onclick = () => {
                request(document.createElement('div'), 'detached');
                request(target, 'enter');
                events.push('enter:returned');
                request(document.documentElement, 'repeat');
            };
        "#;
        let (session, snapshot, outputs) = Session::new(
            html::parse("<body></body>"),
            vec![script.to_owned()],
            Vec::new(),
            HashMap::new(),
            "https://example.test/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert_eq!(outputs[0].error, None, "{:?}", outputs[0]);
        assert_eq!(session.repl_eval("events.join()").0, "load:TypeError");
        assert_eq!(
            session.repl_eval("document.fullscreenElement === null").0,
            "true"
        );
        assert!(changes.lock().unwrap().is_empty());

        let body = find_by_tag(&snapshot, snapshot.root(), "body").unwrap();
        session.dispatch_event(body.0, "click", 0., 0.);
        assert_eq!(
            session.repl_eval("events.join()").0,
            "load:TypeError,enter:returned,detached:TypeError,enter:ok,repeat:TypeError,enter:change"
        );
        assert_eq!(
            session.repl_eval("document.fullscreenElement === target").0,
            "true"
        );
        // A new activation on the same element does not cause another transition.
        session.repl_eval("events.length = 0");
        session.dispatch_event(body.0, "click", 0., 0.);
        assert_eq!(
            session.repl_eval("events.join()").0,
            "enter:returned,detached:TypeError,enter:ok,repeat:TypeError"
        );
        assert_eq!(*changes.lock().unwrap(), [true]);
        assert_eq!(session.repl_eval("exitAndRecord()").0, "true");
        session.repl_eval("document.exitFullscreen()");
        assert_eq!(
            session.repl_eval("events.join()").0,
            "exit:returned,exit:ok,exit:change"
        );
        assert_eq!(*changes.lock().unwrap(), [true, false]);

        changes.lock().unwrap().clear();
        session.dispatch_event(body.0, "click", 0., 0.);
        assert_eq!(*changes.lock().unwrap(), [true]);
        assert_eq!(
            session
                .repl_eval("target.remove(); document.fullscreenElement === null")
                .0,
            "true"
        );
        assert_eq!(*changes.lock().unwrap(), [true, false]);
        session
            .repl_eval("document.exitFullscreen(); document.documentElement.appendChild(target)");
        assert_eq!(*changes.lock().unwrap(), [true, false]);
        session.dispatch_event(body.0, "click", 0., 0.);
        assert_eq!(
            session
                .repl_eval("target.innerHTML = '<p>new</p>'; document.fullscreenElement === target")
                .0,
            "true"
        );
        assert_eq!(
            session
                .repl_eval(
                    "target.parentNode.textContent = ''; document.fullscreenElement === null"
                )
                .0,
            "true"
        );
        drop(session);
        assert_eq!(*changes.lock().unwrap(), [true, false, true, false]);
    }

    #[test]
    fn embedder_geolocation_queues_callbacks_and_cancels_pending_watches() {
        for (permission, expected) in [
            (PermissionStatus::Granted, "45"),
            (PermissionStatus::Denied, "error1"),
        ] {
            let host = HostContext::default();
            let _guard = host.enter();
            host.set_permission_handler(Some(Arc::new(move |_, _, _| permission)));
            host.set_geolocation(Some(GeolocationFix {
                latitude: 45.,
                longitude: -73.,
                accuracy: 5.,
                altitude: None,
                altitude_accuracy: None,
                heading: None,
                speed: None,
                timestamp_ms: 1.,
            }));
            let script = r#"
                var geo = navigator.geolocation, events = [];
                function record(value) {
                    events.push(value);
                    geo.clearWatch(id);
                }
                function success(pos) { record(pos.coords.latitude); }
                function denied(err) { record('error' + err.code); }
                function unexpected() { events.push('cancelled'); }
                var id = geo.watchPosition(success, denied);
                geo.clearWatch(geo.watchPosition(unexpected, unexpected));
                geo.getCurrentPosition(success, denied);
                events.push('returned');
                Promise.resolve().then(()=>events.push('microtask'));
            "#;
            let (session, _, outputs) = Session::new(
                html::parse("<body></body>"),
                vec![script.to_owned()],
                Vec::new(),
                HashMap::new(),
                "https://example.test/",
                no_fetch(),
                no_request(),
                no_ws(),
                noop_cookie_get(),
                noop_cookie_set(),
                None,
            );
            assert_eq!(outputs[0].error, None, "{:?}", outputs[0]);
            assert_eq!(
                session.repl_eval("events.join()").0,
                format!("returned,microtask,{expected},{expected}")
            );
        }
    }

    #[test]
    fn beforeunload_dispatches_but_only_prompts_after_sticky_activation() {
        let host = HostContext::default();
        let _guard = host.enter();
        let (sent, prompts) = std::sync::mpsc::channel();
        host.set_dialog_handler(Some(Arc::new(move |kind| {
            let DialogKind::BeforeUnload { is_reload } = kind else {
                panic!("unexpected dialog");
            };
            sent.send(is_reload).unwrap();
            DialogAnswer {
                accept: false,
                text: String::new(),
            }
        })));
        host.set_fullscreen_handler(Some(Arc::new(|_| {})));
        let script = r#"
            var calls = 0;
            onbeforeunload = () => { calls++; return 'stay'; };
            document.body.onclick = () => document.body.requestFullscreen();
        "#;
        let (session, snapshot, outputs) = Session::new(
            html::parse("<body></body>"),
            vec![script.to_owned()],
            Vec::new(),
            HashMap::new(),
            "https://example.test/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert_eq!(outputs[0].error, None, "{:?}", outputs[0]);
        assert!(session.fire_beforeunload(false));
        assert_eq!(session.repl_eval("calls").0, "1");
        assert!(prompts.try_recv().is_err());

        // The trusted click grants activation and fullscreen consumes its transient part.
        let body = find_by_tag(&snapshot, snapshot.root(), "body").unwrap();
        session.dispatch_event(body.0, "click", 0., 0.);
        assert_eq!(
            session
                .repl_eval(
                    "navigator.userActivation.hasBeenActive && !navigator.userActivation.isActive"
                )
                .0,
            "true"
        );
        assert!(!session.fire_beforeunload(true));
        assert_eq!(session.repl_eval("calls").0, "2");
        assert!(prompts.try_recv().unwrap());

        session.repl_eval("onbeforeunload = null");
        assert!(session.fire_beforeunload(false));
        assert!(prompts.try_recv().is_err());
        session.repl_eval("addEventListener('beforeunload', e => e.preventDefault())");
        assert!(!session.fire_beforeunload(false));
        assert!(!prompts.try_recv().unwrap());
        assert!(prompts.try_recv().is_err());
    }

    #[test]
    fn embedder_services_are_scoped_to_the_page() {
        let host = HostContext::default();
        let _guard = host.enter();
        host.set_languages(vec!["fr-CA".into(), "fr".into()]);
        host.set_timezone(Some("America/Toronto".into()));
        host.set_idle_state(false, true);
        host.set_permission_handler(Some(Arc::new(|kind, origin, prompt| {
            assert_eq!(origin, "https://example.test");
            if kind == PermissionKind::IdleDetection {
                return PermissionStatus::Granted;
            }
            assert_eq!(kind, PermissionKind::Geolocation);
            if prompt {
                PermissionStatus::Denied
            } else {
                PermissionStatus::Prompt
            }
        })));
        host.set_dialog_handler(Some(Arc::new(|kind| DialogAnswer {
            accept: matches!(kind, DialogKind::Confirm(_)),
            text: String::new(),
        })));
        let script = r#"
            var statusText='', code=0;
            navigator.permissions.query({name:'geolocation'}).then(p=>statusText=p.state);
            navigator.geolocation.getCurrentPosition(()=>{},e=>code=e.code);
            var idle=new IdleDetector();
            var zone=Intl.DateTimeFormat().resolvedOptions().timeZone;
            var explicit=new Intl.DateTimeFormat('en',{timeZone:'UTC'}).resolvedOptions().timeZone;
        "#;
        let (session, _, outputs) = Session::new(
            html::parse("<body></body>"),
            vec![script.to_owned()],
            Vec::new(),
            HashMap::new(),
            "https://example.test/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs[0].error.is_none(), "{:?}", outputs[0]);

        assert_eq!(session.repl_eval("[navigator.language,zone,explicit,idle.userState,statusText,code,confirm('yes')].join('|')").0,"fr-CA|America/Toronto|UTC|idle|prompt|1|true");
        let explicit = session
            .repl_eval(
                r#"
            var reads = 0;
            var fmt = new Intl.DateTimeFormat('en', {
                get timeZone() {
                    if (++reads > 1) throw new Error('timeZone read twice');
                    return 'UTC';
                }
            });
            [reads, fmt.resolvedOptions().timeZone].join()
        "#,
            )
            .0;
        let subclass = session
            .repl_eval(
                r#"
            class Local extends Intl.DateTimeFormat {}
            var local = new Local();
            [local instanceof Local, local.resolvedOptions().timeZone].join()
        "#,
            )
            .0;
        assert_eq!(explicit, "1,UTC");
        assert_eq!(subclass, "true,America/Toronto");
        let fallback = session
            .repl_eval(
                r#"
            var order = [];
            var options = Object.freeze({
                get calendar() { order.push('calendar'); return 'gregory'; },
                get timeZone() {
                    if (this !== options) throw new Error('wrong receiver');
                    order.push('zone');
                }
            });
            var defaultZone = Intl.DateTimeFormat('en', options).resolvedOptions().timeZone;
            [order.join(), defaultZone].join()
        "#,
            )
            .0;
        assert_eq!(fallback, "calendar,zone,America/Toronto");
        host.set_permission_handler(None);
        assert_eq!(session.repl_eval("idle.userState === null").0, "true");
        let out = env_eval("http://example.test/", "typeof IdleDetector");
        assert_eq!(out.value.as_deref(), Some("undefined"));
    }

    #[test]
    fn embedder_media_permissions_and_track_lifetimes() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        #[derive(Default)]
        struct Devices(AtomicUsize);
        impl MediaDeviceBridge for Devices {
            fn open_stream(
                &self,
                origin: &str,
                video: bool,
                audio: bool,
            ) -> Result<MediaStreamGrant, String> {
                assert_eq!(origin, "https://example.test");
                Ok(MediaStreamGrant {
                    stream_id: 5,
                    video,
                    audio,
                    video_label: "Camera".into(),
                    audio_label: "Microphone".into(),
                })
            }
            fn stop_stream(&self, id: u64) {
                assert_eq!(id, 5);
                self.0.fetch_add(1, Ordering::SeqCst);
            }
            fn enumerate_devices(&self) -> Vec<(String, String, String)> {
                vec![("videoinput".into(), "v".into(), "Camera".into())]
            }
        }
        let devices = Arc::new(Devices::default());
        let host = HostContext::default();
        let _guard = host.enter();
        host.set_media_device_bridge(Some(devices.clone()));
        host.set_permission_handler(Some(Arc::new(|_, _, _| PermissionStatus::Granted)));
        let script="var stream; navigator.mediaDevices.getUserMedia({video:true,audio:true}).then(s=>stream=s)";
        let (session, _, outputs) = Session::new(
            html::parse("<body></body>"),
            vec![script.to_owned()],
            Vec::new(),
            HashMap::new(),
            "https://example.test/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs[0].error.is_none(), "{:?}", outputs[0]);

        assert_eq!(session.repl_eval("var first=stream.getTracks()[0];first.stop();first.stop();[first.readyState,stream.active].join()").0,"ended,true");
        assert_eq!(devices.0.load(Ordering::SeqCst), 0);
        assert_eq!(
            session
                .repl_eval("stream.getAudioTracks()[0].stop();stream.active")
                .0,
            "false"
        );
        assert_eq!(devices.0.load(Ordering::SeqCst), 1);
        host.set_permission_handler(None);
        session.repl_eval(
            "var count=-1;navigator.mediaDevices.enumerateDevices().then(d=>count=d.length)",
        );
        assert_eq!(session.repl_eval("count").0, "0");
    }

    #[test]
    fn embedder_page_events_and_passkey_availability() {
        struct Auth;
        impl passkeys::SessionProvider for Auth {
            fn platform_available(&self) -> bool {
                true
            }
            fn perform(
                &self,
                _: &mut passkeys::Request,
                _: std::sync::mpsc::Receiver<()>,
            ) -> passkeys::Outcome {
                Err(passkeys::DENIED)
            }
        }
        let host = HostContext::default();
        let _guard = host.enter();
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sent = events.clone();
        host.set_page_bridge_handler(Some(Arc::new(move |event| {
            sent.lock().unwrap().push(event)
        })));
        host.set_passkey_provider(Some(Arc::new(Auth)));
        host.set_permission_handler(Some(Arc::new(|_, _, _| PermissionStatus::Granted)));
        let script = r#"
          var available=false,clicks=0,paused=false;
          PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable().then(v=>available=v);
          var n=new Notification('Hello');
          n.onclick=()=>clicks++;
          navigator.mediaSession.metadata=new MediaMetadata({title:'Song'});
          navigator.mediaSession.setActionHandler('pause',()=>paused=true);
        "#;
        let (session, _, outputs) = Session::new(
            html::parse("<body></body>"),
            vec![script.to_owned()],
            Vec::new(),
            HashMap::new(),
            "https://example.test/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs[0].error.is_none(), "{:?}", outputs[0]);

        let id = events
            .lock()
            .unwrap()
            .iter()
            .find_map(|event| match event {
                PageEvent::Notification { id, title, .. } if title == "Hello" => Some(*id),
                _ => None,
            })
            .unwrap();
        assert!(events.lock().unwrap().iter().any(|event|matches!(event,PageEvent::MediaSession{title,actions,..} if title=="Song" && actions.contains(&"pause"))));
        session.dispatch_notification_event(id, "click");
        session.dispatch_media_action("pause");
        assert_eq!(
            session.repl_eval("[available,clicks,paused].join()").0,
            "true,1,true"
        );
        session.repl_eval("n.close();n.close()");
        session.dispatch_notification_event(id, "click");
        assert_eq!(session.repl_eval("clicks").0, "1");
        assert_eq!(
            events
                .lock()
                .unwrap()
                .iter()
                .filter(|event| matches!(event, PageEvent::CloseNotification(_)))
                .count(),
            1
        );
    }

    #[test]
    fn media_time_ranges_are_independent_read_only_snapshots() {
        let mut engine = Engine::new();
        let ctx = engine.ctx();
        install_host_state(
            ctx,
            HostState::new(Rc::new(RefCell::new(html::parse("<video></video>")))),
        );
        install_browser_environment(ctx, "https://example.test/").unwrap();
        let ranges = environment::time_ranges(ctx, vec![(0.25, 1.), (2., 3.5)])
            .unwrap_or_else(|_| panic!("failed to expose media ranges"));
        ctx.member_set(&ctx.global_this(), "ranges", ranges)
            .unwrap_or_else(|_| panic!("failed to expose media ranges"));
        let out = eval_source(
            ctx,
            r#"
            const v = document.querySelector('video');
            function throws(name, fn) {
                try { fn(); } catch (error) { return error.name === name; }
                return false;
            }
            const empty = [v.played, v.buffered, v.seekable, new Audio().played];
            [empty.every(r => r instanceof TimeRanges && r.length === 0 &&
                throws('IndexSizeError', () => r.start(0)) &&
                throws('IndexSizeError', () => r.end(0))),
             v.played !== v.played, !Reflect.set(ranges, 'length', 0),
             ranges.length === 2, ranges.start(0) === 0.25, ranges.end(1) === 3.5,
             ranges.start(1.9) === 2, ranges.end(4294967296) === 1,
             throws('IndexSizeError', () => ranges.start(-1)),
             throws('TypeError', () => ranges.end()),
             throws('TypeError', () => new TimeRanges()),
             throws('TypeError', () => ranges.start.call({}, 0))
            ].every(Boolean)
        "#,
            "media-ranges",
        );
        assert_eq!(out.value.as_deref(), Some("true"), "{:?}", out.error);
    }

    #[test]
    fn audio_play_pause_and_seek_are_per_element() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const a = new Audio("silent.mp3"), other = new Audio();
            document.body.appendChild(a);
            a.play();
            const playing = !a.paused && other.paused;
            a.pause();
            a.currentTime = 1;
            [playing, a.paused, a.currentTime === 1, other.currentTime === 0,
             a.canPlayType('audio/mpeg') === 'maybe', a.canPlayType('audio/ogg') === ''].every(Boolean)
        "#,
        );
        assert_eq!(out.value.as_deref(), Some("true"), "{:?}", out.error);
    }

    #[test]
    fn media_elements_share_playback_methods_and_audio_constructs_a_node() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const audio = new Audio("clip.mp3"), video = document.createElement("video");
            document.body.appendChild(audio);
            [audio instanceof Audio, audio instanceof HTMLAudioElement,
             audio instanceof HTMLMediaElement, video instanceof HTMLMediaElement,
             HTMLVideoElement.__proto__ === HTMLMediaElement,
             video.play === HTMLMediaElement.prototype.play,
             audio.canPlayType === video.canPlayType, !("play" in document.body),
             document.querySelector("audio") === audio, audio.preload === "auto",
             audio.src === "https://example.test/clip.mp3",
             !new Audio().hasAttribute("src"), new Audio("").hasAttribute("src"),
             audio.paused, audio.volume === 1, audio.currentTime === 0,
             (() => { try { Audio(); } catch(e) { return e instanceof TypeError; } })()
            ].every(Boolean)
            "#,
        );
        assert_eq!(out.value.as_deref(), Some("true"), "{:?}", out.error);
    }

    #[test]
    fn traversal_filters_distinguish_skipping_from_pruning() {
        let out = env_eval(
            "https://example.test/",
            r#"
            let r=document.createElement('main');
            r.innerHTML='<div><b>a</b></div><p><i>b</i></p><u>c</u>';
            let f={acceptNode(n){if(this!==f || n.nodeType!==1) throw Error();
                return n.localName==='div'?3:n.localName==='p'?2:1}};
            let w=document.createTreeWalker(r,NodeFilter.SHOW_ELEMENT,f);
            let it=document.createNodeIterator(r,1,f), names=[], n;
            while(n=it.nextNode()) names.push(n.localName);
            [w.root===r,w.filter===f,w.firstChild().localName,w.nextSibling().localName,
             w.previousSibling().localName,w.parentNode()===r,w.lastChild().localName,
             w.previousNode().localName,w.nextNode().localName,w.nextNode()===null,
             names.join(','),document.createNodeIterator(r,null).nextNode()===null,
             document.createTreeWalker(r).whatToShow===NodeFilter.SHOW_ALL].join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("true|true|b|u|b|true|u|b|u|true|main,b,i,u|true|true"),
            "{:?}",
            out.error
        );
    }

    #[test]
    fn iterator_filter_can_remove_its_own_candidate() {
        let doc = html::parse("<body><i></i><b></b><u></u></body>");
        let script = r#"
            let reverse=false;
            const it=document.createNodeIterator(document.body,1,n=>{
                if (reverse && n.localName==='u') {n.remove();return 2}
                if (reverse && n.localName==='b') n.remove();
                return 1;
            });
            while (it.nextNode()) {}
            reverse=true;
            [it.previousNode().localName, it.previousNode().localName].join('|')
        "#;
        let (_, out) = run_with_dom(doc, vec![script.into()], "https://example.test/");
        assert_eq!(out[0].value.as_deref(), Some("b|i"), "{out:?}");
    }

    #[test]
    fn traversal_repositions_live_iterators_on_removal() {
        let out = env_eval(
            "https://example.test/",
            r#"
            let r=document.createElement('main');
            r.innerHTML='<p><b>a</b></p><i>b</i>';
            let a=document.createNodeIterator(r,4), b=document.createNodeIterator(r,4);
            a.nextNode(); a.previousNode(); b.nextNode();
            let p=r.firstChild, i=r.lastChild;
            r.removeChild(p);
            let checks=[a.pointerBeforeReferenceNode,a.referenceNode===i,
                b.referenceNode===r,!b.pointerBeforeReferenceNode,b.nextNode()===i.firstChild];
            a.nextNode(); a.previousNode(); r.removeChild(i);
            checks.push(!a.pointerBeforeReferenceNode,a.referenceNode===r);
            r.appendChild(p); checks.push(a.nextNode()===p.firstChild.firstChild);
            i.appendChild(p); checks.push(a.referenceNode===r && a.nextNode()===null);
            checks.join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("true|true|true|true|true|true|true|true|true"),
            "{:?}",
            out.error
        );
    }

    #[test]
    fn traversal_filter_reentrancy_and_mutations() {
        let out = env_eval(
            "https://example.test/",
            r#"
            let r=document.createElement('main'), errors=[], calls=0;
            r.innerHTML='<p></p>';
            let w=document.createTreeWalker(r,1,n=>{
                if(++calls===1) return w.nextNode();
                if(calls===2) throw Error('stop');
                if(calls===3){n.appendChild(document.createElement('i'));return 3}
                return 1;
            });
            try{w.nextNode()}catch(e){errors.push(e.name)}
            try{w.nextNode()}catch(e){errors.push(e.message)}
            try{w.currentNode=null}catch(e){errors.push(e.name)}
            errors.push(w.currentNode===r,w.nextNode().localName);
            w.currentNode=r;
            errors.push(w.nextNode()===r.firstChild);
            errors.join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("InvalidStateError|stop|TypeError|true|i|true"),
            "{:?}",
            out.error
        );
    }

    #[test]
    fn url_params_stay_live_across_iteration_and_reentrant_coercion() {
        let result = env_eval(
            "https://example.test/",
            r#"
            let u = new URL('https://example.org/?a=1&b=2');
            let p = u.searchParams, seen = [];
            p.forEach(function(v, k) {
                seen.push(k + v);
                if (k === 'a') p.append('c', '☃');
            });
            let it = p.keys(), a = it.next().value;
            u.search = '?c=3&d=4';
            let d = it.next().value;
            p.set("z", {toString() { p.append('a','x'); return 'a b'; }});
            p.sort();
            [seen.join(','), a, d, p === u.searchParams, u.search, new URLSearchParams(p).toString()].join('|')
        "#,
        );
        assert_eq!(
            result.value.as_deref(),
            Some("a1,b2,c☃|a|d|true|?a=x&c=3&d=4&z=a+b|a=x&c=3&d=4&z=a+b"),
            "{:?}",
            result.error
        );
    }

    #[test]
    fn computed_inset_uses_used_value_for_positioned_box() {
        // position:absolute element with explicit top/left in a positioned container: the set sides
        // resolve to their own px; an auto side resolves to the used value derived from the
        // containing block geometry (CSSOM resolved value). For the all-auto static-position case the
        // value is the box's hypothetical in-flow offset within the containing block.
        let out = env_eval(
            "https://example.com/",
            r#"
              var cb = document.createElement('div');
              cb.style.cssText = 'position:relative; width:200px; height:100px; padding:0;';
              var inner = document.createElement('div');
              cb.appendChild(inner);
              var t = document.createElement('div');
              inner.appendChild(t);
              document.body.appendChild(cb);

              // Set top/left, leave bottom/right auto (auto vs set -> used value = basis - opposite).
              t.style.cssText = 'position:absolute; top:10px; left:20px; width:0; height:0;';
              var cs = getComputedStyle(t);
              var r1 = [cs.top, cs.left, cs.bottom, cs.right].join(',');

              // All-auto: every side resolves to the static position (in-flow origin offset).
              t.style.cssText = 'position:absolute; width:0; height:0;';
              var cs2 = getComputedStyle(t);
              var r2 = [cs2.top, cs2.left].join(',');
              r1 + '|' + r2
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        // top=10, left=20 as set; bottom = 100 - 10 - 0 = 90; right = 200 - 20 - 0 = 180.
        // Static position: the box is the first in-flow content of the cb (no padding/border), so
        // both top and left resolve to 0px.
        assert_eq!(out.value.as_deref(), Some("10px,20px,90px,180px|0px,0px"));
    }

    #[test]
    fn named_global_resolves_element_by_id() {
        // HTML named-properties-on-window: a bare global resolves to the element with that id, and is
        // overridable by assignment (so `var name = ...` in author code doesn't throw).
        let out = env_eval(
            "https://example.com/",
            r#"
              var d = document.createElement('div');
              d.id = 'widget';
              d.style.cssText = 'position:absolute; top:7px;';
              document.body.appendChild(d);
              // Re-run the named-global install (the env install ran before this script created #widget).
              hostTestBridge.__installNamedGlobals();
              var byName = (typeof widget === 'object' && widget !== null) ? widget.id : '(none)';
              var top = getComputedStyle(widget).top;
              byName + ',' + top
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("widget,7px"));
    }

    #[test]
    fn startup_can_probe_browser_prototypes_and_clear_console_output() {
        let out = env_eval(
            "https://example.com/",
            r#"
            console.log('before');
            console.clear();
            console.log('after');
            let illegal = false;
            try { new Navigator(); } catch (e) { illegal = e instanceof TypeError; }
            illegal && Object.getPrototypeOf(navigator) === Navigator.prototype &&
              navigator instanceof Navigator && navigator.constructor === Navigator &&
              Object.prototype.toString.call(navigator) === '[object Navigator]' &&
              Object.getPrototypeOf(RTCPeerConnection.prototype) === EventTarget.prototype
            "#,
        );
        assert_eq!(out.value.as_deref(), Some("true"), "{out:?}");
        assert_eq!(out.console, ["after"]);
    }

    #[test]
    fn audio_context_tracks_state_and_owns_independent_pcm_channels() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const ac = new AudioContext({sampleRate: 44100});
            const other = new AudioContext();
            const b = ac.createBuffer(2, 800, 8000);
            let changes = 0;
            ac.addEventListener('statechange', () => changes++);
            b.getChannelData(0)[3] = 0.5;
            ac.suspend();
            const frozen = ac.currentTime;
            ac.suspend();
            const paused = ac.state === 'suspended' && frozen === ac.currentTime;
            ac.resume();
            ac.close();
            ac.resume().catch(e => console.log(e.name));
            ac instanceof EventTarget && ac.sampleRate === 44100 && paused &&
              other.state === 'running' && ac.state === 'closed' && changes === 3 &&
              b instanceof AudioBuffer && b.numberOfChannels === 2 && b.length === 800 &&
              b.sampleRate === 8000 && b.duration === 0.1 &&
              b.getChannelData(0) instanceof Float32Array &&
              b.getChannelData(0)[3] === 0.5 && b.getChannelData(1)[3] === 0
            "#,
        );
        assert_eq!(out.value.as_deref(), Some("true"), "{out:?}");
        assert_eq!(out.console, ["InvalidStateError"]);
    }

    #[test]
    fn web_audio_rejects_invalid_rates_dimensions_and_channels() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const b = new AudioBuffer({length: 16, sampleRate: 48000});
            const failures = [];
            for (const fn of [
                () => new AudioContext({sampleRate: 0}),
                () => new AudioBuffer({numberOfChannels: 33, length: 16, sampleRate: 48000}),
                () => b.getChannelData(1),
                () => b.getChannelData.call({}, 0),
            ]) { try { fn() } catch(e) { failures.push(e.name) } }
            failures.join(',')
            "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("NotSupportedError,NotSupportedError,IndexSizeError,TypeError"),
            "{out:?}"
        );
    }

    #[test]
    fn peer_connections_have_independent_state_and_report_unavailable_transport() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const pc = new RTCPeerConnection(), other = new RTCPeerConnection({});
            let fired = false;
            pc.addEventListener('probe', () => fired = true);
            pc.dispatchEvent(new Event('probe'));
            pc.createOffer().catch(e => console.log(e.name));
            pc.close();
            pc.close();
            pc.createOffer().catch(e => console.log(e.name));
            let illegal = false;
            try { pc.close.call({}); } catch (e) { illegal = e instanceof TypeError; }
            fired && illegal && pc instanceof EventTarget && pc.connectionState === 'closed' &&
              pc.iceConnectionState === 'closed' && pc.signalingState === 'closed' &&
              other.connectionState === 'new' && other.signalingState === 'stable' &&
              other.getSenders().length === 0 && other.getReceivers().length === 0 &&
              other.getTransceivers().length === 0
            "#,
        );
        assert_eq!(out.value.as_deref(), Some("true"), "{out:?}");
        assert_eq!(out.console, ["NotSupportedError", "InvalidStateError"]);
    }

    #[test]
    fn navigator_uses_the_network_identity() {
        let ua = browser_identity::user_agent();
        let out = env_eval(
            "https://example.com/",
            "[navigator.userAgent, navigator.appVersion, navigator.platform].join('|')",
        );
        assert_eq!(
            out.value,
            Some(format!(
                "{ua}|{}|{}",
                ua.strip_prefix("Mozilla/").unwrap_or(ua),
                browser_identity::NAVIGATOR_PLATFORM
            ))
        );
    }

    #[test]
    fn navigator_exposes_empty_plugin_and_mime_collections() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const plugins = navigator.plugins, types = navigator.mimeTypes;
            const absent = plugins.namedItem("Shockwave Flash") === null &&
                types.namedItem("application/x-shockwave-flash") === null;
            const empty = [plugins, types].every(list => list.length === 0 &&
                !Array.isArray(list) && list.item(0) === null && list[0] === undefined &&
                [...list].length === 0);
            let rejected = 0;
            for (const op of [() => plugins.item(), () => types.namedItem(),
                              () => plugins.namedItem.call(types, "test"),
                              () => new PluginArray(), () => new MimeTypeArray()]) {
                try { op(); } catch (err) { if (err instanceof TypeError) rejected++; }
            }
            absent && empty && plugins instanceof PluginArray && types instanceof MimeTypeArray &&
                plugins.refresh() === undefined && navigator.plugins === plugins &&
                navigator.mimeTypes === types && rejected === 5
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true"));
    }

    #[test]
    fn navigator_is_a_real_enumerable_object() {
        let out = env_eval(
            "https://example.com/foo?q=1#h",
            "typeof navigator === 'object' && Object.keys(navigator).length > 0 \
             && typeof navigator.userAgent === 'string' && navigator.userAgent.length > 0",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true"));
    }

    #[test]
    fn object_keys_and_assign_do_not_throw_on_apis() {
        // The original google.com failure: feature-detection runs Object.keys/Object.assign over
        // navigator / matchMedia results. These must succeed without throwing.
        let out = env_eval(
            "https://example.com/",
            "var a = Object.assign({}, navigator); var b = Object.keys(matchMedia('x')); \
             var c = Object.assign({}, getComputedStyle(document.body)); 'ok'",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("ok"));
    }

    #[test]
    fn history_prototype_methods_support_router_initialization() {
        let out = env_eval(
            "https://example.com/start",
            r#"
            const replace = History.prototype.replaceState.bind(history);
            history.replaceState = () => { throw Error("router hook"); };
            replace({page: 1}, "", "/first");
            const first = history.state.page === 1 && history.length === 1 &&
                location.pathname === "/first";
            History.prototype.pushState.call(history, {page: 2}, "", "/second");
            let rejected = 0;
            for (const op of [() => new History(),
                              () => History.prototype.replaceState.call({}, {}, "", "/bad")]) {
                try { op(); } catch (err) { if (err instanceof TypeError) rejected++; }
            }
            first && history instanceof History && rejected === 2 &&
                history.length === 2 && history.state.page === 2 &&
                location.pathname === "/second"
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true"));
    }

    #[test]
    fn location_is_parsed_from_url() {
        let out = env_eval(
            "https://example.com/foo?q=1#h",
            "[location.hostname, location.pathname, location.search, location.hash, location.protocol, location.origin].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("example.com|/foo|?q=1|#h|https:|https://example.com")
        );
    }

    #[test]
    fn location_with_port_and_no_path() {
        let out = env_eval(
            "http://localhost:8080",
            "[location.hostname, location.port, location.pathname, location.protocol].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("localhost|8080|/|http:"));
    }

    #[test]
    fn location_url_setters_convert_lone_surrogates_to_usvstring() {
        let out = env_eval(
            "https://example.com/base",
            r#"
              var lone = String.fromCharCode(0xd999);
              location.hash = lone;
              var hash = location.hash;
              location.href = "about:blank#" + lone;
              var href = location.href;
              [hash, href].join("|")
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("#%EF%BF%BD|about:blank#%EF%BF%BD")
        );
    }

    #[test]
    fn session_storage_named_access_and_reentrant_coercion() {
        let out = env_eval(
            "https://example.com/",
            r#"
            var s = sessionStorage;
            s.b = {toString:function(){s.a = 1; return "two";}};
            var log = [s.length, s.getItem("b"), s.key(0), Object.keys(s).join(), "a" in s];
            delete s.a;
            log.push(s.length, s.getItem("a") === null, s.key(0));
            s.clear();
            log.push(s.length, Object.keys(s).length);
            log.join("|")
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("2|two|a|a,b|true|1|true|b|0|0"),
            "{out:?}"
        );
    }

    #[test]
    fn local_storage_round_trips_and_tracks_length() {
        let out = env_eval(
            "https://example.com/",
            "localStorage.setItem('k', 'v'); var got = localStorage.getItem('k'); \
             got + '|' + localStorage.length",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("v|1"));
    }

    #[test]
    fn match_media_returns_non_matching_list() {
        let out = env_eval(
            "https://example.com/",
            "!matchMedia('(max-width: 600px)').matches && \
             matchMedia('(min-width:601px)and (min-height:1px)').matches",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true"));
    }

    #[test]
    fn get_computed_style_returns_real_values() {
        // The body is a real element (UA sheet -> display:block); getComputedStyle now surfaces the
        // in-Session cascade instead of the old "" stub.
        let out = env_eval(
            "https://example.com/",
            "var s = getComputedStyle(document.body); \
             [s.getPropertyValue('display'), s.display, s.getPropertyValue('color').slice(0,4)].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("block|block|rgb("));
    }

    #[test]
    fn add_event_listener_exists_on_window_and_document() {
        let out = env_eval(
            "https://example.com/",
            "[typeof window.addEventListener, typeof document.addEventListener, \
              typeof window.dispatchEvent, typeof document.removeEventListener].join(',')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("function,function,function,function")
        );
    }

    #[test]
    fn dom_content_loaded_listener_fires_during_drain() {
        // A DOMContentLoaded handler registered by a page script must actually run (lifecycle
        // dispatch in the drain). We observe it via captured console output.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"document.addEventListener("DOMContentLoaded", function () { console.log("dcl-fired"); });
                    window.addEventListener("load", function () { console.log("load-fired"); });"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        let all: Vec<String> = out.iter().flat_map(|o| o.console.clone()).collect();
        assert!(
            all.iter().any(|l| l == "dcl-fired"),
            "DOMContentLoaded did not fire: {all:?}"
        );
        assert!(
            all.iter().any(|l| l == "load-fired"),
            "load did not fire: {all:?}"
        );
    }

    #[test]
    fn xhr_and_upload_inherit_event_target_methods() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const xhr = new XMLHttpRequest(), upload = xhr.upload;
            const proto = EventTarget.prototype;
            const add = proto.addEventListener;
            let calls = 0, events = [];
            proto.addEventListener = function (...args) {
                calls++;
                return add.apply(this, args);
            };
            xhr.addEventListener("readystatechange", () => events.push(xhr.readyState));
            upload.addEventListener("progress", () => events.push("upload"));
            xhr.open("GET", "/test");
            upload.dispatchEvent(new Event("progress"));
            [xhr instanceof XMLHttpRequestEventTarget, upload instanceof XMLHttpRequestUpload,
             upload instanceof XMLHttpRequestEventTarget, xhr instanceof EventTarget,
             XMLHttpRequest.prototype.addEventListener === proto.addEventListener,
             calls, ...events].join(",")
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("true,true,true,true,true,2,1,upload")
        );
    }

    #[test]
    fn web_locks_wait_for_callback_promises_and_release_on_errors() {
        let out = env_eval(
            "https://locks.example.test/",
            r#"
            const seen = [];
            const first = navigator.locks.request("startup", async lock => {
                seen.push(lock.name, lock.mode);
                await Promise.resolve();
                seen.push("finished");
                return 42;
            });
            const second = navigator.locks.request("startup", () => {
                seen.push("next");
                throw new Error("failed");
            }).catch(e => e.message);
            const third = navigator.locks.request("startup", () => "released");
            seen.push("sync");
            Promise.all([first, second, third]).then(values => console.log(seen.concat(values).join(",")));
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.console,
            ["sync,startup,exclusive,finished,next,42,failed,released"]
        );
    }

    #[test]
    fn web_locks_respect_writer_order_and_report_contention() {
        let out = env_eval(
            "https://queue.locks.test/",
            r#"
            const locks = navigator.locks, seen = [];
            let release;
            const wait = new Promise(resolve => release = resolve);
            locks.request("x", {mode:"shared"}, () => {seen.push("a"); return wait});
            locks.request("x", {mode:"shared"}, () => {seen.push("b"); release()});
            locks.request("x", () => seen.push("writer"));
            locks.request("x", {mode:"shared"}, () => console.log(seen.join(",")));
            locks.request("x", {ifAvailable:true,mode:"shared"}, lock => console.log(lock === null));
            locks.query().then(q => console.log(q.held.length, q.pending.length, q.pending[0].mode));
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.console, ["2 2 exclusive", "true", "a,b,writer"]);
    }

    #[test]
    fn web_locks_cancel_waiters_and_reject_displaced_owners() {
        let out = env_eval(
            "https://cancel.locks.test/",
            r#"
            const locks = navigator.locks, aborter = new AbortController();
            const owner = locks.request("x", () => new Promise(() => {})).catch(e => e.name);
            const pending = locks.request("x", {signal:aborter.signal}, () => "unexpected").catch(e => e);
            aborter.abort("cancelled");
            const replacement = locks.request("x", {steal:true}, lock => lock.name);
            Promise.all([owner,pending,replacement]).then(values => console.log(values.join(",")));
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.console, ["AbortError,cancelled,x"]);
    }

    #[test]
    fn webauthn_passkey_ceremonies() {
        let open = |url| {
            let (session, _, _) = Session::new(
                html::parse("<body>"),
                vec![],
                Vec::new(),
                HashMap::new(),
                url,
                no_fetch(),
                no_request(),
                no_ws(),
                noop_cookie_get(),
                noop_cookie_set(),
                None,
            );
            session
        };
        assert_eq!(
            open("http://passkeys.test/")
                .repl_eval("typeof navigator.credentials")
                .0,
            "undefined"
        );
        let s = open("https://login.passkeys.test:8443/path");
        assert_eq!(s.repl_eval(r#"
            var input={challenge:"-_8",user:{id:"Bw"},excludeCredentials:[{type:"public-key",id:"AQ"}]};
            var parsed=PublicKeyCredential.parseCreationOptionsFromJSON(input);
            [input.user.id, new Uint8Array(parsed.user.id)[0],new Uint8Array(parsed.challenge)[1],
             new Uint8Array(parsed.excludeCredentials[0].id)[0]].join("|")
        "#).0,"Bw|7|255|1");
        assert_eq!(s.repl_eval(r#"
            var results=[], challenge=new Uint8Array([0,251,255]).subarray(1);
            navigator.credentials.get({publicKey:{rpId:"evil.test",challenge}}).catch(e=>results.push(e.name));
            navigator.credentials.get({signal:{aborted:true,reason:"aborted"},publicKey:{challenge}}).catch(e=>results.push(e));
            navigator.credentials.create({publicKey:{
              rp:{id:"passkeys.test",name:"Test"},challenge,
              user:{id:new Uint8Array([7]),name:"a",displayName:"A"},
              pubKeyCredParams:[{type:"public-key",alg:-7}],authenticatorSelection:{residentKey:"required"}
            }}).then(key=>{
              const data=JSON.parse(new TextDecoder().decode(key.response.clientDataJSON));
              results.push(key instanceof Credential,key instanceof PublicKeyCredential,
                key.response instanceof AuthenticatorAttestationResponse,data.origin,data.type,data.challenge,
                key.id,key.toJSON().response.attestationObject,new Uint8Array(key.response.clientDataJSON).at(-1));
              return navigator.credentials.get({publicKey:{challenge,rpId:"passkeys.test",allowCredentials:[{type:key.type,id:key.rawId}]}});
            }).then(key=>{
              const json=JSON.parse(JSON.stringify(key));
              results.push(key.response instanceof AuthenticatorAssertionResponse,json.response.signature,json.response.userHandle,"done")
            }).catch(e=>results.push(String(e),"done"));
            navigator.credentials instanceof CredentialsContainer
        "#).0,"true");
        for _ in 0..100 {
            s.tick();
            if s.repl_eval("results.includes('done')").0 == "true" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(s.repl_eval("results.join('|')").0,"SecurityError|aborted|true|true|true|https://login.passkeys.test:8443|webauthn.create|-_8|-_8|AQI|32|true|BA|Bw|done");
    }

    #[test]
    fn web_locks_release_on_session_drop_and_isolate_origins() {
        let open = |url| {
            let (session, _, outputs) = Session::new(
                html::parse("<body>"),
                vec![r#"var acquired = false;
                    navigator.locks.request("x", () => {
                        acquired = true;
                        return new Promise(() => {});
                    });"#
                    .to_string()],
                Vec::new(),
                HashMap::new(),
                url,
                no_fetch(),
                no_request(),
                no_ws(),
                noop_cookie_get(),
                noop_cookie_set(),
                None,
            );
            assert_eq!(outputs[0].error, None);
            session
        };
        let first = open("https://session.locks.test/");
        let second = open("https://session.locks.test/other");
        let unrelated = open("https://other.locks.test/");
        assert_eq!(first.repl_eval("acquired").0, "true");
        assert_eq!(unrelated.repl_eval("acquired").0, "true");
        assert_eq!(second.repl_eval("acquired").0, "false");
        drop(first);
        second.tick();
        assert_eq!(second.repl_eval("acquired").0, "true");
    }

    #[test]
    fn web_locks_are_unavailable_on_insecure_origins() {
        let out = env_eval("http://locks.example.test/", "typeof navigator.locks");
        assert_eq!(out.value.as_deref(), Some("undefined"));
    }

    #[test]
    fn fetch_and_xhr_are_present() {
        let out = env_eval(
            "https://example.com/",
            "[typeof fetch, typeof XMLHttpRequest, typeof btoa, typeof atob, \
              typeof structuredClone, typeof requestIdleCallback].join(',')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("function,function,function,function,function,function")
        );
    }

    #[test]
    fn btoa_atob_round_trip() {
        let out = env_eval("https://example.com/", "atob(btoa('hello world'))");
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("hello world"));
    }

    #[test]
    fn abort_controller_aborts_and_fires_event() {
        let out = env_eval(
            "https://example.com/",
            "var c = new AbortController(); var fired = false; \
             c.signal.addEventListener('abort', function () { fired = true; }); \
             var a0 = c.signal.aborted; c.abort(); \
             [a0, c.signal.aborted, fired, c.signal.reason.name].join(',')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("false,true,true,AbortError"));
    }

    #[test]
    fn abort_signal_dispatches_real_event_once() {
        let out = env_eval(
            "https://example.com/",
            "var c = new AbortController(); var onCount = 0; var listenerCount = 0; \
             var validEvent = true; \
             c.signal.onabort = function (event) { \
               onCount++; validEvent = validEvent && event instanceof Event && \
                 event.target === c.signal && event.currentTarget === c.signal; \
             }; \
             c.signal.addEventListener('abort', function (event) { \
               listenerCount++; validEvent = validEvent && event instanceof Event && \
                 event.target === c.signal && event.currentTarget === c.signal; \
             }); \
             c.abort(); c.abort(); \
             [onCount, listenerCount, validEvent].join(',')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("1,1,true"));
    }

    #[test]
    fn websocket_delivery_dispatches_real_event_once() {
        let out = env_eval(
            "https://example.com/",
            "var ws = new WebSocket('ws://example.com/socket'); \
             var onCount = 0; var listenerCount = 0; var validEvent = true; \
             ws.onmessage = function (event) { \
               onCount++; validEvent = validEvent && event instanceof Event && \
                 event.target === ws && event.currentTarget === ws && event.data === 'hello'; \
             }; \
             ws.addEventListener('message', function (event) { \
               listenerCount++; validEvent = validEvent && event instanceof Event && \
                 event.target === ws && event.currentTarget === ws && event.data === 'hello'; \
             }); \
             hostTestBridge.__wsDeliver(ws.__wsid, 1, 'hello'); \
             [onCount, listenerCount, validEvent].join(',')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("1,1,true"));
    }

    #[test]
    fn service_worker_container_and_interfaces_present() {
        // navigator.serviceWorker is a real ServiceWorkerContainer (EventTarget) exposing the
        // registration methods, with the lifecycle interface objects defined globally.
        let out = env_eval(
            "https://example.com/",
            "var c = navigator.serviceWorker; \
             [typeof c.register, typeof c.getRegistration, typeof c.getRegistrations, \
              c instanceof ServiceWorkerContainer, String(c.controller), typeof c.ready.then, \
              typeof ServiceWorker, typeof ServiceWorkerRegistration, \
              Object.prototype.toString.call(c)].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("function|function|function|true|null|function|function|function|[object ServiceWorkerContainer]")
        );
    }

    #[test]
    fn service_worker_register_validation_rejections() {
        // register()/getRegistration() reject synchronously (no script fetch) for a non-http(s)
        // scope scheme and an encoded slash in the scope (TypeError), and for a cross-origin
        // documentURL (SecurityError). The reasons are observed after the microtask drain.
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
              var b = document.body;
              var rej = function (attr) {
                return function (e) { b.setAttribute(attr, (e && e.name) || String(e)); };
              };
              navigator.serviceWorker.register('sw.js', { scope: 'data:text/html,' })
                .then(function () { b.setAttribute('data-scheme', 'resolved'); }, rej('data-scheme'));
              navigator.serviceWorker.register('sw.js', { scope: 'scope%2fx' })
                .then(function () { b.setAttribute('data-encoded', 'resolved'); }, rej('data-encoded'));
              navigator.serviceWorker.getRegistration('http://other.example/')
                .then(function () { b.setAttribute('data-xorigin', 'resolved'); }, rej('data-xorigin'));
            "#
            .to_string()],
            "https://example.com/",
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert_eq!(
            attr_of(&doc, body, "data-scheme").as_deref(),
            Some("TypeError")
        );
        assert_eq!(
            attr_of(&doc, body, "data-encoded").as_deref(),
            Some("TypeError")
        );
        assert_eq!(
            attr_of(&doc, body, "data-xorigin").as_deref(),
            Some("SecurityError")
        );
    }

    #[test]
    fn multipart_and_cache_copies_have_independent_bodies() {
        let (doc, _) = doc_with_body("");
        let (_,out)=run_with_dom(doc,vec![r#"
            (async () => {
                const form=new FormData();
                form.append('a','one'); form.append('a','two');
                form.append('upload',new File(['abc'],'a.txt',{type:'text/plain'}));
                const cache=await caches.open('forms');
                const source=new Response(form);
                await cache.put('/data?q=1',source);
                await source.text();
                const copy=await caches.match('/data?q=2',{cacheName:'forms',ignoreSearch:true});
                const parsed=await copy.formData();
                const f=parsed.get('upload');
                const again=await cache.match('/data?q=1');
                console.log([parsed.getAll('a').join(','),f.name,f.type,await f.text(),again.bodyUsed].join('|'));
            })().catch(e=>console.log(String(e)));
        "#.into()],"https://example.com/");
        assert_eq!(
            all_console(&out),
            ["one,two|a.txt|text/plain|abc|false"],
            "{out:?}"
        );
    }

    #[test]
    fn cache_storage_put_match_keys_delete() {
        // CacheStorage/Cache: open a cache, put a Response, match it back (body intact via clone),
        // enumerate keys, then delete. Exercised on the window global (also exposed in workers).
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
              var b = document.body;
              caches.open('v1').then(function (c) {
                return c.put(new Request('https://x/a'), new Response('hello'))
                  .then(function () { return c.match('https://x/a'); })
                  .then(function (r) { return r.text(); })
                  .then(function (t) { b.setAttribute('data-match', t); })
                  .then(function () { return c.keys(); })
                  .then(function (keys) { b.setAttribute('data-keys', keys.length + ':' + keys[0].url); })
                  .then(function () { return caches.has('v1'); })
                  .then(function (h) { b.setAttribute('data-has', String(h)); })
                  .then(function () { return c.delete('https://x/a'); })
                  .then(function (d) { return c.match('https://x/a').then(function (m) { b.setAttribute('data-deleted', d + ':' + (m === undefined)); }); });
              });
            "#
            .to_string()],
            "https://example.com/",
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert_eq!(attr_of(&doc, body, "data-match").as_deref(), Some("hello"));
        assert_eq!(
            attr_of(&doc, body, "data-keys").as_deref(),
            Some("1:https://x/a")
        );
        assert_eq!(attr_of(&doc, body, "data-has").as_deref(), Some("true"));
        assert_eq!(
            attr_of(&doc, body, "data-deleted").as_deref(),
            Some("true:true")
        );
    }

    #[test]
    fn broadcast_channels_share_an_origin_with_unsandboxed_srcdoc_only() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
                const incoming = new BroadcastChannel("events");
                const messages = [];
                incoming.onmessage = e => {
                    messages.push(e.origin + ':' + e.data);
                    document.body.setAttribute("data-messages", messages.join());
                };
                for (const name of ["same", "opaque"]) {
                    const iframe = document.createElement("iframe");
                    if (name === "opaque") iframe.setAttribute("sandbox", "allow-scripts");
                    iframe.srcdoc = "<script>new BroadcastChannel('events').postMessage('" + name + "')<" + "/script>";
                    document.body.appendChild(iframe);
                }
            "#.into()],
            "https://example.test/",
        );
        assert!(out.iter().all(|o| o.error.is_none()), "{out:?}");
        assert_eq!(
            attr_of(&doc, body, "data-messages").as_deref(),
            Some("https://example.test:same")
        );
    }

    #[test]
    fn broadcast_channel_queues_independent_messages_and_honors_close() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
                const sender = new BroadcastChannel("demo");
                const first = new BroadcastChannel("demo");
                const last = new BroadcastChannel("demo");
                const closed = new BroadcastChannel("demo");
                const unrelated = new BroadcastChannel("another");
                const log = [];
                const b = document.body;
                const unexpected = () => b.setAttribute("data-wrong", "yes");
                sender.onmessage = unrelated.onmessage = closed.onmessage = unexpected;
                first.onmessage = e => { log.push(e.origin, e.data.n); e.data.n = 9; };
                last.addEventListener("message", e => {
                    log.push(e.data.n, e.target === last, last instanceof EventTarget);
                    b.setAttribute("data-log", log.join());
                });
                const payload = {n: 1};
                sender.postMessage(payload);
                payload.n = 2;
                closed.close();
                closed.close();
                try { closed.postMessage(null); } catch(e) { log.push(e.name); }
                try { sender.postMessage(() => 1); } catch(e) { log.push(e.name); }
                log.push(sender.name);
                sender.close();
            "#
            .into()],
            "https://example.com/",
        );
        assert!(out.iter().all(|o| o.error.is_none()), "{out:?}");
        assert_eq!(attr_of(&doc, body, "data-wrong"), None);
        assert_eq!(
            attr_of(&doc, body, "data-log").as_deref(),
            Some("InvalidStateError,DataCloneError,demo,https://example.com,1,1,true,true")
        );
    }

    #[test]
    fn only_native_message_delivery_sets_trust() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
                const channel = new MessageChannel();
                const NativeMessage = MessageEvent;
                const sink = new EventTarget();
                sink.addEventListener("message", e => {
                    document.body.setAttribute("data-" + e.data, String(e.isTrusted));
                });
                sink.dispatchEvent(new MessageEvent("message", { data: "synthetic" }));
                function record(e) {
                    document.body.setAttribute("data-" + e.data + "-original",
                        String(e instanceof NativeMessage && e.isTrusted));
                    setTimeout(() => sink.dispatchEvent(e), 0);
                }
                channel.port1.onmessage = record;
                window.onmessage = record;
                window.MessageEvent = function() { throw Error("page constructor"); };
                channel.port1.dispatchEvent = () => { throw Error("page dispatch"); };
                channel.port2.postMessage("port-copy");
                window.postMessage("window-copy", "*");
            "#
            .into()],
            "https://example.com/",
        );
        assert!(out.iter().all(|o| o.error.is_none()), "{out:?}");
        for name in ["data-port-copy-original", "data-window-copy-original"] {
            assert_eq!(
                attr_of(&doc, body, name).as_deref(),
                Some("true"),
                "{out:?}"
            );
        }
        for name in ["data-synthetic", "data-port-copy", "data-window-copy"] {
            assert_eq!(
                attr_of(&doc, body, name).as_deref(),
                Some("false"),
                "{out:?}"
            );
        }
    }

    #[test]
    fn message_channel_entangled_ports_deliver_both_ways() {
        // A MessageChannel's two ports are entangled: postMessage on one delivers a `message` event
        // on the other (after the event-loop turn), in both directions. Assigning onmessage starts
        // the port implicitly.
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
              var b = document.body;
              var mc = new MessageChannel();
              mc.port1.onmessage = function (e) { b.setAttribute('data-on1', e.data); };
              mc.port2.addEventListener('message', function (e) { b.setAttribute('data-on2', e.data); });
              mc.port2.start();
              mc.port2.postMessage('to-1');
              mc.port1.postMessage('to-2');
              b.setAttribute('data-port', String(mc.port1 instanceof MessagePort));
            "#
            .to_string()],
            "https://example.com/",
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert_eq!(attr_of(&doc, body, "data-on1").as_deref(), Some("to-1"));
        assert_eq!(attr_of(&doc, body, "data-on2").as_deref(), Some("to-2"));
        assert_eq!(attr_of(&doc, body, "data-port").as_deref(), Some("true"));
    }

    #[test]
    fn add_event_listener_signal_option_removes_on_abort() {
        let out = env_eval(
            "https://example.com/",
            "var c = new AbortController(); var n = 0; \
             document.addEventListener('ping', function () { n++; }, { signal: c.signal }); \
             document.dispatchEvent(new Event('ping')); c.abort(); document.dispatchEvent(new Event('ping')); \
             String(n)",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("1"));
    }

    #[test]
    fn crypto_random_failure_never_returns_fallback_bytes() {
        let mut engine = Engine::new();
        let ctx = engine.ctx();
        install_host_state(
            ctx,
            HostState::new(Rc::new(RefCell::new(html::parse("<body></body>")))),
        );
        install_browser_environment(ctx, "https://example.test/").unwrap();
        webcrypto::FAIL_RANDOM.set(true);
        let out = eval_source(
            ctx,
            r#"
            var values = new Uint8Array([17, 23]), errors = [];
            try { crypto.getRandomValues(values); } catch (e) { errors.push(e.name); }
            try { crypto.randomUUID(); } catch (e) { errors.push(e.name); }
            errors.join(',') + ':' + values.join(',')
        "#,
            "entropy-failure",
        );
        webcrypto::FAIL_RANDOM.set(false);
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("OperationError,OperationError:17,23")
        );
    }

    #[test]
    fn crypto_get_random_values_fills_nonzero() {
        // Assert the buffer was filled with randomness, not left zeroed. We check that *some* byte
        // is nonzero rather than *every* byte: with a correct RNG any single byte is zero ~1/256 of
        // the time, so `every` over 4 bytes flakes ~1.5% of runs. `some` over 64 bytes only fails
        // if the fill never happened (P(all zero) ≈ (1/256)^64), so it still catches a regression.
        let out = env_eval(
            "https://example.com/",
            "var a = new Uint8Array(64); crypto.getRandomValues(a); \
             a.some(function (x) { return x !== 0; })",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true"));
    }

    #[test]
    fn native_document_factories_preserve_case_and_live_identity() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const ns = "http://www.w3.org/2000/svg";
            const rect = document.createElementNS(ns,"s:rect");
            rect.setAttribute("viewBox", "svg");
            const parent = document.createElement("DIV");
            const fragment = document.createDocumentFragment();
            const nodes = parent.childNodes;
            fragment.appendChild(rect);
            const text = document.createTextNode("a😀");
            fragment.appendChild(text);
            parent.appendChild(fragment);
            const count = text.length;
            text.nodeValue = "changed";
            document.title = "First";
            document.title = "Next";
            [parent.localName, parent.tagName, rect.prefix, rect.localName,
             rect.getAttribute("viewBox"),rect.hasAttribute("viewbox"),
             nodes === parent.childNodes, nodes.length, nodes[0] === rect, rect.ownerDocument === document, count,
             nodes[1].data, document.title, document.querySelectorAll("title").length].join("|")
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("div|DIV|s|rect|svg|false|true|2|true|true|3|changed|Next|1")
        );
    }

    #[test]
    fn svg_native_geometry_and_matrix_operations() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const el = name => document.createElementNS("http://www.w3.org/2000/svg",name);
            const svg=el("svg"), path=el("path"), rect=el("rect");
            path.setAttribute("d","M0 0L3 0L3 4Z M20 0h5");
            rect.setAttribute("width","1in"); rect.setAttribute("height","4");
            const p=path.getPointAtLength(14), b=path.getBBox();
            const m=svg.createSVGMatrix().translate(10,20).rotate(90);
            const q=p.matrixTransform(m), r=q.matrixTransform(m.inverse());
            const t=svg.createSVGTransform();
            t.setRotate(90,2,3);
            let log=[path.getTotalLength(),p.x,p.y,b.width,b.height,
                rect.getTotalLength(), Math.round(q.x),Math.round(q.y),
                Math.round(r.x),Math.round(r.y),t.type,t.angle,
                Math.round(t.matrix.e),Math.round(t.matrix.f)];
            try {m.scale(0).inverse();} catch(e){log.push(e.name);}
            try {SVGMatrix.prototype.rotate.call({},1);} catch(e){log.push(e.name);}
            log.join("|")
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("17|22|0|25|4|200|10|42|22|0|4|90|5|1|InvalidStateError|TypeError"),
            "{out:?}"
        );
    }

    #[test]
    fn native_attributes_preserve_namespace_collisions_and_node_identity() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const el=document.createElement('span'), map=el.attributes;
            el.setAttributeNS('urn:a','p:x','first');
            el.setAttributeNS('urn:b','p:x','second');
            const [first,second]=map;
            const copy=el.cloneNode();
            let log=[map===el.attributes,Object.keys(map).join(','),map['p:x']===first,
              copy.getAttributeNS('urn:b','x'),copy.getAttributeNames().join(',')];
            log.push(map.removeNamedItemNS('urn:a','x')===first,first.ownerElement===null,
              first.value,map[0]===second,el.getAttribute('p:x'));
            first.nodeValue='new';
            map.setNamedItemNS(first);
            log.push(map.item(1)===first,first.ownerElement===el,el.getAttributeNS('urn:a','x'));
            while (map.length) el.removeAttributeNode(map[0]);
            log.push(map.length,second.textContent);
            log.join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("true|0,1|true|second|p:x,p:x|true|true|first|true|second|true|true|new|0|second"),
            "{out:?}"
        );
    }

    #[test]
    fn native_mutations_preserve_ranges_and_fragment_order() {
        let out = env_eval(
            "https://example.test/",
            r#"
          const root=document.createElement('div'), f=document.createDocumentFragment();
          const t=document.createTextNode("a😀bc"), r=document.createRange();
          f.append("x",t);root.appendChild(f);
          r.setStart(t,4);r.setEnd(t,5);
          const tail=t.splitText(3);
          let log=[f.childNodes.length,tail.data,r.startContainer===tail,r.startOffset];
          root.normalize();
          log.push(root.textContent,r.startContainer===root.firstChild,r.startOffset);
          root.firstChild.replaceData(1,3,'z');
          log.push(root.textContent,r.startOffset);
          try { root.firstChild.substringData(-1,1) } catch(e) { log.push(e.name) }
          root.insertAdjacentHTML("afterbegin","<b>1</b><i>2</i>");
          root.lastChild.before(root.children[1],root.children[0]);
          log.push(root.textContent);log.join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("0|bc|true|1|xa😀bc|true|5|xzbc|3|IndexSizeError|21xzbc"),
            "{out:?}"
        );
    }

    #[test]
    fn svg_path_data_commands_and_animation() {
        let out = env_eval(
            "https://example.test/",
            r#"
          const el=n=>document.createElementNS('http://www.w3.org/2000/svg',n);
          const svg=el('svg'),p=el('path'),a=el('animate');
          document.body.appendChild(svg);svg.appendChild(p);
          p.setAttribute('d','m1e1-2 .5.4 A5 6 0 0112 14 Z 123');
          let path=p.getPathData(), log=[path.length,path[1].type,path[1].values.join(','),p.pathSegList[2].sweepFlag];
          p.setPathData(path); log.push(p.getAttribute('d'));
          p.appendChild(a);a.setAttribute('attributeName','d');
          a.setAttribute('from','m10 20 h10 v10 z l10 10');
          a.setAttribute('to','M20 30 H30 V40 Z L40 50');a.setAttribute('dur','2s');
          svg.setCurrentTime(1);
          let list=p.animatedPathSegList;
          log.push(list[1].x,list[2].y,list[4].x,list[4].y);
          log.join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("4|l|0.5,0.4|1|m 10 -2 l 0.5 0.4 A 5 6 0 0 1 12 14 Z|25|35|30|40"),
            "{out:?}"
        );
    }

    #[test]
    fn svg_live_presentation_and_viewport_bounds() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const el=n=>document.createElementNS('http://www.w3.org/2000/svg',n);
            const svg=el("svg"),g=el("g"),r=el("rect"),use=el("use");
            document.body.appendChild(svg);svg.appendChild(g);g.appendChild(r);
            g.setAttribute("fill","red");g.setAttribute("transform","translate(3,4)");
            r.setAttribute("width","8");r.setAttribute("height","6");
            r.setAttribute("transform","scale(2)");
            const style=getComputedStyle(r), log=[style.fill,g.getBBox().width,r.getCTM().e,
                svg.checkIntersection(r,{x:4,y:5,width:3,height:4})];
            r.setAttribute("paint-order","stroke fill markers");
            r.setAttribute("fill",'#0f0'); r.setAttribute("stroke-opacity","0.5");
            log.push(style.fill,style.paintOrder,style.getPropertyValue('stroke-opacity'),
                'strokeWidth' in style,style.length>0,[...style][0]===style.item(0));
            try{style.fill='none'}catch(e){log.push(e.name)}
            g.setAttribute('id','group');use.setAttribute('href','#group');g.appendChild(use);
            log.push(g.getBBox().width);
            log.join('|')
        "#,
        );
        assert_eq!(out.value.as_deref(),Some("rgb(255, 0, 0)|16|3|true|rgb(0, 255, 0)|stroke|0.5|true|true|true|NoModificationAllowedError|16"),"{out:?}");
    }

    #[test]
    fn svg_list_items_follow_attributes_until_detached() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const el=n=>document.createElementNS('http://www.w3.org/2000/svg',n);
            const t=el("text"), group=el("g"), pts=el("polyline");
            t.setAttribute("rotate","10 20"); const list=t.rotate.baseVal;
            const first=list.getItem(0), second=list.getItem(1);
            t.setAttribute("rotate","40 50"); const log=[first===list.getItem(0),first.value];
            t.setAttribute("rotate","60"); t.setAttribute("rotate","5 6");
            first.value=7; second.value=99;
            log.push(t.getAttribute("rotate"),second===list.getItem(1),second.value);
            pts.setAttribute("points","0,1 2,3"); const p=pts.points.getItem(1);
            pts.setAttributeNS(null,"points","4,5 6,7"); p.x=9;
            log.push(p.y,pts.getAttribute("points"));
            group.setAttribute("transform","translate(3 4)");
            const transform=group.transform.baseVal.getItem(0),matrix=transform.matrix;
            group.setAttribute("transform","scale(5)");
            log.push(transform.matrix===matrix,matrix.a);
            matrix.e=8; log.push(group.getAttribute("transform"));
            group.setAttribute("transform","scale(2),");
            log.push(group.transform.baseVal.length,matrix.a);
            log.join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("true|40|7 6|false|99|7|4 5 9 7|true|5|matrix(5 0 0 5 8 0)|0|5"),
            "{out:?}"
        );
    }

    #[test]
    fn svg_lengths_and_lists_retain_their_sources() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const el=n=>document.createElementNS('http://www.w3.org/2000/svg',n);
            const svg=el("svg"),g=el("g"),r=el("rect"),t=el("text");
            const width=r.width, x=t.x.baseVal, transforms=g.transform.baseVal;
            const l=svg.createSVGLength(); l.valueAsString="2in";
            let log=[l.value,l.unitType]; l.convertToSpecifiedUnits(5);log.push(l.valueAsString);
            width.baseVal.valueAsString='1in';log.push(width.animVal.value,width.baseVal.valueInSpecifiedUnits);
            try{width.animVal.value=7}catch(e){log.push(e.name)}
            t.setAttribute("x","1 2 3"); log.push(x.length,x.getItem(2).value);
            g.setAttribute("transform","scale(2) translate(3,4)");
            log.push(transforms.length,transforms.consolidate().matrix.e);
            g.removeAttribute('transform');log.push(transforms.length);
            log.join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("192|8|192px|96|1|NoModificationAllowedError|3|3|2|6|0"),
            "{out:?}"
        );
    }

    #[test]
    fn svg_native_animation_clock_and_targeting() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const el = name => document.createElementNS("http://www.w3.org/2000/svg",name);
            const svg=el("svg"),rect=el("rect"),a=el("animate");
            document.body.appendChild(svg); svg.appendChild(rect); svg.appendChild(a);
            rect.setAttribute("id","shape");
            rect.setAttribute("width","2");
            a.setAttribute("attributeName","width"); a.setAttribute("href",'#shape');
            a.setAttribute("begin","250ms"); a.setAttribute("dur","00:02");
            a.setAttribute("values","10;30;40"); a.setAttribute("calcMode","paced");
            a.setAttribute("repeatCount","2"); a.setAttribute("accumulate","sum");
            a.setAttribute("fill","freeze");
            svg.pauseAnimations();
            let log=[svg.animationsPaused(),a.getStartTime(),a.getSimpleDuration(),rect.width.animVal.value];
            for (let time of [1.25,3.25,4.25]) {
                svg.setCurrentTime(time);log.push(rect.width.animVal.value);
            }
            a.removeAttribute("href");rect.appendChild(a);
            a.setAttribute("calcMode","discrete");
            svg.setCurrentTime(1.25);
            log.push(rect.width.animVal.value,rect.width.baseVal.value,rect.ownerSVGElement===svg);
            log.join("|")
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("true|0.25|2|2|25|65|80|30|2|true"),
            "{out:?}"
        );
    }

    #[test]
    fn svg_native_enumerations_lists_and_descriptors() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const el = name => document.createElementNS("http://www.w3.org/2000/svg",name);
            const p=el("pattern"),l=el("polyline"),g=el("linearGradient");
            const units=p.patternUnits;
            const log=[units===p.patternUnits, units.baseVal,g.x2.baseVal.valueAsString];
            units.baseVal=1;
            log.push(units.animVal,p.getAttribute("patternUnits"));
            try{units.baseVal=9;}catch(e){log.push(e.name);}
            l.setAttribute("points","1,2 3,4");
            log.push(l.points.length,l.points.getItem(1).y);
            try{l.points.getItem(2);}catch(e){log.push(e.name);}
            const d=Object.getOwnPropertyDescriptor(SVGRectElement.prototype,"width");
            log.push(d.get.name,d.enumerable,d.configurable,SVGPointList.prototype.getItem.length);
            try{d.get.call(l);}catch(e){log.push(e.name);}
            log.join("|")
        "#,
        );
        assert_eq!(out.value.as_deref(),Some("true|2|100%|1|userSpaceOnUse|TypeError|2|4|IndexSizeError|get width|true|true|1|TypeError"),"{out:?}");
    }

    #[test]
    fn fresh_svg_wrappers_keep_independent_lazy_properties_and_events() {
        let out = env_eval(
            "https://example.com/",
            r#"
            function rect() { return document.createElementNS('http://www.w3.org/2000/svg', 'rect'); }
            var a = rect(), b = rect(), count = 0;
            a.addEventListener('hit', () => count++);
            a.dispatchEvent(new Event('hit'));
            b.dispatchEvent(new Event('hit'));
            a.style.color = 'red';
            a.dataset.test = 'value';
            a.classList.add('first');
            [a instanceof SVGRectElement, count, a.style.color, a.getAttribute('data-test'),
             a.classList === a.classList, b.classList.contains('first'), b.style === a.style,
             b.dataset === a.dataset].join('|')
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("true|1|red|value|true|false|false|false")
        );
    }

    #[test]
    fn created_element_style_and_class_list_do_not_throw() {
        let out = env_eval(
            "https://example.com/",
            "var el = document.createElement('div'); el.style.color = 'red'; \
             el.classList.add('a'); el.classList.add('b'); \
             el.dataset.x = '1'; \
             el.style.color + '|' + el.classList.contains('a') + '|' + el.className",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("red|true|a b"));
    }

    #[test]
    fn mutation_observer_take_records_is_synchronous() {
        // takeRecords() must return mutations observed so far synchronously, within the same task —
        // here a classList.replace() that sets the `class` attribute once.
        let out = env_eval(
            "https://example.com/",
            "var el = document.createElement('div'); el.setAttribute('class','a b c'); \
             var obs = new MutationObserver(function(){}); obs.observe(el, {attributes:true, attributeOldValue:true}); \
             var r = el.classList.replace('b','d'); \
             var recs = obs.takeRecords(); obs.disconnect(); \
             [r, recs.length, recs[0].type, recs[0].attributeName, recs[0].oldValue, el.getAttribute('class')].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("true|1|attributes|class|a b c|a d c")
        );
    }

    #[test]
    fn classlist_is_live_with_classname_and_setattribute() {
        let out = env_eval(
            "https://example.com/",
            "var el = document.createElement('div'); \
             el.className = 'a b'; var r1 = el.classList.contains('a') + ':' + el.classList.length; \
             el.setAttribute('class', 'x y z'); var r2 = el.classList.contains('y') + ':' + el.classList.length; \
             el.classList.add('w'); var r3 = el.className; \
             [r1, r2, r3].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true:2|true:3|x y z w"));
    }

    #[test]
    fn classlist_length_index_item_and_value() {
        let out = env_eval(
            "https://example.com/",
            "var el = document.createElement('div'); \
             el.setAttribute('class', '\\t\\n\\f\\r a\\t\\n\\f\\r b\\t\\n\\f\\r '); \
             [el.classList.length, el.classList[0], el.classList[1], \
              (el.classList[2] === undefined), el.classList.item(0), \
              (el.classList.item(5) === null), el.classList.value].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        // length=2, [0]=a, [1]=b, [2]===undefined, item(0)=a, item(5)===null, value=raw attr
        assert_eq!(
            out.value.as_deref(),
            Some("2|a|b|true|a|true|\t\n\u{c}\r a\t\n\u{c}\r b\t\n\u{c}\r ")
        );
    }

    #[test]
    fn classlist_add_remove_serialize_normalizes() {
        let out = env_eval(
            "https://example.com/",
            "var el = document.createElement('div'); \
             el.setAttribute('class', '   a  a b'); el.classList.add('c'); var r1 = el.getAttribute('class'); \
             el.setAttribute('class', 'a b  c'); el.classList.remove('d'); var r2 = el.getAttribute('class'); \
             [r1, r2].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("a b c|a b c"));
    }

    #[test]
    fn classlist_toggle_force_variants() {
        let out = env_eval(
            "https://example.com/",
            "var el = document.createElement('div'); el.setAttribute('class', 'a b'); \
             var t1 = el.classList.toggle('a'); var v1 = el.getAttribute('class'); \
             var t2 = el.classList.toggle('a'); var v2 = el.getAttribute('class'); \
             el.setAttribute('class', 'a b'); var t3 = el.classList.toggle('a', true); var v3 = el.getAttribute('class'); \
             var t4 = el.classList.toggle('c', false); var v4 = el.getAttribute('class'); \
             [t1, v1, t2, v2, t3, v3, t4, v4].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        // toggle('a')->false 'b'; toggle('a')->true 'b a'; toggle('a',true)->true 'a b'; toggle('c',false)->false 'a b'
        assert_eq!(
            out.value.as_deref(),
            Some("false|b|true|b a|true|a b|false|a b")
        );
    }

    #[test]
    fn classlist_replace_semantics() {
        let out = env_eval(
            "https://example.com/",
            "var el = document.createElement('div'); \
             el.setAttribute('class', 'a b c'); var r1 = el.classList.replace('c', 'a') + ':' + el.getAttribute('class'); \
             el.setAttribute('class', 'a a a  b'); var r2 = el.classList.replace('c', 'd') + ':' + el.getAttribute('class'); \
             el.setAttribute('class', 'a b a'); var r3 = el.classList.replace('a', 'c') + ':' + el.getAttribute('class'); \
             [r1, r2, r3].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        // replace c->a dedups to 'a b'; replace c (absent)->d returns false, raw unchanged; replace a->c => 'c b'
        assert_eq!(
            out.value.as_deref(),
            Some("true:a b|false:a a a  b|true:c b")
        );
    }

    #[test]
    fn classlist_assignment_forwards_to_value_same_object() {
        let out = env_eval(
            "https://example.com/",
            "var el = document.createElement('div'); var ref = el.classList; \
             el.classList = 'foo bar'; \
             [el.classList === ref, el.getAttribute('class'), el.classList.length].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true|foo bar|2"));
    }

    #[test]
    fn classlist_empty_token_throws_syntax_error_domexception() {
        let out = env_eval(
            "https://example.com/",
            "var el = document.createElement('div'); var ok = false, name = '', code = -1, isDOM = false; \
             try { el.classList.add(''); } catch (e) { ok = true; name = e.name; code = e.code; isDOM = (e instanceof DOMException); } \
             [ok, name, code, isDOM, el.getAttribute('class')].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        // SyntaxError DOMException, code 12, attribute unchanged (still null -> 'null' via join)
        assert_eq!(out.value.as_deref(), Some("true|SyntaxError|12|true|"));
    }

    #[test]
    fn classlist_whitespace_token_throws_invalid_character_error_domexception() {
        let out = env_eval(
            "https://example.com/",
            "var el = document.createElement('div'); var ok = false, name = '', code = -1, isDOM = false; \
             try { el.classList.add('a b'); } catch (e) { ok = true; name = e.name; code = e.code; isDOM = (e instanceof DOMException); } \
             [ok, name, code, isDOM].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        // InvalidCharacterError DOMException, code 5
        assert_eq!(
            out.value.as_deref(),
            Some("true|InvalidCharacterError|5|true")
        );
    }

    #[test]
    fn classlist_supports_throws_type_error() {
        let out = env_eval(
            "https://example.com/",
            "var el = document.createElement('div'); var isType = false; \
             try { el.classList.supports('a'); } catch (e) { isType = (e instanceof TypeError); } \
             String(isType)",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true"));
    }

    #[test]
    fn classlist_iteration_for_of_and_foreach() {
        let out = env_eval(
            "https://example.com/",
            "var el = document.createElement('div'); el.setAttribute('class', 'a b c'); \
             var fo = []; for (var t of el.classList) { fo.push(t); } \
             var fe = []; el.classList.forEach(function (t, i) { fe.push(i + ':' + t); }); \
             var ks = []; var it = el.classList.keys(); var n; while (!(n = it.next()).done) { ks.push(n.value); } \
             [fo.join(','), fe.join(','), ks.join(',')].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("a,b,c|0:a,1:b,2:c|0,1,2"));
    }

    #[test]
    fn classlist_remove_absent_on_null_attr_is_noop() {
        let out = env_eval(
            "https://example.com/",
            "var el = document.createElement('div'); \
             el.classList.remove('a'); \
             String(el.hasAttribute('class'))",
        );
        assert_eq!(out.error, None, "{out:?}");
        // Removing from an absent attribute with empty resulting set must NOT create the attribute.
        assert_eq!(out.value.as_deref(), Some("false"));
    }

    #[test]
    fn document_cookie_get_set_round_trips() {
        let out = env_eval(
            "https://example.com/",
            "document.cookie = 'a=1; Path=/'; document.cookie = 'b=2'; document.cookie",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("a=1; b=2"));
    }

    #[test]
    fn cookie_store_reports_document_and_fetch_changes() {
        let (doc, body) = doc_with_body("");
        let (doc,out)=run_with_dom(doc,vec![r#"
            let changes=[];
            cookieStore.onchange=e=>{
                changes.push(e.changed.map(c=>c.name+'='+c.value).join(','));
                document.body.setAttribute('data-changes',changes.join('|'));
            };
            document.cookie='a=1';
            cookieStore.set('b','2');
            hostTestBridge.__startFetch =()=>123;
            fetch('/test');
            hostTestBridge.__setCookie('a=3');
            hostTestBridge.__resolveFetch(123,JSON.stringify({ok:true,status:200,body:''}));
            cookieStore.get({url:'/other'}).catch(e=>document.body.setAttribute('data-error',e.name));
        "#.into()],"https://x/");
        assert_eq!(out[0].error, None);
        assert_eq!(
            attr_of(&doc, body, "data-changes").as_deref(),
            Some("a=1|b=2|a=3")
        );
        assert_eq!(
            attr_of(&doc, body, "data-error").as_deref(),
            Some("TypeError")
        );
    }

    #[test]
    fn document_url_fields_populated() {
        let out = env_eval(
            "https://example.com/foo?q=1#h",
            "[document.URL, document.domain, document.referrer].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("https://example.com/foo?q=1#h|example.com|")
        );
    }

    /// Read an element's raw attribute from the DOM (helper for write-through assertions).
    fn attr_of(doc: &dom::Document, id: dom::NodeId, name: &str) -> Option<String> {
        match &doc.get(id).data {
            dom::NodeData::Element(e) => e.attrs.get(name).cloned(),
            _ => None,
        }
    }

    #[test]
    fn style_assignment_writes_through_to_dom_style_attr() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![
                r#"document.body.style.display = "none"; document.body.style.display"#.to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        // Reading back returns the value just set.
        assert_eq!(out[0].value.as_deref(), Some("none"));
        // And the change is written through to the real DOM `style` attribute.
        let style = attr_of(&doc, body, "style").unwrap_or_default();
        assert!(style.contains("display: none"), "style attr was {style:?}");
    }

    #[test]
    fn font_variant_shorthand_expands_and_serializes() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                // Shorthand `normal` sets every longhand to normal.
                r#"var b = document.body; b.style.fontVariant = "normal"; b.style.fontVariantCaps + "|" + b.style.fontVariant"#.to_string(),
                // A single non-default longhand round-trips into the shorthand.
                r#"var b2 = document.createElement("div"); b2.style.fontVariant = "normal"; b2.style.fontVariantCaps = "small-caps"; b2.style.fontVariant"#.to_string(),
                // ligatures:none combined with another longhand can't form the shorthand.
                r#"var b3 = document.createElement("div"); b3.style.fontVariant = "normal"; b3.style.fontVariantLigatures = "none"; b3.style.fontVariantCaps = "small-caps"; b3.style.fontVariant"#.to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("normal|normal"));
        assert_eq!(out[1].value.as_deref(), Some("small-caps"));
        assert_eq!(out[2].value.as_deref(), Some(""));
    }

    #[test]
    fn font_family_quoting_serialization() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                // A quoted multi-word name normalizes to unquoted; a generic family stays quoted.
                r#"var d = document.createElement("div"); d.setAttribute("style", "font-family: 'Times New Roman', \"serif\", '34J', Veronica"); d.style.fontFamily"#.to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some(r#"Times New Roman, "serif", "34J", Veronica"#)
        );
    }

    #[test]
    fn font_family_invalid_list_is_rejected_and_escaped_quotes_round_trip() {
        // Regression: a quoted family-name followed by more content (`"times" new roman`) is a
        // syntax error — the declaration must be dropped, not stored as a mangled, unbalanced-quote
        // value. And a *valid* family with an escaped quote (`'\"times new roman'`) must serialize
        // idempotently: re-assigning the serialized form converges instead of growing backslashes
        // on every round-trip. Either bug previously let CSSOM set/serialize loops blow up
        // (unbounded allocation) and hang the engine on css/css-fonts/test_font_family_parsing.html.
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                // Invalid: string followed by idents -> whole list dropped, leaving fontFamily empty.
                r#"var a = document.createElement("div"); a.style.fontFamily = "arial, helvetica, \"times\" new roman, sans-serif"; a.style.fontFamily"#.to_string(),
                // Valid escaped quote: assign, read back, re-assign repeatedly; the length must be
                // stable across iterations (idempotent), not grow.
                r#"var b = document.createElement("div"); b.style.fontFamily = 'arial, \'\\"times new roman\', sans-serif'; var lens = []; for (var k = 0; k < 8; k++) { var p = b.style.fontFamily; b.style.fontFamily = "x"; b.style.fontFamily = p; lens.push(b.style.fontFamily.length); } lens.join(",")"#.to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some(""),
            "invalid list must be dropped"
        );
        assert_eq!(out[1].error, None, "{:?}", out[1]);
        // All eight reads report the same length -> serialization converged.
        let lens = out[1].value.as_deref().unwrap_or("");
        let stable = lens
            .split(',')
            .collect::<std::collections::HashSet<_>>()
            .len()
            == 1;
        assert!(
            stable,
            "font-family serialization not idempotent: lens = {lens}"
        );
    }

    #[test]
    fn style_css_text_round_trips_and_drops_invalid() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![
                // Unknown property + invalid value are dropped; valid declarations survive.
                r#"var b = document.body; b.style.cssText = "color: red; unknownprop: x; width: -5px; font-size: 10pt"; b.style.cssText"#.to_string(),
                // Setting an invalid property never creates a style attribute on a fresh element.
                r#"var e = document.createElement("div"); e.style.setProperty("doesntexist", "0"); String(e.hasAttribute("style"))"#.to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("color: red; font-size: 10pt;")
        );
        assert_eq!(out[1].value.as_deref(), Some("false"));
        // The body's style attribute reflects only the valid declarations.
        let style = attr_of(&doc, body, "style").unwrap_or_default();
        assert!(style.contains("color: red"), "style attr was {style:?}");
        assert!(!style.contains("unknownprop"), "style attr was {style:?}");
        assert!(!style.contains("-5px"), "style attr was {style:?}");
    }

    #[test]
    fn mutating_style_queues_attribute_record() {
        // Mutating el.style fires a MutationObserver attribute record for `style`; a no-op set of an
        // equal value does not.
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var el = document.body;
                var recs = [];
                var mo = new MutationObserver(function (rs) { recs = recs.concat(rs); });
                mo.observe(el, { attributes: true, attributeOldValue: true });
                el.style.zIndex = "10";
                var first = mo.takeRecords();
                el.style.zIndex = "10"; // same value -> no new record
                var second = mo.takeRecords();
                first.length + "|" + (first[0] && first[0].attributeName) + "|" + second.length
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("1|style|0"));
    }

    #[test]
    fn style_camel_case_maps_to_kebab_and_persists() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"var b = document.body; b.style.backgroundColor = "red"; b.style.backgroundColor"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("red"));
        let style = attr_of(&doc, body, "style").unwrap_or_default();
        assert!(
            style.contains("background-color: red"),
            "style attr was {style:?}"
        );
    }

    #[test]
    fn style_reads_existing_style_attribute() {
        // Pre-seed a style="" attribute and confirm el.style reads from it.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let html = doc.append_element(root, "html");
        let body = doc.append_element(html, "body");
        if let dom::NodeData::Element(e) = &mut doc.get_mut(body).data {
            e.attrs
                .insert("style".into(), "display: none; color: blue".into());
        }
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"document.body.style.display + "|" + document.body.style.color"#.to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("none|blue"));
    }

    #[test]
    fn class_list_add_remove_writes_through_to_class_attr() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"var b = document.body; b.classList.add("a"); b.classList.add("b"); b.classList.add("a"); b.classList.remove("b"); b.classList.contains("a") + "|" + b.className"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true|a"));
        // The DOM `class` attribute reflects the change (dedup, removal applied).
        assert_eq!(attr_of(&doc, body, "class").as_deref(), Some("a"));
    }

    #[test]
    fn set_attribute_class_and_classlist_are_consistent() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var b = document.body; b.setAttribute("class", "x y"); b.classList.contains("y") + "|" + b.classList.length"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true|2"));
    }

    #[test]
    fn subtree_queries_are_borrowable_and_preserve_static_results() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(doc, vec![r#"
            const template = document.createElement('template');
            for (const root of [document.createElement('div'), document.createDocumentFragment(), template.content]) {
                const proto = root.nodeType === 1 ? Element.prototype : DocumentFragment.prototype;
                const all = proto.querySelectorAll;
                const span = document.createElement('span');
                root.appendChild(span);
                const snapshot = all.call(root, '*');
                if (proto.querySelector.call(root, 'span') !== span || snapshot[0] !== span) throw Error('identity');
                root.appendChild(document.createElement('i'));
                if (snapshot.length !== 1 || all.call(root, '*').length !== 2) throw Error('snapshot');
                try {
                    proto.querySelectorAll = function(sel) { return all.call(this, 'span'); };
                    if (root.querySelectorAll('*').length !== 1) throw Error('override');
                } finally { proto.querySelectorAll = all; }
                for (const method of [all, proto.querySelector]) {
                    try { method.call(root); throw Error('missing selector'); }
                    catch (e) { if (!(e instanceof TypeError)) throw e; }
                }
            }
            true
        "#.into()], "https://example.com/");
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true"));
    }

    #[test]
    fn query_selector_all_returns_multiple() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let html = doc.append_element(root, "html");
        let body = doc.append_element(html, "body");
        for _ in 0..3 {
            let p = doc.append_element(body, "p");
            if let dom::NodeData::Element(e) = &mut doc.get_mut(p).data {
                e.attrs.insert("class".into(), "item".into());
            }
        }
        doc.append_element(body, "span");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                r#"[document.querySelectorAll("p.item").length, document.querySelectorAll("p, span").length, document.querySelector("p.item") !== null].join(",")"#
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("3,4,true"));
    }

    #[test]
    fn get_elements_by_class_name_returns_all_matches() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let html = doc.append_element(root, "html");
        let body = doc.append_element(html, "body");
        for _ in 0..2 {
            let d = doc.append_element(body, "div");
            if let dom::NodeData::Element(e) = &mut doc.get_mut(d).data {
                e.attrs.insert("class".into(), "foo bar".into());
            }
        }
        let lone = doc.append_element(body, "div");
        if let dom::NodeData::Element(e) = &mut doc.get_mut(lone).data {
            e.attrs.insert("class".into(), "foo".into());
        }
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                r#"[document.getElementsByClassName("foo").length, document.getElementsByClassName("foo bar").length].join(",")"#
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("3,2"));
    }

    #[test]
    fn element_matches_on_detached_subtrees() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(doc, vec![r#"
            const parent = document.createElement('section');
            const el = document.createElement('span');
            parent.appendChild(el);
            el.setAttribute('data-key', 'a,b');
            for (const name of ['matches', 'webkitMatchesSelector']) {
                const match = Element.prototype[name];
                if (el[name] !== match || !match.call(el, 'div, section > span[data-key="a,b"]')
                    || el[name]('body span') || el[name]('span::before')
                    || !match.call(document.body, 'body')) throw Error(name);
                for (const bad of ['', '[', 'span,', 'span, [', 'span >', '> span']) {
                    try { el[name](bad); throw Error('accepted ' + bad); }
                    catch (e) { if (e.name !== 'SyntaxError' || !(e instanceof DOMException)) throw e; }
                }
                for (const invoke of [() => el[name](), () => match.call(document, '*')]) {
                    try { invoke(); throw Error('missing TypeError'); }
                    catch (e) { if (!(e instanceof TypeError)) throw e; }
                }
            }
            el.closest('section') === parent
        "#.into()], "https://example.com/");
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true"));
    }

    #[test]
    fn descendant_and_compound_selectors_match() {
        let mut doc = dom::Document::new();
        let root = doc.root();
        let html = doc.append_element(root, "html");
        let body = doc.append_element(html, "body");
        let nav = doc.append_element(body, "nav");
        let a = doc.append_element(nav, "a");
        if let dom::NodeData::Element(e) = &mut doc.get_mut(a).data {
            e.attrs.insert("class".into(), "link".into());
        }
        // A second <a> outside nav should NOT match "nav a".
        doc.append_element(body, "a");
        let (_doc, out) = run_with_dom(
            doc,
            vec![
                r#"[document.querySelectorAll("nav a").length, document.querySelectorAll("a.link").length].join(",")"#
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("1,1"));
    }

    #[test]
    fn document_fonts_load_returns_a_thenable() {
        let out = env_eval(
            "https://example.com/",
            "typeof document.fonts.load().then === 'function' && document.fonts.check() === true \
             && document.fonts.status === 'loaded' && typeof document.fonts.ready.then === 'function'",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true"));
    }

    #[test]
    fn get_bounding_client_rect_shape() {
        // Every DOMRect field must be present, finite, and toJSON-able. With in-Session forced layout
        // the bare `env_eval` path now lays the document out itself (no engine needed), so the body's
        // rect is real (non-zero width across the default viewport) rather than the old zero fallback.
        let out = env_eval(
            "https://example.com/",
            "var r = document.body.getBoundingClientRect(); \
             var ok = ['x','y','top','left','right','bottom','width','height'] \
               .every(function(k){ return typeof r[k] === 'number' && isFinite(r[k]); }); \
             ok && typeof r.toJSON === 'function' && r.width > 0",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true"));
    }

    #[test]
    fn intersection_entries_expose_native_readonly_geometry() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const proto = window.IntersectionObserverEntry.prototype;
            const getter = Object.getOwnPropertyDescriptor(proto, "isIntersecting").get;
            let illegal = false, branded = false;
            try { new IntersectionObserverEntry() } catch(e) { illegal = e instanceof TypeError }
            try { getter.call({}) } catch(e) { branded = e instanceof TypeError }
            let entry;
            const io = new IntersectionObserver(entries => { entry = entries[0] });
            io.observe(document.body);
            const item = hostTestBridge.__observedTargets()[0];
            hostTestBridge.__deliverObservations([{...item, x:1,y:2,width:40,height:20,rootW:320,rootH:200,
                isIntersecting:true, ix:1,iy:2,iw:20,ih:20,intersectionRatio:0.5}]);
            io.disconnect();
            illegal && branded && "isIntersecting" in proto &&
                entry instanceof IntersectionObserverEntry && entry.target === document.body &&
                !Reflect.set(entry, "isIntersecting", false) && entry.isIntersecting &&
                entry.isVisible === false && entry.intersectionRatio === 0.5 &&
                entry.rootBounds.width === 320 && entry.boundingClientRect.right === 41 &&
                entry.intersectionRect.width === 20 && typeof entry.time === "number"
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true"));
    }

    #[test]
    fn observers_and_performance_do_not_throw() {
        let out = env_eval(
            "https://example.com/",
            "var mo = new MutationObserver(function(){}); mo.observe(document.body, {}); mo.disconnect(); \
             var io = new IntersectionObserver(function(){}); io.observe(document.body); \
             var ro = new ResizeObserver(function(){}); ro.observe(document.body); \
             new PerformanceObserver(function(){}).observe({}); \
             typeof performance.now() === 'number' && performance.getEntriesByType('x').length === 0",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true"));
    }

    #[test]
    fn performance_measures_resolve_mark_names_and_numeric_ranges() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
          performance.mark("begin", {startTime:3});
          performance.mark("begin", {startTime:2});
          performance.mark("end", {startTime:7});
          const a=performance.measure("phase","begin","end");
          const b=performance.measure("other",{end:5,duration:4,detail:{id:8}});
          const c=performance.measure("phase",{start:"begin",duration:3});
          let log=[a instanceof PerformanceMeasure,a instanceof PerformanceEntry,
              a.startTime,a.duration,b.startTime,b.detail.id,c.duration,
              performance.getEntriesByType("measure").map(e=>e.name).join()];
          performance.clearMeasures("phase");
          log.push(performance.getEntriesByType("measure").length);
          performance.clearMeasures();
          log.push(performance.getEntriesByType("mark").length);
          for(const opts of [{start:"absent"},{duration:5},{start:1,end:2,duration:1}]) {
             try { performance.measure("bad",opts) }catch(e){log.push(e.name)}
          }
          document.body.setAttribute("log",log.join("|"));
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None);
        assert_eq!(
            attr_of(&doc, body, "log").as_deref(),
            Some("true|true|2|5|1|8|3|other,phase,phase|1|3|SyntaxError|TypeError|TypeError")
        );
    }

    #[test]
    fn performance_marks_return_entries_and_notify_observers() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
            const log = [];
            const details = {step:2};
            const start = performance.mark("boot", {startTime:2, detail:details});
            details.step = 3;
            const po = new PerformanceObserver(list => {
                log.push(list.getEntries()[0].name);
                document.body.setAttribute("log", log.join("|"));
            });
            po.observe({type:"mark", buffered:true});
            performance.mark("ready");
            const local = new PerformanceMark("local");
            performance.clearResourceTimings();
            log.push(start instanceof PerformanceEntry, start instanceof PerformanceMark,
                start.entryType, start.startTime, start.duration, start.detail.step,
                local.detail === null, performance.getEntriesByType("mark").length,
                performance.getEntriesByName("boot")[0] === start);
            performance.clearMarks("boot");
            log.push(performance.getEntriesByType("mark")[0].name);
            performance.clearMarks();
            log.push(performance.getEntriesByType("mark").length);
            for (const f of [()=>performance.mark(),()=>performance.mark("bad",{startTime:-1}),
                ()=>performance.mark("navigationStart")]) {
                try { f() } catch(e) { log.push(e.name) }
            }
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None);
        assert_eq!(attr_of(&doc, body, "log").as_deref(),Some("true|true|mark|2|0|2|true|2|true|ready|0|TypeError|TypeError|SyntaxError|boot|ready"));
    }

    #[test]
    fn resource_observer_snapshots_buffered_and_live_batches() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
            const log = [];
            hostTestBridge.__recordResourceTiming("first", "css");
            const po = new PerformanceObserver(function(list, observer) {
                const e = list.getEntries()[0];
                log.push([this === po, observer === po, e.name,
                    list.getEntriesByName(e.name, "resource").length,
                    list.getEntriesByType("resource").length].join(","));
                document.body.setAttribute("log", log.join("|"));
            });
            po.observe({type:"resource", buffered:true});
            hostTestBridge.__recordResourceTiming("second", "css");
            performance.clearResourceTimings();
            log.push("sync");
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None);
        assert_eq!(
            attr_of(&doc, body, "log").as_deref(),
            Some("sync|true,true,first,1,1|true,true,second,1,1")
        );
    }

    #[test]
    fn resource_timing_buffer_and_observer() {
        // Observing PerformanceObserver({type:"resource"}) must expose recorded resource-timing
        // entries via performance.getEntriesByType, and "resource" must be a supported entry type.
        // (The end-to-end CSS-subresource fetch + CORS-mode behaviour is covered by the
        // css/fetching/fetch-resources WPT reftest; here we assert the synchronous API surface.)
        let out = env_eval(
            "https://example.com/",
            "var po = new PerformanceObserver(function(){}); \
             po.observe({type:'resource', buffered:true}); \
             hostTestBridge.__recordResourceTiming('https://example.com/r.png', 'css'); \
             var e = performance.getEntriesByType('resource'); \
             [e.length, e[0] && e[0].name, e[0] && e[0].entryType, \
              PerformanceObserver.supportedEntryTypes.indexOf('resource') >= 0].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("1|https://example.com/r.png|resource|true")
        );
    }

    #[test]
    fn url_subclasses_keep_native_state_on_the_derived_receiver() {
        let out = env_eval(
            "https://example.com/",
            r#"
            class Route extends URL {}
            class Query extends URLSearchParams {
                constructor(input) { super(input); this.append("b", "2"); }
            }
            const route = new Route("/help?a=1", location.origin);
            const name = String(route);
            const query = new Query(route.searchParams);
            route.searchParams.set("a","3");
            let rejected = false;
            try { URL.prototype.toString.call(Object.create(Route.prototype)) }
            catch (e) { rejected = e instanceof TypeError }
            [route instanceof Route, route instanceof URL, name, route.href,
             query instanceof Query, String(query), rejected].join("|")
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(),Some("true|true|https://example.com/help?a=1|https://example.com/help?a=3|true|a=1&b=2|true"));
    }

    #[test]
    fn url_and_search_params_work() {
        let out = env_eval(
            "https://example.com/",
            "var u = new URL('https://a.com/p?x=1&y=2#h'); \
             var sp = new URLSearchParams('a=1&b=2'); \
             [u.hostname, u.pathname, u.searchParams.get('x'), sp.get('b'), u.hash].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("a.com|/p|1|2|#h"));
    }

    #[test]
    fn dataset_reads_and_writes_data_attributes() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"var b = document.body; b.dataset.fooBar = "1"; b.setAttribute("data-baz", "2"); b.dataset.fooBar + "|" + b.dataset.baz"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("1|2"));
        assert_eq!(attr_of(&doc, body, "data-foo-bar").as_deref(), Some("1"));
    }

    #[test]
    fn insertion_hooks_observe_elements_and_fragments() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const host = document.createElement('div');
            const frag = document.createDocumentFragment();
            const calls = [];
            for (const name of ['appendChild', 'insertBefore']) {
                const original = Node.prototype[name];
                Node.prototype[name] = function(...args) {
                    calls.push(this.nodeType + ':' + name);
                    return original.apply(this, args);
                };
            }
            const last = host.appendChild(document.createElement('i'));
            const first = frag.insertBefore(document.createElement('b'), null);
            if (host.insertBefore(frag, last) !== frag || host.firstChild !== first ||
                first.nextSibling !== last || frag.firstChild) throw Error('wrong insertion');
            calls.join(',')
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("1:appendChild,11:insertBefore,1:insertBefore")
        );
    }

    #[test]
    fn fragment_append_child_respects_prototype_overrides_and_native_cycle_checks() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const fragment = document.createDocumentFragment();
            const append = Node.prototype.appendChild;
            const proto = Object.create(DocumentFragment.prototype);
            let called = false;
            proto.appendChild = function(child) {
                if (child === this) { called = true; return; }
                return append.call(this, child);
            };
            Object.setPrototypeOf(fragment, proto);
            fragment.appendChild(fragment);
            const child = document.createElement("b");
            const inserted = fragment.appendChild(child);
            let error;
            try { append.call(fragment, fragment); } catch (e) { error = e.name; }
            [called, inserted === child, fragment.firstChild === child, error].join("|")
            "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|true|true|HierarchyRequestError")
        );
    }

    #[test]
    fn constructed_fragment_owns_nodes_and_transfers_children() {
        let (_, out) = run_with_dom(
            html::parse("<main></main>"),
            vec![r#"
                const f = new DocumentFragment();
                const child = document.createElement('span');
                f.appendChild(child);
                const log = [f.nodeType, f.nodeName, f.ownerDocument === document,
                    f instanceof Node, f instanceof DocumentFragment,
                    child.parentNode === f, f.querySelector('span') === child];
                document.querySelector('main').appendChild(f);
                log.push(f.childNodes.length, child.parentNode === document.querySelector('main'));
                try { DocumentFragment(); } catch (e) { log.push(e.name); }
                log.join('|')
            "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("11|#document-fragment|true|true|true|true|true|0|true|TypeError")
        );
    }

    #[test]
    fn create_text_node_and_fragment_present() {
        let out = env_eval(
            "https://example.com/",
            "var t = document.createTextNode('hi'); var f = document.createDocumentFragment(); \
             var c = document.createComment('x'); \
             [t.nodeType, t.data, f.nodeType, c.nodeType].join(',')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("3,hi,11,8"));
    }

    #[test]
    fn created_text_comment_have_working_parent_chain() {
        // Text + comment nodes are real arena nodes: once appended they expose a live parentNode and
        // can be used as insertBefore anchors (the fragment-anchor pattern Vue relies on).
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var anchor = document.createComment('');
                document.body.appendChild(anchor);
                var t = document.createTextNode('x');
                anchor.parentNode.insertBefore(t, anchor);
                t.nodeValue = 'y';
                [anchor.parentNode.nodeName, t.parentNode.__node === anchor.parentNode.__node, t.data].join('|')
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("BODY|true|y"));
    }

    #[test]
    fn text_and_comment_constructors_create_character_data_nodes() {
        let out = env_eval(
            "https://example.com/",
            r#"
            var textDefault = new Text();
            var textUndefined = new Text(undefined);
            var textNull = new Text(null);
            var commentDefault = new Comment();
            var commentUndefined = new Comment(undefined);
            var commentNumber = new Comment(42);
            [
              textDefault.nodeType,
              textDefault.data,
              textDefault.textContent,
              textDefault.ownerDocument === document,
              textDefault instanceof Text,
              textDefault instanceof CharacterData,
              textUndefined.data,
              textNull.data,
              commentDefault.nodeType,
              commentDefault.data,
              commentDefault.textContent,
              commentDefault.ownerDocument === document,
              commentDefault instanceof Comment,
              commentDefault instanceof CharacterData,
              commentUndefined.data,
              commentNumber.data
            ].join("|")
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("3|||true|true|true||null|8|||true|true|true||42")
        );
    }

    #[test]
    fn insert_adjacent_html_inserts_parsed_nodes() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var el = document.createElement('div');
                document.body.appendChild(el);
                el.insertAdjacentHTML('beforeend', '<b>x</b>');
                var a = el.children[0].tagName;
                el.insertAdjacentHTML('afterbegin', '<i>y</i>');
                var b = el.children[0].tagName;
                var c = el.children[1].tagName;
                [a, b, c].join('|')
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        // beforeend appended B; afterbegin then put I first, B second.
        assert_eq!(out[0].value.as_deref(), Some("B|I|B"));
    }

    #[test]
    fn navigation_accessors_and_enrichment_propagate() {
        // A child reached via navigation must itself be enriched (style write-through works).
        let mut doc = dom::Document::new();
        let root = doc.root();
        let html = doc.append_element(root, "html");
        let body = doc.append_element(html, "body");
        let child = doc.append_element(body, "div");
        let (doc, out) = run_with_dom(
            doc,
            vec![
                r#"var c = document.body.firstElementChild; c.style.display = "block"; c.tagName"#
                    .to_string(),
            ],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("DIV"));
        let style = attr_of(&doc, child, "style").unwrap_or_default();
        assert!(
            style.contains("display: block"),
            "child style attr was {style:?}"
        );
    }

    #[test]
    fn node_contains_handles_live_and_disconnected_trees() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var parent = document.createElement("div");
                var child = document.createElement("span");
                parent.appendChild(child);
                document.body.appendChild(parent);
                var attached = [document.contains(document),
                                document.contains(document.documentElement),
                                document.contains(child), parent.contains(parent),
                                parent.contains(child),
                                document.documentElement.parentNode === document];
                parent.remove();
                var detached = [document.contains(parent), document.contains(child),
                                parent.contains(child), child.contains(parent),
                                parent.contains(null)];
                attached.concat(detached).join(",")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true,true,true,true,true,true,false,false,true,false,false")
        );
    }

    #[test]
    fn document_contains_is_scoped_to_each_document_tree() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var foreign = document.implementation.createHTMLDocument("");
                var foreignChild = foreign.createElement("p");
                foreign.body.appendChild(foreignChild);
                var xml = document.implementation.createDocument(null, null, null);
                var xmlChild = xml.createElement("item");
                xml.appendChild(xmlChild);
                var detached = foreign.createElement("aside");
                [foreign.contains(foreign), foreign.contains(foreignChild),
                 foreign.contains(document.body), foreign.contains(detached),
                 foreign.contains(foreign.doctype), foreign.doctype.parentNode === foreign,
                 document.contains(foreignChild),
                 xml.contains(xml), xml.contains(xmlChild),
                 xml.contains(foreignChild)].join(",")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true,true,false,false,true,true,false,true,true,false")
        );
    }

    #[test]
    fn child_element_count_counts_only_element_children() {
        // ParentNode.childElementCount must count element children only, ignoring text/comment nodes.
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"var d = document.createElement("div");
                    d.appendChild(document.createElement("span"));
                    d.appendChild(document.createTextNode("text"));
                    d.appendChild(document.createElement("b"));
                    d.appendChild(document.createComment("c"));
                    String(d.childElementCount) + "/" + d.childNodes.length"#
                .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("2/4"));
    }

    #[test]
    fn compact_query_lists_keep_index_and_prototype_semantics() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const main = document.createElement('main');
            main.innerHTML = '<section><b></b></section>';
            const first = main.firstElementChild;
            const empty = main.querySelectorAll('section:has(i)');
            const one = main.querySelectorAll('section:has(b)');
            const other = main.querySelectorAll(' section:has(b) ');
            const length = Object.getOwnPropertyDescriptor(NodeList.prototype, 'length').get;
            Object.defineProperty(one, 'length', {value: 9});
            first.remove();
            let receiver;
            Object.setPrototypeOf(other, {get length(){receiver=this; return 7}});
            [empty.item(0) === null, !(0 in empty), one[0] === first, one.item(0) === first,
             Object.keys(one).join(), length.call(one), one.length, other.length, receiver === other,
             Object.getOwnPropertyDescriptor(other, '0').value === first,
             Reflect.set(one, '0', main), Reflect.deleteProperty(one, '0'),
             Reflect.get(one, '0', {}) === first, main.querySelectorAll('section:has(b)').length].join('|')
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("true|true|true|true|0|1|9|7|true|true|false|false|true|0")
        );
    }

    #[test]
    fn native_style_handle_stays_live_after_property_enumeration() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const el = document.createElement('div');
            document.body.appendChild(el);
            el.style.opacity = '0.5';
            const style = getComputedStyle(el);
            const count = style.length;
            el.style.opacity = '0.75';
            [style !== getComputedStyle(el), count > 0, style.item(0) === style[0],
             style.opacity, style.getPropertyValue('opacity')].join('|')
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true|true|true|0.75|0.75"));
    }

    #[test]
    fn shared_query_lists_keep_membership_and_independent_properties() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const host = document.createElement('main');
            host.innerHTML = '<i class="row"></i>'.repeat(12);
            const first = host.querySelectorAll('.row');
            const second = host.querySelectorAll('.row');
            first.extra = 7;
            const last = host.lastElementChild;
            last.remove();
            for (let i = 0; i < 32; i++) {
                host.querySelectorAll(i % 2 ? 'i' : '*.row');
            }
            const fresh = host.querySelectorAll('.row');
            const original = first[11];
            Object.setPrototypeOf(first, {get length(){ return this.extra }});
            [first !== second, first.length, second.length, !second.extra,
             original === last, second.item(11) === last, !Reflect.deleteProperty(second, "11"), fresh.length,
             Array.from(second).length, Object.keys(second).length].join('|')
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("true|7|12|true|true|true|true|11|12|12")
        );
    }

    #[test]
    fn has_snapshots_are_independent_and_refresh_after_edits() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const host = document.createElement('main');
            host.innerHTML = '<div><i class="hit"></i></div><div><i></i></div>';
            const query = () => host.querySelectorAll('div:has(.hit)');
            const a = query(), b = query();
            a.extra = 1;
            const first = host.firstElementChild, second = host.lastElementChild;
            second.appendChild(first.firstElementChild);
            const c = query();
            second.lastElementChild.className = 'miss';
            const d = query();
            [a !== b, !b.extra, a.length, b.item(0) === first, a[0] === first,
             c.length, Array.from(c)[0] === second, d.length].join('|')
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true|true|1|true|true|1|true|0"));
    }

    #[test]
    fn static_node_list_keeps_snapshot_when_length_is_replaced() {
        let out = env_eval(
            "https://example.com/",
            r#"
                const host = document.createElement("div");
                const nodes = ["a", "b", "c"].map(id => {
                    const span = document.createElement("span");
                    span.id = id;
                    host.appendChild(span);
                    return span;
                });
                const length = Object.getOwnPropertyDescriptor(NodeList.prototype, "length").get;
                const list = host.querySelectorAll("span");
                host.appendChild(nodes[0]);
                const find = () => Array.prototype.indexOf.call(list, nodes[2]);
                const original = find();
                Object.defineProperty(list, "length", {get() {return 1}});
                const short = find();
                const inherited = host.querySelectorAll("span");
                Object.setPrototypeOf(inherited, {get length() {return 1}});
                const inheritedIndex = Array.prototype.indexOf.call(inherited, nodes[2]);

                const marker = {};
                Object.defineProperty(NodeList.prototype, "length", {get() {throw marker}});
                const next = host.querySelectorAll("span");
                let caught = false;
                try { Array.prototype.indexOf.call(next, nodes[2]); }
                catch (e) { caught = e === marker; }
                [original, short, inheritedIndex, caught, length.call(next), list[2] === nodes[2],
                 next[0] === nodes[1], next.item(1) === nodes[2],
                 next[2] === nodes[0], next.item(3) === null].join("|")
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("2|-1|-1|true|3|true|true|true|true|true")
        );
    }

    #[test]
    fn document_all_is_distinct_from_missing_values_and_tracks_the_document() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const all = document.all;
            const result = document.createElement('section');
            const missing = ({}).hideContents;
            result.hidden = missing === all ? 'unexpected' : missing;
            const before = all.length;
            result.id = 'match';
            document.body.appendChild(result);
            const second = document.createElement('input');
            second.name = 'match';
            document.body.appendChild(second);
            const matches = all.match;
            const checks = [
                !result.hidden, typeof all === 'undefined', !all,
                all == null, all == undefined, all !== undefined, all !== null,
                all === document.all, all instanceof HTMLAllCollection,
                all.length === before + 2, all[0] === document.documentElement,
                all.item('0') === all(0), all() === null, all('absent') === null,
                matches instanceof HTMLCollection, matches.length === 2,
                matches[0] === result, all.namedItem('match')[1] === second
            ];
            second.remove();
            checks.push(matches.length === 1, all('match') === result, all.match === result);
            result.id = "undefined";
            checks.push(all.item.length === 0, all.item(undefined) === null,
                all(undefined) === null, all.namedItem(undefined) === result);
            try { all.namedItem(); checks.push(false); }
            catch (err) { checks.push(err instanceof TypeError); }
            checks.map((ok,i)=>ok ? '' : i+'!').join('')
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some(""));
    }

    #[test]
    fn node_list_and_html_collection_have_correct_brand_and_liveness() {
        let out = env_eval(
            "https://example.com/",
            r#"
                var host = document.createElement("div");
                var first = document.createElement("span");
                host.appendChild(first);
                var children = host.children;
                var childNodes = host.childNodes;
                var tags = host.getElementsByTagName("span");
                var snapshot = host.querySelectorAll("span");
                host.appendChild(document.createTextNode("x"));
                host.appendChild(document.createElement("span"));
                [Object.prototype.toString.call(children),
                 Object.prototype.toString.call(childNodes),
                 children instanceof HTMLCollection, childNodes instanceof NodeList,
                 host.children === children, host.childNodes === childNodes,
                 children.length, childNodes.length, tags.length, snapshot.length,
                 snapshot.item(0) === first].join("|")
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("[object HTMLCollection]|[object NodeList]|true|true|true|true|2|3|2|1|true")
        );
    }

    #[test]
    fn dom_collections_support_iteration_named_access_and_expandos() {
        let out = env_eval(
            "https://example.com/",
            r#"
                var host = document.createElement("div");
                var first = document.createElement("span"); first.id = "first";
                var second = document.createElement("span"); second.setAttribute("name", "second");
                host.append(first, second);
                var collection = host.getElementsByTagName("span");
                var list = host.querySelectorAll("span");
                var iterated = []; for (var node of list) { iterated.push(node.id || node.getAttribute("name")); }
                var strictIndexWriteThrows = false;
                try { (function () { "use strict"; collection[5] = first; })(); }
                catch (e) { strictIndexWriteThrows = e instanceof TypeError; }
                var stringItemIsFirst = collection.item("not-a-number") === first;
                collection.item = "expando";
                Object.defineProperty(list, "length", { get: function () { return 1; } });
                [collection.namedItem("first") === first, collection.first === first,
                 collection.second === second, collection[0] === first,
                 stringItemIsFirst, first instanceof Element,
                 collection.item, strictIndexWriteThrows,
                 iterated.join(","), list.length, list[1] === second].join("|")
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("true|true|true|true|true|true|expando|true|first,second|1|true")
        );
    }

    #[test]
    fn nth_child_queries_select_distinct_descendants_after_replacement() {
        let out = env_eval(
            "https://example.com/",
            r#"
                var list = document.createElement("ul");
                document.body.appendChild(list);
                var selected = [];
                for (var i = 1; i <= 3; i++) {
                    list.innerHTML = 'text<li><input id="a"></li><!--skip--><li><input id="b"></li><li><input id="c"></li>';
                    selected.push(document.querySelector("li:nth-child(" + i + ") input").id);
                }
                selected.push(list.querySelectorAll("li:nth-child(2n + 1) input").length);
                selected.push(list.querySelector("li:nth-child(even) input").id);
                selected.push(list.querySelector("li:nth-child(0) input") === null);
                selected.join("|")
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("a|b|c|2|b|true"));
    }

    #[test]
    fn live_tag_collection_preserves_identity_across_cleanup_and_replacement() {
        let out = env_eval(
            "https://example.com/",
            r#"
                var host = document.createElement("div");
                host.innerHTML = '<span></span><span id="old" name="named">before</span>';
                var all = host.getElementsByTagName("*");
                var before = all.length;
                var first = all[0], held = all.item(1);
                var checks = [before === 2, held.nodeType === 1, held.missing === undefined,
                    held instanceof HTMLSpanElement, held === host.lastChild,
                    held === Object.getOwnPropertyDescriptor(all, "1").value,
                    held === Array.from(all)[1], held === all.namedItem("named"), held === all.old];
                held.marker = 42;
                var calls = 0;
                function listener() { calls++; }
                held.addEventListener("probe", listener);
                host.lastChild.dispatchEvent(new Event("probe"));
                all[1].removeEventListener("probe", listener);
                host.innerHTML = '<span id="new"></span>';
                held.dispatchEvent(new Event("probe"));
                checks.push(calls === 1, held.marker === 42, held.textContent === "before",
                    held.parentNode === null, all.length === 1, all.item(1) === null,
                    all.old === undefined, all.new === host.firstChild, all[0] !== first);
                checks.join("|")
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value, Some(["true"; 18].join("|")));
    }

    #[test]
    fn html_collection_item_converts_nonnumeric_index_for_parsed_elements() {
        let doc = html::parse(
            r#"<!doctype html><html><head></head><body><div id="host"><img><img id="foo"></div></body></html>"#,
        );
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var collection = document.getElementById("host").children;
                var item = collection.item("foo");
                [item === collection[0], item instanceof Element, item && item.tagName].join("|")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true|true|IMG"));
    }

    #[test]
    fn document_named_and_legacy_collections_are_live() {
        let out = env_eval(
            "https://example.com/",
            r#"
                var named = document.getElementsByName("target");
                var scripts = document.scripts;
                var links = document.links;
                var input = document.createElement("input"); input.setAttribute("name", "target");
                var script = document.createElement("script");
                var link = document.createElement("a"); link.href = "/x";
                document.body.append(input, script, link);
                var afterAppend = [named.length, scripts.length, links.length];
                input.remove(); script.remove(); link.remove();
                [Object.prototype.toString.call(named),
                 Object.prototype.toString.call(scripts),
                 named instanceof NodeList, scripts instanceof HTMLCollection,
                 afterAppend.join(","), named.length, scripts.length, links.length].join("|")
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("[object NodeList]|[object HTMLCollection]|true|true|1,1,1|0|0|0")
        );
    }

    #[test]
    fn document_legacy_collections_cover_dom_tree_accessors() {
        let out = env_eval(
            "https://example.com/",
            r#"
                var img = document.body.appendChild(document.createElement("img"));
                var form = document.body.appendChild(document.createElement("form"));
                var embed = document.body.appendChild(document.createElement("embed"));
                var script = document.body.appendChild(document.createElement("script"));
                var link = document.body.appendChild(document.createElement("a"));
                link.setAttribute("href", "/x");
                var anchor = document.body.appendChild(document.createElement("a"));
                anchor.setAttribute("name", "top");
                var images = document.images;
                var counts = [
                  images.length,
                  document.forms.length,
                  document.embeds.length,
                  document.plugins.length,
                  document.links.length,
                  document.scripts.length,
                  document.anchors.length
                ].join(",");
                img.remove();
                counts + "|" + Object.prototype.toString.call(images) + "|" + images.length
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("1,1,1,1,1,1,1|[object HTMLCollection]|0")
        );
    }

    #[test]
    fn document_named_property_getter_returns_iframe_window() {
        let out = env_eval(
            "https://example.com/",
            r#"
                var frame = document.body.appendChild(document.createElement("iframe"));
                frame.setAttribute("name", "test1");
                [
                  "test1" in document,
                  document.test1 === frame.contentWindow,
                  document["test1"] === frame.contentWindow,
                  Object.getOwnPropertyDescriptor(document, "test1").get.call(document) === frame.contentWindow
                ].join("|")
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true|true|true|true"));
    }

    #[test]
    fn document_named_property_getter_returns_collection_for_multiple_matches() {
        let out = env_eval(
            "https://example.com/",
            r#"
                var a = document.body.appendChild(document.createElement("form"));
                var b = document.body.appendChild(document.createElement("form"));
                a.setAttribute("name", "login");
                b.setAttribute("name", "login");
                var named = document.login;
                [
                  "login" in document,
                  named instanceof HTMLCollection,
                  named.length,
                  named[0] === a,
                  named[1] === b
                ].join("|")
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true|true|2|true|true"));
    }

    #[test]
    fn ready_state_advances_to_complete_after_drain() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"document.addEventListener("DOMContentLoaded", function () { console.log("dcl:" + document.readyState); });
                    window.addEventListener("load", function () { console.log("load:" + document.readyState); });"#
                .to_string()],
            "https://example.com/",
        );
        let all: Vec<String> = out.iter().flat_map(|o| o.console.clone()).collect();
        assert!(all.iter().any(|l| l == "dcl:interactive"), "got {all:?}");
        assert!(all.iter().any(|l| l == "load:complete"), "got {all:?}");
    }

    // --- ES modules (`run_modules`) -----------------------------------------------------

    /// Collect every console line across all of `run_modules`'s outputs.
    fn all_console(out: &[EvalOutput]) -> Vec<String> {
        out.iter().flat_map(|o| o.console.clone()).collect()
    }

    /// A fetcher that never serves anything (the static `modules` map is the only source).
    fn no_fetch() -> Box<dyn Fn(&str) -> Option<(String, String)> + Send> {
        Box::new(|_u: &str| None)
    }

    /// A request fetcher that never serves anything (default for tests not exercising `fetch`).
    fn no_request() -> crate::RequestFetcher {
        Arc::new(|_m, _u, _b, _h| None)
    }

    /// A WebSocket connector that always errs (default for tests not exercising `WebSocket`).
    fn no_ws() -> WsConnector {
        Arc::new(|_url, _protocols, _id, _evt| Err("no WebSocket connector".to_string()))
    }

    fn noop_cookie_get() -> Arc<dyn Fn(&str) -> String + Send + Sync> {
        Arc::new(|_| String::new())
    }
    fn noop_cookie_set() -> Arc<dyn Fn(&str, &str) -> bool + Send + Sync> {
        Arc::new(|_, _| false)
    }

    #[test]
    fn two_module_graph_resolves_named_import() {
        let entry = "https://x/app.js".to_string();
        let util = "https://x/util.js".to_string();
        let mut modules = std::collections::HashMap::new();
        // Specifiers are pre-canonicalized (the engine rewrites them to absolute URLs).
        modules.insert(
            entry.clone(),
            r#"import { v } from "https://x/util.js"; console.log("got", v);"#.to_string(),
        );
        modules.insert(util, "export const v = 42;".to_string());

        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            no_fetch(),
            no_request(),
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(
            console.iter().any(|l| l == "got 42"),
            "console was {console:?}"
        );
    }

    #[test]
    fn export_from_reexport_chain_resolves() {
        let entry = "https://x/app.js".to_string();
        let mid = "https://x/mid.js".to_string();
        let leaf = "https://x/leaf.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"import { hello } from "https://x/mid.js"; console.log(hello());"#.to_string(),
        );
        modules.insert(mid, r#"export * from "https://x/leaf.js";"#.to_string());
        modules.insert(
            leaf,
            r#"export function hello() { return "chained"; }"#.to_string(),
        );

        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            no_fetch(),
            no_request(),
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(
            console.iter().any(|l| l == "chained"),
            "console was {console:?}"
        );
    }

    #[test]
    fn import_meta_url_is_module_canonical_url() {
        let entry = "https://x/sub/mod.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"console.log(import.meta.url);
               const globalThis = {}, URL = null, Function = null;
               console.log(import.meta.resolve("./other.css"));"#
                .to_string(),
        );

        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry.clone()],
            modules,
            no_fetch(),
            no_request(),
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(
            console.iter().any(|l| l == &entry),
            "import.meta.url should be {entry}, console was {console:?}"
        );
        assert!(
            console.iter().any(|l| l == "https://x/sub/other.css"),
            "{console:?}"
        );
    }

    #[test]
    fn import_meta_resolver_captures_the_dependency_url_and_uses_native_url_parsing() {
        let entry = "https://x/main.js".to_owned();
        let modules = HashMap::from([
            (
                entry.clone(),
                r#"#!/usr/bin/env js
                import { resolve } from "./sub/dep.js";
                globalThis.URL = null;
                console.log(resolve("./a b"));
                console.log(import.meta.resolve("./a"));
                try { resolve("http://[") } catch (e) { console.log(e.name) }
                import("./later/async.js").then(m => console.log(m.url));
            "#
                .to_owned(),
            ),
            (
                "https://x/sub/dep.js".into(),
                r#"export const resolve = import.meta.resolve;
                import.meta.url = "https://changed.invalid/";"#
                    .into(),
            ),
            (
                "https://x/later/async.js".into(),
                r#"export const url = import.meta.resolve("./dynamic");"#.into(),
            ),
        ]);
        let (doc, _) = doc_with_body("");
        let (_, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            no_fetch(),
            no_request(),
            noop_cookie_get(),
            noop_cookie_set(),
        );
        assert!(out.iter().all(|o| o.error.is_none()), "{out:?}");
        assert_eq!(
            all_console(&out),
            [
                "https://x/sub/a%20b",
                "https://x/a",
                "TypeError",
                "https://x/later/dynamic"
            ]
        );
    }

    #[test]
    fn import_meta_preserves_module_source_lines() {
        let entry = "https://x/bad.js".to_owned();
        let modules = HashMap::from([(
            entry.clone(),
            "const x = import.meta.url;\nconst y = ;".to_owned(),
        )]);
        let (doc, _) = doc_with_body("");
        let (_, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            no_fetch(),
            no_request(),
            noop_cookie_get(),
            noop_cookie_set(),
        );
        assert!(
            out.iter().any(|o| o
                .error
                .as_deref()
                .is_some_and(|e| e.starts_with("SyntaxError: https://x/bad.js:2:"))),
            "{out:?}"
        );
    }

    #[test]
    fn missing_module_surfaces_error_without_panic() {
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        // Imports a module that isn't present in the map.
        modules.insert(
            entry.clone(),
            r#"import { gone } from "https://x/missing.js"; console.log(gone);"#.to_string(),
        );

        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            no_fetch(),
            no_request(),
            noop_cookie_get(),
            noop_cookie_set(),
        );
        // Must not panic; the entry's evaluation surfaces an error.
        assert!(
            out.iter().any(|o| o.error.is_some()),
            "expected an error, got {out:?}"
        );
    }

    #[test]
    fn side_effect_import_runs_imported_module() {
        let entry = "https://x/app.js".to_string();
        let dep = "https://x/dep.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(entry.clone(), r#"import "https://x/dep.js";"#.to_string());
        modules.insert(dep, r#"console.log("side effect ran");"#.to_string());

        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            no_fetch(),
            no_request(),
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(
            console.iter().any(|l| l == "side effect ran"),
            "console was {console:?}"
        );
    }

    #[test]
    fn response_preserves_bytes_across_body_readers() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(doc, vec![r#"
            (async () => {
                const src = new Uint8Array([1,255,0,2]);
                const r = new Response(new DataView(src.buffer,1,2));
                const full = new Response(src.buffer);
                src.fill(5);
                const bytes = async resp => Array.from(new Uint8Array(await resp.arrayBuffer()));
                const clone = r.clone();
                const blob = await r.clone().blob();
                const chunk = await r.clone().body.getReader().read();
                console.log(JSON.stringify([await bytes(new Response("é")), await bytes(full),
                    await bytes(clone), await bytes(new Response(blob)), Array.from(chunk.value),
                    await bytes(r), r.bodyUsed, await r.arrayBuffer().catch(e => e instanceof TypeError),
                    await new Response(new Uint8Array([52,50])).json()]));
            })().catch(e => console.log(String(e)));
        "#.to_string()], "https://x/");
        assert_eq!(
            all_console(&out),
            ["[[195,169],[1,255,0,2],[255,0],[255,0],[255,0],[255,0],true,true,42]"],
            "{out:?}"
        );
    }

    #[test]
    fn fetch_resolves_and_json_parses_via_host_fetcher() {
        // A module fetches a relative URL; the host fetcher serves canned JSON. The Response's
        // .json() must parse it and the value must reach the console (proving fetch + Promise drain).
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"fetch("data.json").then(r => r.json()).then(d => console.log("got:" + d.score));"#
                .to_string(),
        );

        // fetch() now routes through the request fetcher (method/url/body/headers) and parses the
        // host's JSON envelope. The URL is resolved against the page URL before it reaches us.
        let request_fetcher: crate::RequestFetcher = Arc::new(|method, u, _b, _h| {
            assert_eq!(method, "GET");
            assert_eq!(
                u, "https://x/data.json",
                "fetch should resolve relative URLs"
            );
            Some(
                    r#"{"ok":true,"status":200,"statusText":"OK","url":"https://x/data.json","contentType":"application/json","body":"{\"score\": 99}"}"#
                        .to_string().into(),
                )
        });

        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            no_fetch(),
            request_fetcher,
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(
            console.iter().any(|l| l == "got:99"),
            "console was {console:?}"
        );
    }

    #[test]
    fn fetch_rejects_with_typeerror_when_host_fetch_fails() {
        // When the host fetcher returns None, fetch() rejects with a TypeError("Failed to fetch").
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"fetch("nope.json").catch(e => console.log("caught:" + e.name + ":" + e.message));"#
                .to_string(),
        );

        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            no_fetch(),
            no_request(),
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(
            console
                .iter()
                .any(|l| l == "caught:TypeError:Failed to fetch"),
            "console was {console:?}"
        );
    }

    #[test]
    fn fetch_file_scheme_from_remote_origin_is_rejected() {
        // A remote (https) origin must not read local files: fetch("file://…") rejects with a
        // TypeError and the host request fetcher is never reached.
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"fetch("file:///etc/passwd").then(
                r => console.log("unexpected:" + r.status),
                e => console.log("caught:" + e.name)
            );"#
            .to_string(),
        );

        let reached = Arc::new(std::sync::Mutex::new(false));
        let seen = reached.clone();
        let request_fetcher: crate::RequestFetcher = Arc::new(move |_m, _u, _b, _h| {
            *seen.lock().unwrap() = true;
            None
        });

        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            no_fetch(),
            request_fetcher,
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(
            console.iter().any(|l| l == "caught:TypeError"),
            "console was {console:?}"
        );
        assert!(
            !*reached.lock().unwrap(),
            "the host request fetcher must not run for a file:// target"
        );
    }

    #[test]
    fn fetch_file_scheme_from_file_origin_is_allowed() {
        // A `file:` document may still fetch other `file:` URLs (the local-scheme rule permits a
        // matching initiator), so the fix must not over-block local page fetches.
        let entry = "file:///tmp/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"fetch("file:///tmp/data.txt").then(r => r.text()).then(t => console.log("got:" + t));"#
                .to_string(),
        );

        let request_fetcher: crate::RequestFetcher = Arc::new(|_m, u, _b, _h| {
            assert_eq!(u, "file:///tmp/data.txt");
            Some(
                r#"{"ok":true,"status":200,"statusText":"OK","url":"file:///tmp/data.txt","contentType":"text/plain","body":"hello"}"#
                    .into(),
            )
        });

        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "file:///tmp/",
            vec![entry],
            modules,
            no_fetch(),
            request_fetcher,
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(
            console.iter().any(|l| l == "got:hello"),
            "console was {console:?}"
        );
    }

    #[test]
    fn internal_request_primitives_reject_file_from_remote_origin() {
        // Calling the host primitives directly must not bypass the local-scheme rule: a remote
        // (https) page cannot read local files through __request, __fetch, or __startFetch.
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
            const req = hostTestBridge.__request("GET", "file:///etc/passwd", "", "{}");
            const fetched = hostTestBridge.__fetch("file:///etc/passwd");
            const started = hostTestBridge.__startFetch("GET", "file:///etc/passwd", "", "{}");
            console.log(JSON.stringify([
                typeof globalThis.__request, typeof globalThis.__fetch, typeof globalThis.__startFetch,
                req, fetched, started
            ]));
        "#
            .to_string(),
        );

        let fetches = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_fetches = fetches.clone();
        let fetcher: Box<dyn Fn(&str) -> Option<(String, String)> + Send> =
            Box::new(move |u: &str| {
                seen_fetches.lock().unwrap().push(u.to_string());
                Some(("SECRET".to_string(), "text/plain".to_string()))
            });
        let requests = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_requests = requests.clone();
        let request_fetcher: crate::RequestFetcher = Arc::new(move |_m, u, _b, _h| {
            seen_requests.lock().unwrap().push(u.to_string());
            Some("SECRET".into())
        });

        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            fetcher,
            request_fetcher,
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(
            console
                .iter()
                .any(|l| l == r#"["undefined","undefined","undefined",null,null,null]"#),
            "console was {console:?}"
        );
        assert!(
            fetches.lock().unwrap().is_empty(),
            "the host fetcher must not run for a file:// target: {:?}",
            fetches.lock().unwrap()
        );
        assert!(
            requests.lock().unwrap().is_empty(),
            "the host request fetcher must not run for a file:// target: {:?}",
            requests.lock().unwrap()
        );
    }

    #[test]
    fn internal_request_primitives_allow_file_from_file_origin() {
        // A file: document may still call the primitives for file: targets.
        let entry = "file:///tmp/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"console.log("req=" + hostTestBridge.__request("GET", "file:///tmp/data.txt", "", "{}"));"#
                .to_string(),
        );

        let request_fetcher: crate::RequestFetcher = Arc::new(|_m, u, _b, _h| {
            assert_eq!(u, "file:///tmp/data.txt");
            Some(
                r#"{"ok":true,"status":200,"statusText":"OK","url":"file:///tmp/data.txt","contentType":"text/plain","body":"hello"}"#
                    .into(),
            )
        });

        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "file:///tmp/",
            vec![entry],
            modules,
            no_fetch(),
            request_fetcher,
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(
            console
                .iter()
                .any(|l| l.starts_with("req={") && l.contains("hello")),
            "console was {console:?}"
        );
    }

    #[test]
    fn cors_preflight_settles_once_before_load_timeouts() {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = calls.clone();
        let fetcher: crate::RequestFetcher = Arc::new(move |method, url, _, raw| {
            let path = url.rsplit('/').next().unwrap();
            let headers: serde_json::Value = serde_json::from_str(raw).unwrap();
            let requested = headers["Access-Control-Request-Method"]
                .as_str()
                .unwrap_or_default();
            let accept = headers["Accept"].as_str().unwrap_or_default();
            seen.lock()
                .unwrap()
                .push(format!("{path}:{method}:{requested}:{accept}"));
            if method == "OPTIONS" {
                std::thread::sleep(std::time::Duration::from_millis(10));
                if path == "network" {
                    return None;
                }
                let status = if path == "redirect" { 307 } else { 200 };
                let allow = if path == "denied" { "PATCH" } else { "patch" };
                return Some(
                    serde_json::json!({
                        "status": status, "headers": [
                            ["Access-Control-Allow-Origin", "*"],
                            ["Access-Control-Allow-Methods", allow],
                            ["Access-Control-Max-Age", "0"],
                            ["Location", "https://other.test/moved"]
                        ]
                    })
                    .to_string()
                    .into(),
                );
            }
            Some(r#"{"status":200,"headers":[["Access-Control-Allow-Origin","*"]]}"#.into())
        });
        let (session, _, out) = Session::new(
            html::parse("<body></body>"),
            vec![r#"
                var events = [];
                const timer = setTimeout(() => events.push('timeout'), 2000);
                Promise.all(['ok', 'denied', 'redirect', 'network'].map(path =>
                    fetch(new Request('https://other.test/' + path, {method:'patch'}))
                        .then(r => r.status, e => e.name)
                )).then(results => { clearTimeout(timer); events.push(...results); });
            "#
            .into()],
            Vec::new(),
            HashMap::new(),
            "https://example.test/",
            no_fetch(),
            fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "{out:?}");
        assert_eq!(
            session.repl_eval("events.join('|')").0,
            "200|TypeError|TypeError|TypeError"
        );
        let mut requests = calls.lock().unwrap().clone();
        requests.sort();
        assert_eq!(
            requests,
            [
                "denied:OPTIONS:patch:*/*",
                "network:OPTIONS:patch:*/*",
                "ok:OPTIONS:patch:*/*",
                "ok:patch::",
                "redirect:OPTIONS:patch:*/*"
            ]
        );
    }

    #[test]
    fn async_fetch_resolves_during_init_drain() {
        // The async fetch() must complete during Session::new's init drain even though the host
        // request takes time: the request runs on a background thread and the drain keeps looping
        // while it is in flight, then settles the promise and runs the .then chain. We assert the
        // page wrote the response into a DOM attribute before the snapshot was taken.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"fetch('https://x/a').then(r => r.text()).then(t => document.body.setAttribute('data-a', t));"#
                .to_string(),
        );
        // Test request fetcher: sleep ~50ms then return a canned envelope. Arc + Send + Sync so the
        // background request thread can run it.
        let request_fetcher: crate::RequestFetcher = Arc::new(|_m, _u, _b, _h| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            Some(
                    r#"{"ok":true,"status":200,"statusText":"OK","url":"https://x/a","contentType":"text/plain","body":"AA"}"#
                        .to_string().into(),
                )
        });
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            request_fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let got = match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get("data-a").cloned(),
            _ => None,
        };
        assert_eq!(
            got.as_deref(),
            Some("AA"),
            "data-a should be set by the resolved fetch"
        );
    }

    #[test]
    fn service_worker_register_runs_lifecycle_to_activated() {
        // With a fetcher that serves the worker script as JS, register() resolves with a
        // ServiceWorkerRegistration whose worker starts in "installing" and is advanced through the
        // lifecycle to "activated" (becoming the registration's active worker) during the init
        // drain. The registration's navigationPreload also round-trips a header value.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                navigator.serviceWorker.register('sw.js').then(function (reg) {
                  var w = reg.installing;
                  document.body.setAttribute('data-initial', w ? w.state : 'none');
                  w.addEventListener('statechange', function () {
                    if (w.state === 'activated') {
                      document.body.setAttribute('data-final', reg.active === w ? 'activated' : 'mismatch');
                    }
                  });
                  return reg.navigationPreload.setHeaderValue('hello')
                    .then(function () { return reg.navigationPreload.getState(); })
                    .then(function (s) { document.body.setAttribute('data-hdr', s.headerValue); });
                }, function (e) { document.body.setAttribute('data-err', (e && e.name) || String(e)); });
            "#
            .to_string(),
        );
        // Serve any requested URL as a JavaScript resource (echoing the URL into the envelope).
        let request_fetcher: crate::RequestFetcher = Arc::new(|_m, u, _b, _h| {
            Some(format!(
                r#"{{"ok":true,"status":200,"statusText":"OK","url":"{u}","contentType":"text/javascript","body":"// worker"}}"#
            ).into())
        });
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            request_fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = |name: &str| match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get(name).cloned(),
            _ => None,
        };
        assert_eq!(attr("data-err"), None, "register should not reject");
        assert_eq!(attr("data-initial").as_deref(), Some("installing"));
        assert_eq!(attr("data-final").as_deref(), Some("activated"));
        assert_eq!(attr("data-hdr").as_deref(), Some("hello"));
    }

    #[test]
    fn service_worker_runs_script_and_round_trips_messages() {
        // The worker script executes in a ServiceWorkerGlobalScope: it can call skipWaiting() and
        // register a `message` listener that replies through event.source (the page client). After
        // activation the page posts a message to registration.active and receives the worker's reply
        // on navigator.serviceWorker, exercising the full page<->worker messaging bridge.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                navigator.serviceWorker.onmessage = function (e) {
                  document.body.setAttribute('data-reply', e.data);
                };
                navigator.serviceWorker.register('sw.js').then(function (reg) {
                  var w = reg.installing;
                  w.addEventListener('statechange', function () {
                    if (w.state === 'activated') { reg.active.postMessage('ping'); }
                  });
                });
            "#
            .to_string(),
        );
        // Imported global lexicals persist only in the worker. The listener can
        // use the imported binding without leaking page globals into the worker.
        let request_fetcher: crate::RequestFetcher = Arc::new(move |_m, u, _b, _h| {
            let worker_body = if u.ends_with("prefix.js") {
                "const prefix = typeof document === 'undefined' && self === globalThis ? 'pong:' : 'wrong realm:';"
            } else {
                "importScripts('prefix.js'); self.skipWaiting(); self.addEventListener('message', function (e) { e.source.postMessage(prefix + e.data); });"
            };
            Some(format!(
                r#"{{"ok":true,"status":200,"statusText":"OK","url":"{u}","contentType":"text/javascript","body":"{worker_body}"}}"#
            ).into())
        });
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            request_fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let reply = match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get("data-reply").cloned(),
            _ => None,
        };
        assert_eq!(reply.as_deref(), Some("pong:ping"));
    }

    #[test]
    fn worker_interfaces_are_only_exposed_in_the_worker_realm() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
                const names = ['WorkerGlobalScope', 'DedicatedWorkerGlobalScope',
                               'WorkerNavigator', 'WorkerLocation'];
                const src = `
                    const role = self.name;
                    onmessage = ({data}) => postMessage([
                        role, data.every(name => typeof self[name] === 'function'),
                        self instanceof WorkerGlobalScope,
                        self instanceof DedicatedWorkerGlobalScope
                    ]);
                `;
                const worker = new Worker(URL.createObjectURL(new Blob([src])), {name: "pool-member"});
                worker.onmessage = e => document.body.setAttribute('data-reply',
                    [names.every(name => !(name in window)), ...e.data].join());
                worker.postMessage(names);
            "#
            .into()],
            "https://example.com/app/",
        );
        assert!(out.iter().all(|o| o.error.is_none()), "{out:?}");
        assert_eq!(
            attr_of(&doc, body, "data-reply").as_deref(),
            Some("true,pool-member,true,true,true")
        );
    }

    #[test]
    fn dedicated_worker_round_trips_messages_and_imports() {
        // A dedicated Worker runs its script in a DedicatedWorkerGlobalScope on the page's shared
        // event loop. The page posts a message; the worker replies via self.postMessage; the reply
        // arrives on worker.onmessage. Exercises construction, synchronous script fetch,
        // importScripts, `with (self)` bare-global scoping (the worker calls bare `tag(...)` and
        // bare `postMessage(...)`), and bidirectional structured-clone messaging.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var w = new Worker('worker.js');
                w.onmessage = function (e) { document.body.setAttribute('data-reply', e.data); };
                w.postMessage('ping');
            "#
            .to_string(),
        );
        let request_fetcher: crate::RequestFetcher = Arc::new(|_m, u, _b, _h| {
            let body = if u.ends_with("helper.js") {
                "self.tag = function (s) { return 'pong:' + s; };"
            } else if u.ends_with("worker.js") {
                "importScripts('helper.js'); self.onmessage = function (e) { postMessage(tag(e.data)); };"
            } else {
                ""
            };
            Some(format!(
                r#"{{"ok":true,"status":200,"statusText":"OK","url":"{u}","contentType":"text/javascript","body":"{body}"}}"#
            ).into())
        });
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            request_fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let reply = match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get("data-reply").cloned(),
            _ => None,
        };
        assert_eq!(reply.as_deref(), Some("pong:ping"));
    }

    #[test]
    fn dedicated_worker_importscripts_shares_top_level_declarations() {
        // The realm fix: each worker is its own Lumen realm, so `self === globalThis` and top-level
        // `function`/`var` declarations in an importScripts'd file become worker globals visible to
        // later scripts — exactly what canvas-tests.js et al. rely on (bare `function _assertSame`).
        // Here helper.js declares a bare `function helperFn` and a bare `var helperVar`; the worker
        // reports both back, proving cross-file global sharing inside the worker realm.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var w = new Worker('worker.js');
                w.onmessage = function (e) { document.body.setAttribute('data-reply', e.data); };
            "#
            .to_string(),
        );
        let request_fetcher: crate::RequestFetcher = Arc::new(|_m, u, _b, _h| {
            let body = if u.ends_with("helper.js") {
                // Bare top-level declarations (no `self.` / `var x =` on globalThis).
                "function helperFn(s) { return 'fn:' + s; } var helperVar = 'V';"
            } else if u.ends_with("worker.js") {
                "importScripts('helper.js'); postMessage(helperFn(helperVar));"
            } else {
                ""
            };
            Some(format!(
                r#"{{"ok":true,"status":200,"statusText":"OK","url":"{u}","contentType":"text/javascript","body":"{body}"}}"#
            ).into())
        });
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            request_fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let reply = match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get("data-reply").cloned(),
            _ => None,
        };
        assert_eq!(reply.as_deref(), Some("fn:V"));
    }

    #[test]
    fn dom_exception_webidl_constants_and_branding() {
        // DOMException exposes the legacy code constants (enumerable, on the interface object) and
        // reads message/name/code through branding-checked prototype getters.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var out = [];
                var e = new DOMException("m", "SyntaxError");
                out.push(e.name === "SyntaxError" && e.code === 12 && e.message === "m");
                out.push(DOMException.INDEX_SIZE_ERR === 1 && DOMException.DATA_CLONE_ERR === 25);
                try { Object.getOwnPropertyDescriptor(DOMException.prototype, "code").get.call({}); out.push(false); }
                catch (err) { out.push(err instanceof TypeError); }
                out.push(new URLSearchParams(DOMException).toString().indexOf("INDEX_SIZE_ERR=1") === 0);
                try { new URLSearchParams(DOMException.prototype); out.push(false); }
                catch (err) { out.push(err instanceof TypeError); }
                document.body.setAttribute('data-out', out.join(","));
            "#
            .to_string(),
        );
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get("data-out").cloned(),
            _ => None,
        };
        assert_eq!(attr.as_deref(), Some("true,true,true,true,true"));
    }

    #[test]
    fn url_parse_file_drive_letter_pipe() {
        // An absolute file: URL's drive-letter `X|` normalizes to `X:`.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var out = [];
                out.push(new URL("file:///w|/m").href);
                out.push(new URL("file:C|/m/").href);
                document.body.setAttribute('data-out', out.join("|"));
            "#
            .to_string(),
        );
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get("data-out").cloned(),
            _ => None,
        };
        assert_eq!(attr.as_deref(), Some("file:///w:/m|file:///C:/m/"));
    }

    #[test]
    fn url_parse_opaque_and_slash_edges() {
        // Opaque-path trailing space encodes the last as %20; for a non-file special base a relative
        // input with 3+ leading slashes collapses to the authority's host; file keeps the slashes.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var out = [];
                out.push(new URL("non-special:opaque  ?hi").href);
                out.push(new URL("///test", "http://example.org/").href);
                out.push(new URL("///example.org/path", "http://example.org/").href);
                out.push(new URL("///test", "file:///tmp/x").href);
                document.body.setAttribute('data-out', out.join("|"));
            "#
            .to_string(),
        );
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get("data-out").cloned(),
            _ => None,
        };
        assert_eq!(
            attr.as_deref(),
            Some("non-special:opaque %20?hi|http://test/|http://example.org/path|file:///test"),
        );
    }

    #[test]
    fn url_webidl_conformance() {
        // URL/URLSearchParams are proper WebIDL interfaces: members on the prototype, @@toStringTag,
        // constructors throw without `new`, and methods enforce required arguments.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var out = [];
                out.push(Object.getOwnPropertyDescriptor(URL.prototype, "href") != null); // on prototype
                out.push(Object.prototype.toString.call(new URL("http://h/")) === "[object URL]");
                out.push(URL.length === 1);
                try { URL("http://h/"); out.push(false); } catch (e) { out.push(e instanceof TypeError); }
                out.push(Object.getOwnPropertyDescriptor(URLSearchParams.prototype, "append") != null);
                try { URLSearchParams(); out.push(false); } catch (e) { out.push(e instanceof TypeError); }
                var p = new URLSearchParams("a=1&b=2");
                try { p.get(); out.push(false); } catch (e) { out.push(e instanceof TypeError); }
                out.push(p.size === 2 && p[Symbol.iterator] === p.entries);
                document.body.setAttribute('data-out', out.join(","));
            "#
            .to_string(),
        );
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get("data-out").cloned(),
            _ => None,
        };
        assert_eq!(
            attr.as_deref(),
            Some("true,true,true,true,true,true,true,true")
        );
    }

    #[test]
    fn window_open_throws_on_invalid_url() {
        // window.open() with an unparseable URL throws a SyntaxError DOMException; a valid URL
        // returns a window.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var bad = '';
                try { self.open('file://example:1/'); } catch (e) { bad = e.name; }
                document.body.setAttribute('data-bad', bad);
                document.body.setAttribute('data-good', String(self.open('https://ok.example/') != null));
            "#
            .to_string(),
        );
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = |name: &str| match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get(name).cloned(),
            _ => None,
        };
        assert_eq!(
            attr("data-bad").as_deref(),
            Some("SyntaxError"),
            "invalid URL throws SyntaxError"
        );
        assert_eq!(
            attr("data-good").as_deref(),
            Some("true"),
            "valid URL returns a window"
        );
    }

    #[test]
    fn urlsearchparams_usvstring_record_init() {
        // Object init builds a record<USVString,USVString>: lone surrogates -> U+FFFD, and coerced
        // keys collapse (later value wins, first position kept).
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var a = new URLSearchParams({ "x\uDC53": "1", "x\uDC5C": "2", "x\uDC65": "3" });
                var b = new URLSearchParams({ "\uD835x": "1", "xx": "2", "\uD83Dx": "3" });
                document.body.setAttribute('data-a', a.toString());
                document.body.setAttribute('data-b', b.toString());
            "#
            .to_string(),
        );
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = |name: &str| match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get(name).cloned(),
            _ => None,
        };
        // U+FFFD encodes to %EF%BF%BD in application/x-www-form-urlencoded.
        assert_eq!(
            attr("data-a").as_deref(),
            Some("x%EF%BF%BD=3"),
            "3 keys collapse to one, last value"
        );
        assert_eq!(
            attr("data-b").as_deref(),
            Some("%EF%BF%BDx=3&xx=2"),
            "first position kept, value updated"
        );
    }

    #[test]
    fn anchor_click_executes_javascript_url() {
        // Clicking <a href="javascript:..."> runs the script in the page realm; a javascript: URL
        // that fails to parse (invalid host) does not execute.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var a = document.body.appendChild(document.createElement('a'));
                a.href = 'javascript:globalThis.ranGood = (globalThis.ranGood || 0) + 7';
                a.click();
                a.href = 'javascript://test:test/%0aglobalThis.ranBad = 1';
                a.click();
                // javascript: URLs run in a queued task, so read after them.
                setTimeout(function () {
                  document.body.setAttribute('data-good', String(globalThis.ranGood));
                  document.body.setAttribute('data-bad', String(globalThis.ranBad));
                }, 0);
            "#
            .to_string(),
        );
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = |name: &str| match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get(name).cloned(),
            _ => None,
        };
        assert_eq!(
            attr("data-good").as_deref(),
            Some("7"),
            "valid javascript: URL executes"
        );
        assert_eq!(
            attr("data-bad").as_deref(),
            Some("undefined"),
            "invalid-host javascript: URL does not execute"
        );
    }

    #[test]
    fn named_details_close_peers_in_the_same_tree() {
        let out = env_eval(
            "https://example.test/",
            r#"
            document.body.innerHTML = '<details name="nav" open><summary>A</summary></details><section><details name="nav"><summary>B</summary></details></section><details open></details>';
            const [a,b,c] = document.querySelectorAll("details");
            b.querySelector("summary").click();
            const result = [a.open,b.open,c.open];
            a.open = true;
            result.push(a.open,b.open);
            c.name = "nav";
            result.push(c.open,a.open);
            const detached = document.createElement("details");
            detached.name = "nav";
            detached.open = true;
            result.push(detached.open,a.open);
            result.join()
        "#,
        );
        assert_eq!(out.error, None);
        assert_eq!(
            out.value.as_deref(),
            Some("false,true,true,true,false,false,true,true,true")
        );
    }

    #[test]
    fn click_dispatch_runs_one_activation_behavior() {
        let (doc, _body) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
              var events = [];
              var outer = document.createElement('input'); outer.type = 'checkbox';
              var inner = document.createElement('input'); inner.type = 'checkbox';
              outer.appendChild(inner); document.body.appendChild(outer);
              outer.addEventListener('input', function (event) { if (event.target === outer) events.push('outer'); });
              inner.addEventListener('input', function () { events.push('inner'); });
              inner.click();

              var canceled = document.createElement('input'); canceled.type = 'checkbox';
              var canceledInputs = 0;
              canceled.addEventListener('click', function (event) { event.preventDefault(); });
              canceled.addEventListener('input', function () { canceledInputs++; });
              document.body.appendChild(canceled); canceled.click();

              var blockedOuter = document.createElement('input'); blockedOuter.type = 'checkbox';
              var label = document.createElement('label');
              var button = document.createElement('button'); button.type = 'button';
              label.appendChild(button); blockedOuter.appendChild(label); document.body.appendChild(blockedOuter);
              button.click();
              [events.join(','), inner.checked, outer.checked,
               canceled.checked, canceledInputs, blockedOuter.checked].join('|')
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("inner|true|false|false|0|false")
        );
    }

    #[test]
    fn timer_await_resumes_in_page_before_pumping_iframes() {
        let page = html::parse("<body><iframe></iframe></body>");
        let script = r#"
            var pageSetting = "parent";
            setTimeout(async () => {
                const owner = window;
                await Promise.resolve();
                owner.document.title = [window === owner, location.pathname, pageSetting].join();
            }, 0);
        "#;
        let (session, _, outputs) = Session::new(
            page,
            vec![script.into()],
            Vec::new(),
            HashMap::new(),
            "https://example.test/home",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert_eq!(
            session.repl_eval("document.title").0,
            "true,/home,parent",
            "{outputs:?}"
        );
    }

    #[test]
    fn blank_frame_document_close_completes_each_write_once() {
        let page = html::parse("<body></body>");
        let script = r#"
            const frame = document.body.appendChild(document.createElement("iframe"));
            const doc = frame.contentDocument;
            let loads = 0;
            frame.onload = () => {
                console.log(++loads, frame.contentDocument.body.textContent);
                if (loads === 1) {
                    doc.open();
                    doc.write("<p>next</p>");
                    doc.close();
                }
            };
            doc.open();
            doc.write("superseded");
            doc.close();
            doc.open();
            doc.write("<ruby>a<rt>b</ruby>");
            doc.close();
            doc.close();
            console.log("closed");
        "#;
        let (_, results) = run_with_dom(page, vec![script.to_owned()], "https://example.test/");
        assert_eq!(results[0].error, None, "{results:?}");
        assert_eq!(results[0].console, ["closed", "1 ab", "2 next"]);
    }

    #[test]
    fn blank_frame_adoption_moves_the_original_wrapper() {
        let page = html::parse(r#"<body><iframe src="about:blank"></iframe></body>"#);
        let script = r#"
            const doc = frames[0].document;
            [false, true].every(attached => {
                const node = doc.createElement("div");
                if (attached) doc.body.appendChild(node);
                if (node.ownerDocument !== doc) return false;
                document.body.appendChild(node);
                return node.ownerDocument === document && node === document.body.lastChild &&
                    node.parentNode === document.body && !doc.body.contains(node);
            })
        "#;
        let (_, results) = run_with_dom(page, vec![script.to_owned()], "https://example.test/");
        assert_eq!(results[0].value.as_deref(), Some("true"), "{results:?}");
    }

    #[test]
    fn blank_frame_nodes_throw_in_their_own_realm() {
        let page = html::parse(r#"<body><iframe src="about:blank"></iframe></body>"#);
        let script = r#"
            const f = document.querySelector("iframe");
            const win = frames[0], doc = win.document;
            const results = [doc === f.contentDocument, doc.defaultView === win, win.DOMException !== DOMException];
            for (const create of ["createElement", "createTextNode", "createComment"]) {
                const node = doc[create]("test");
                doc.body.appendChild(node);
                results.push(node.ownerDocument === doc);
                try { node.removeChild(doc) }
                catch (e) { results.push(e.name, e.constructor === win.DOMException) }
            }
            results.join("|")
        "#;
        let (_, results) = run_with_dom(page, vec![script.to_owned()], "https://example.test/");
        let out = &results[0];
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true|true|true|true|NotFoundError|true|true|NotFoundError|true|true|NotFoundError|true"));
    }

    #[test]
    fn remote_frame_exposes_initial_document_before_navigation_task() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const frame = document.createElement("iframe");
            frame.src = "/child";
            document.body.appendChild(frame);
            frame.remove();
            document.body.appendChild(frame);
            const initial = frame.contentDocument;
            const same = initial === frame.contentWindow.document && initial === frame.contentDocument;
            frame.remove();
            [same, initial.readyState, initial !== frame.contentDocument].join(",");
            "#,
        );
        assert_eq!(out.value.as_deref(), Some("true,complete,true"), "{out:?}");
    }

    #[test]
    fn initial_blank_frame_and_detached_documents_are_complete() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const frame = document.body.appendChild(document.createElement("iframe"));
            [frame.contentDocument, frame.contentWindow.document,
             document.implementation.createHTMLDocument(),
             document.implementation.createDocument(null, "root", null)]
                .map(doc => doc.readyState).join(",");
            "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("complete,complete,complete,complete"),
            "{out:?}"
        );
    }

    #[test]
    fn srcless_iframe_has_window_and_location_throws_on_invalid() {
        // A srcless <iframe> still has an about:blank browsing context: contentWindow exposes the
        // frame realm's globals (e.g. DOMException), and assigning contentWindow.location an invalid
        // URL throws the frame's SyntaxError DOMException (PutForwards=href).
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var f = document.body.appendChild(document.createElement('iframe'));
                document.body.setAttribute('data-de', typeof f.contentWindow.DOMException);
                var threw = '';
                try { f.contentWindow.location = 'file://example:1/'; }
                catch (e) { threw = e.name + ':' + (e instanceof f.contentWindow.DOMException); }
                document.body.setAttribute('data-throw', threw);
            "#
            .to_string(),
        );
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = |name: &str| match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get(name).cloned(),
            _ => None,
        };
        assert_eq!(
            attr("data-de").as_deref(),
            Some("function"),
            "frame has DOMException"
        );
        assert_eq!(
            attr("data-throw").as_deref(),
            Some("SyntaxError:true"),
            "invalid location throws frame's SyntaxError"
        );
    }

    #[test]
    fn url_host_setter_conformance() {
        // host setter: a file URL can't have a port, so `host = 'x:123'` is rejected (no-op); a
        // special URL's host setter splits host:port; an opaque-path query removal keeps trailing
        // spaces (encoding the final one).
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var b = document.body;
                var f = new URL('file://y/'); f.host = 'x:123';
                b.setAttribute('data-file', f.href);
                var h = new URL('http://y/'); h.host = 'z:8080';
                b.setAttribute('data-http', h.host + '|' + h.href);
                var u = new URL('data:space    ?test'); u.search = '';
                b.setAttribute('data-opaque', u.href);
            "#
            .to_string(),
        );
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = |name: &str| match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get(name).cloned(),
            _ => None,
        };
        assert_eq!(
            attr("data-file").as_deref(),
            Some("file://y/"),
            "file host with port is rejected"
        );
        assert_eq!(
            attr("data-http").as_deref(),
            Some("z:8080|http://z:8080/"),
            "host splits host:port"
        );
        assert_eq!(
            attr("data-opaque").as_deref(),
            Some("data:space   %20"),
            "opaque trailing space kept"
        );
    }

    #[test]
    fn url_searchparams_conformance() {
        // URLSearchParams/URL conformance: set() updates the first occurrence in place + removes the
        // rest; url.search setter clears searchParams; lenient form percent-decode keeps invalid `%`
        // literal but decodes valid escapes; URL.parse(relative, opaque-base) is null.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var b = document.body;
                var p = new URLSearchParams('a=b&c=d&a=e'); p.set('a', 'B');
                b.setAttribute('data-set', p.toString());
                var u = new URL('http://h/?a=1&b=2&a=3'); u.search = '?';
                b.setAttribute('data-clear', String(u.searchParams.size) + '|' + u.href);
                b.setAttribute('data-dec', new URLSearchParams('b=%2sf%2a').toString());
                b.setAttribute('data-parse', String(URL.parse('undefined', 'aaa:b')));
                b.setAttribute('data-static', typeof URL.canParse + ',' + typeof URL.parse);
            "#
            .to_string(),
        );
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = |name: &str| match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get(name).cloned(),
            _ => None,
        };
        assert_eq!(
            attr("data-set").as_deref(),
            Some("a=B&c=d"),
            "set updates first, removes rest"
        );
        assert_eq!(
            attr("data-clear").as_deref(),
            Some("0|http://h/?"),
            "url.search='?' -> empty (non-null) query: 0 params, href keeps the '?'"
        );
        assert_eq!(
            attr("data-dec").as_deref(),
            Some("b=%252sf*"),
            "lenient form decode"
        );
        assert_eq!(
            attr("data-parse").as_deref(),
            Some("null"),
            "relative vs opaque base is null"
        );
        assert_eq!(
            attr("data-static").as_deref(),
            Some("function,function"),
            "URL.canParse/parse exist"
        );
    }

    #[test]
    fn frame_network_scripts_use_the_resource_loader_in_order_without_retrying_errors() {
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let resources = requests.clone();
        let fetch = Box::new(move |url: &str| {
            resources.lock().unwrap().push(url.to_owned());
            url.ends_with("first.js").then(|| {
                (
                    "window.order = 'first'".to_owned(),
                    "text/javascript".to_owned(),
                )
            })
        });
        let transport: crate::RequestFetcher = Arc::new(|_, url, _, _| {
            assert_eq!(url, "https://example.test/sub/frame.html");
            let body = r#"<script src="first.js"></script><script src="missing.js"></script><script>window.order += '-inline'</script>"#;
            Some(
                serde_json::json!({"url":url,"body":body,"status":200})
                    .to_string()
                    .into(),
            )
        });
        let (session, _, results) = Session::new(
            html::parse("<body></body>"),
            vec![r#"const frame = document.createElement('iframe');
                frame.src = 'sub/frame.html';
                document.body.appendChild(frame);"#
                .into()],
            Vec::new(),
            HashMap::new(),
            "https://example.test/",
            fetch,
            transport,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(results.iter().all(|o| o.error.is_none()), "{results:?}");
        assert_eq!(
            requests.lock().unwrap().as_slice(),
            [
                "https://example.test/sub/first.js",
                "https://example.test/sub/missing.js"
            ]
        );
        assert_eq!(
            session.repl_eval("frame.contentWindow.order").0,
            "first-inline"
        );
    }

    #[test]
    fn frame_stylesheet_discovery_reuses_completed_links_before_load() {
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let resources = requests.clone();
        let fetch = Box::new(move |url: &str| {
            resources.lock().unwrap().push(url.to_owned());
            let (css, mime) = if url.ends_with("blocking.js") {
                ("", "text/javascript")
            } else if url.ends_with("wrong.css") {
                ("body { width: 90px }", "text/plain")
            } else {
                ("body { width: 37px }", "text/css")
            };
            Some((css.to_owned(), mime.to_owned()))
        });
        let frames = requests.clone();
        let transport: crate::RequestFetcher = Arc::new(move |_, url, _, _| {
            let body = if url.ends_with("frame.html") {
                r#"<body>
                    <script src="blocking.js"></script>
                    <link rel="alternate stylesheet" href="untitled.css">
                    <link rel="stylesheet" type="text/plain" href="unsupported.css">
                    <link rel="stylesheet" disabled href="disabled.css">
                    <link rel="stylesheet" title="rejected" href="wrong.css">
                    <link rel="stylesheet" title="preferred" href="active.css">
                    <script>
                        getComputedStyle(document.body).width;
                        document.body.className = 'changed';
                        window.measured = getComputedStyle(document.body).width;
                    </script>"#
            } else {
                frames.lock().unwrap().push(url.to_owned());
                ""
            };
            Some(
                serde_json::json!({"url":url,"body":body,"status":200})
                    .to_string()
                    .into(),
            )
        });
        let (session, _, results) = Session::new(
            html::parse("<body></body>"),
            vec![r#"
                var events = [];
                const f = document.createElement('iframe');
                f.onload = () => events.push(f.contentDocument.readyState, f.contentWindow.measured);
                f.src = 'sub/frame.html';
                document.body.appendChild(f);
                addEventListener('load', () => events.push('parent'));
            "#.into()],
            Vec::new(), HashMap::new(), "https://example.test/", fetch, transport,
            no_ws(), noop_cookie_get(), noop_cookie_set(), None,
        );
        assert!(results.iter().all(|o| o.error.is_none()), "{results:?}");
        assert_eq!(
            requests.lock().unwrap().as_slice(),
            [
                "https://example.test/sub/wrong.css",
                "https://example.test/sub/active.css",
                "https://example.test/sub/blocking.js"
            ]
        );
        assert_eq!(
            session.repl_eval("events.sort().join('|')").0,
            "37px|complete|parent"
        );
    }

    #[test]
    fn iframe_explicit_origin_policy_reaches_request_and_child_document() {
        let (doc, body) = doc_with_body("");
        let entry = "https://parent.test/app.js".to_string();
        let modules = std::collections::HashMap::from([(
            entry.clone(),
            r#"
          addEventListener('message', function(e){document.body.setAttribute('data-ref',e.data)});
          var f=document.createElement('iframe');
          f.setAttribute('referrerpolicy','strict-origin-when-cross-origin');
          f.src='https://child.test/embed';
          document.body.appendChild(f);
        "#
            .to_owned(),
        )]);
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let fetch: crate::RequestFetcher = Arc::new(move |_, url, _, headers| {
            if url != "https://child.test/embed" {
                return None;
            }
            seen.lock().unwrap().push(headers.to_owned());
            Some(r#"{"ok":true,"status":200,"url":"https://child.test/embed","contentType":"text/html","body":"<body><script>parent.postMessage(document.referrer,'*');</script></body>"}"#.into())
        });
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://parent.test/a?q=private#secret",
            no_fetch(),
            fetch,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "{out:?}");
        assert_eq!(
            requests.lock().unwrap().as_slice(),
            [r#"{"Referer":"https://parent.test/"}"#]
        );
        let dom::NodeData::Element(e) = &snapshot.get(body).data else {
            panic!()
        };
        assert_eq!(
            e.attrs.get("data-ref").map(String::as_str),
            Some("https://parent.test/")
        );
    }

    #[test]
    fn iframe_messages_use_initial_name_and_sender_origin() {
        let (doc, _) = doc_with_body("");
        let script = r#"
            const messages = [];
            addEventListener("message", e => messages.push(e.data + ":" + e.origin));
            for (const mode of ["remote", "local", "opaque"]) {
                const frame = document.createElement("iframe");
                if (mode === "opaque") frame.setAttribute("sandbox", "allow-scripts");
                if (mode === "remote") frame.src = "https://redirect.test/start";
                else frame.srcdoc = "<script>parent.postMessage(window.name, '*')<\/script>";
                frame.name = mode;
                document.body.appendChild(frame);
            }
        "#;
        let (session, _, outputs) = Session::new(
            doc,
            vec![script.into()],
            Vec::new(),
            HashMap::new(),
            "https://parent.test/path",
            no_fetch(),
            Arc::new(|_, url, _, _| {
                assert_eq!(url, "https://redirect.test/start");
                Some(r#"{"ok":true,"status":200,"url":"https://player.test:8443/embed","body":"<script>parent.postMessage(window.name, '*')</script>"}"#.into())
            }),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert_eq!(
            session.repl_eval("messages.sort().join('|')").0,
            "local:https://parent.test|opaque:null|remote:https://player.test:8443",
            "{outputs:?}",
        );
    }

    #[test]
    fn iframe_loads_runs_scripts_and_cross_frame_postmessage() {
        // An <iframe src> loads as a real nested realm: its script runs, the element fires `load`,
        // and cross-frame postMessage works both ways. The frame's script posts to parent on a
        // message; the page posts to the frame and records the reply.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var f = document.createElement('iframe');
                f.onload = function () { document.body.setAttribute('data-loaded', 'yes'); };
                window.addEventListener('message', function (e) { document.body.setAttribute('data-reply', e.data); });
                f.src = 'https://child.test/frame.html';
                document.body.appendChild(f);
                f.onload = function () {
                  document.body.setAttribute('data-loaded', 'yes');
                  f.contentWindow.postMessage('hi', '*');
                };
            "#
            .to_string(),
        );
        let request_fetcher: crate::RequestFetcher = Arc::new(|_m, u, _b, _h| {
            if u.ends_with("frame.html") {
                let body = "<!doctype html><html><body><script>self.addEventListener('message', function (e) { parent.postMessage(e.origin + ':' + e.data, '*'); });<\\/script></body></html>";
                Some(format!(
                    r#"{{"ok":true,"status":200,"statusText":"OK","url":"{u}","contentType":"text/html","body":"{body}"}}"#
                ).into())
            } else {
                None
            }
        });
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x:8443/page",
            no_fetch(),
            request_fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = |name: &str| match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get(name).cloned(),
            _ => None,
        };
        assert_eq!(
            attr("data-loaded").as_deref(),
            Some("yes"),
            "iframe should fire load"
        );
        assert_eq!(
            attr("data-reply").as_deref(),
            Some("https://x:8443:hi"),
            "cross-frame postMessage round-trip"
        );
    }

    #[test]
    fn parent_requests_keep_their_origin_when_a_frame_runs_scripts() {
        let (doc, body) = doc_with_body("");
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = requests.clone();
        let transport: crate::RequestFetcher = Arc::new(move |_method, url, _, _| {
            let body = if url.ends_with("frame.html") {
                "<script>(async () => { await 0; await fetch('/child'); })();</script>"
            } else {
                log.lock().unwrap().push(url.to_string());
                if url.ends_with("/products") {
                    "Palette"
                } else {
                    "ok"
                }
            };
            Some(serde_json::json!({"status":200, "ok":true, "url":url, "body":body, "contentType":"text/html"}).to_string().into())
        });
        let source = r#"
            Promise.resolve().then(() => fetch('/catalog'));
            const frame=document.createElement('iframe');
            (async () => {
                await 0;
                const response = await fetch("/products");
                const link = document.createElement("a");
                link.textContent = await response.text();
                document.body.appendChild(link);
            })();
            const saved = window.setTimeout;
            window.setTimeout = () => { throw new Error("page timer"); };
            frame.src='https://child.test/obsolete';
            document.body.appendChild(frame);
            if (typeof frame.contentWindow.document.open !== "function") throw Error("no initial document");
            frame.src='https://child.test/frame.html';
            window.setTimeout = saved;
        "#;
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![source.into()],
            vec![],
            std::collections::HashMap::<String, String>::new(),
            "https://parent.test/",
            no_fetch(),
            transport,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "{out:?}");
        assert_eq!(text_content(&snapshot, body), "Palette");
        let mut requests = requests.lock().unwrap().clone();
        requests.sort();
        assert_eq!(
            requests,
            [
                "https://child.test/child",
                "https://parent.test/catalog",
                "https://parent.test/products"
            ]
        );
    }

    #[test]
    fn iframe_async_fetch_then_postmessage_roundtrips() {
        // A cross-origin frame that, on receiving an OBJECT message, does an async CORS fetch and
        // posts the result back to the parent — the wpt/cors remote-origin pattern (page -> frame ->
        // fetch -> frame -> page). Exercises both the async-fetch drain in a frame realm AND
        // cross-realm structuredClone of a plain object (the message payload survives the hop).
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var f = document.createElement('iframe');
                window.addEventListener('message', function (e) { document.body.setAttribute('data-reply', String(e.data)); });
                f.src = 'https://y/frame.html';
                f.onload = function () { f.contentWindow.postMessage({ cmd: 'go', key: 'K' }, '*'); };
                document.body.appendChild(f);
            "#
            .to_string(),
        );
        let request_fetcher: crate::RequestFetcher = Arc::new(|_m, u, _b, _h| {
            if u.ends_with("frame.html") {
                // The cross-origin frame echoes the object's `key` back with the fetched body, so
                // a lost/garbled cross-realm clone (key === undefined) fails the assertion.
                let body = "<!doctype html><html><body><script>self.addEventListener('message', function (e) { var k = e.data.key; var x = new XMLHttpRequest(); x.open('GET', 'https://x/data.txt', true); x.onload = function(){ parent.postMessage('got:' + k + ':' + x.responseText, '*'); }; x.onerror = function(){ parent.postMessage('err', '*'); }; x.send(); });<\\/script></body></html>";
                Some(format!(
                    r#"{{"ok":true,"status":200,"statusText":"OK","url":"{u}","contentType":"text/html","body":"{body}"}}"#
                ).into())
            } else if u.ends_with("data.txt") {
                // ACAO:* so the cross-origin fetch passes the CORS check.
                Some(format!(
                    r#"{{"ok":true,"status":200,"statusText":"OK","url":"{u}","contentType":"text/plain","headers":[["access-control-allow-origin","*"]],"body":"HELLO"}}"#
                ).into())
            } else {
                None
            }
        });
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            request_fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = |name: &str| match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get(name).cloned(),
            _ => None,
        };
        assert_eq!(
            attr("data-reply").as_deref(),
            Some("got:K:HELLO"),
            "frame async fetch result + object payload should round-trip back to the page"
        );
    }

    #[test]
    fn window_open_runs_child_and_opener_postmessage_roundtrips() {
        // window.open() loads a real auxiliary browsing context: the child's script runs, and
        // cross-window postMessage works both ways with correct `event.source` identity (the child
        // posts to `opener`; the page posts to the returned window and the child echoes back).
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var w = window.open('child.html');
                window.addEventListener('message', function (e) {
                  if (e.source === w) { document.body.setAttribute('data-reply', String(e.data)); }
                });
                w.postMessage('hi', '*');
            "#
            .to_string(),
        );
        let request_fetcher: crate::RequestFetcher = Arc::new(|_m, u, _b, _h| {
            if u.ends_with("child.html") {
                let body = "<!doctype html><html><body><script>self.addEventListener('message', function (e) { e.source.postMessage('echo:' + e.data, '*'); });<\\/script></body></html>";
                Some(format!(
                    r#"{{"ok":true,"status":200,"statusText":"OK","url":"{u}","contentType":"text/html","body":"{body}"}}"#
                ).into())
            } else {
                None
            }
        });
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            request_fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = |name: &str| match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get(name).cloned(),
            _ => None,
        };
        assert_eq!(
            attr("data-reply").as_deref(),
            Some("echo:hi"),
            "window.open postMessage round-trip via opener"
        );
    }

    #[test]
    fn iframe_data_url_decodes_and_runs() {
        // An <iframe> with a data: src decodes the URL inline (no fetch), parses it as the frame
        // document, runs its script, and posts to the parent.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                window.addEventListener('message', function (e) {
                  document.body.setAttribute('data-msg', e.data);
                });
                var f = document.body.appendChild(document.createElement('iframe'));
                f.onload = function () {
                  document.body.setAttribute('data-denied', String(f.contentDocument === null));
                };
                f.src = "data:text/html,<a href='http://h/?q=1'>x</a><script>parent.postMessage('ran:' + document.querySelector('a').search,'*')<\/script>";
            "#
            .to_string(),
        );
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = |name: &str| match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get(name).cloned(),
            _ => None,
        };
        assert_eq!(
            attr("data-msg").as_deref(),
            Some("ran:?q=1"),
            "data: frame script runs + posts"
        );
        assert_eq!(
            attr("data-denied").as_deref(),
            Some("true"),
            "data URL frame has an opaque origin"
        );
    }

    #[test]
    fn srcdoc_overrides_and_restores_a_live_blob_frame() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const frame = document.createElement("iframe");
            frame.src = URL.createObjectURL(new Blob(["src"], {type:"text/html"}));
            let loads = 0;
            frame.onload = () => {
                const doc = frame.contentDocument;
                console.log(doc.location.protocol, doc.body.textContent);
                switch (++loads) {
                    case 1: frame.setAttribute("srcdoc", "first"); break;
                    case 2: frame.srcdoc = "second"; break;
                    case 3: frame.removeAttribute("srcdoc"); break;
                }
            };
            document.body.appendChild(frame);
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.console,
            ["blob: src", "about: first", "about: second", "blob: src"]
        );
    }

    #[test]
    fn html_blob_navigation_replaces_the_frame_document() {
        let script = r##"
            const frame = document.body.appendChild(document.createElement("iframe"));
            const url = text => URL.createObjectURL(new Blob([text], {type: "text/html;charset=utf-8"}));
            const first = url("Test");
            const second = url("<p>One<p>Two");
            let count = 0;
            frame.onload = () => {
                const doc = frame.contentDocument;
                doc.normalize();
                if (++count === 1) {
                    console.log(new URL(first).origin, doc.body.textContent);
                    URL.revokeObjectURL(first);
                    frame.src = second + "#part";
                } else {
                    const paragraphs = doc.querySelectorAll("p");
                    console.log(paragraphs.length, paragraphs[0].textContent, paragraphs[1].textContent);
                    URL.revokeObjectURL(second);
                    frame.src = first;
                }
            };
            frame.onerror = () => console.log("revoked");
            frame.src = first;
        "##;
        let (_, results) = run_with_dom(
            html::parse("<body></body>"),
            vec![script.to_owned()],
            "https://example.test/",
        );
        assert_eq!(results[0].error, None, "{results:?}");
        assert_eq!(
            results[0].console,
            ["https://example.test Test", "2 One Two", "revoked"]
        );
    }

    #[test]
    fn iframe_contentdocument_queries_loaded_realm() {
        // Setting iframe.src navigates the frame; contentDocument exposes the loaded realm's parsed
        // document, so querySelector finds its content and the anchor decomposition works.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var f = document.body.appendChild(document.createElement('iframe'));
                f.onload = function () {
                  var a = f.contentDocument.querySelector('a');
                  document.body.setAttribute('data-hash', a.hash);
                  document.body.setAttribute('data-search', a.search);
                };
                f.src = 'page.html';
            "#
            .to_string(),
        );
        let request_fetcher: crate::RequestFetcher = Arc::new(|_m, u, _b, _h| {
            if u.ends_with("page.html") {
                let body =
                    "<!doctype html><html><body><a href='http://h/p?q=1#frag'>x</a></body></html>";
                Some(format!(
                    r#"{{"ok":true,"status":200,"statusText":"OK","url":"{u}","contentType":"text/html","body":"{body}"}}"#
                ).into())
            } else {
                None
            }
        });
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            request_fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = |name: &str| match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get(name).cloned(),
            _ => None,
        };
        assert_eq!(
            attr("data-hash").as_deref(),
            Some("#frag"),
            "frame anchor hash"
        );
        assert_eq!(
            attr("data-search").as_deref(),
            Some("?q=1"),
            "frame anchor search"
        );
    }

    #[test]
    fn async_iframe_navigation_accepts_cross_realm_events() {
        let (doc, body) = doc_with_body("");
        let source = r#"
            var frame, received = 0;
            window.addEventListener('DOMContentLoaded', function (event) {
                document.body.setAttribute('data-ready', String(event.target === document && event.bubbles));
            });
            async function setup() {
                await 0;
                frame = document.body.appendChild(document.createElement('iframe'));
                frame.srcdoc = '<body><button>Run</button></body>';
                await 0;
                var button = frame.contentDocument.querySelector('button');
                button.addEventListener('click', () => received++);
                button.dispatchEvent(new Event('click'));
                var rejected = false;
                try { button.dispatchEvent({__ev: {}, type: 'click'}); } catch(e) { rejected = true; }
                document.body.setAttribute('data-result', received + ':' + rejected);
            }
            setup().catch(e => document.body.setAttribute('data-result', String(e.stack || e)));
        "#;
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![source.into()],
            vec![],
            HashMap::new(),
            "https://example.test/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "{out:?}");
        let dom::NodeData::Element(element) = &snapshot.get(body).data else {
            panic!("body");
        };
        assert_eq!(
            element.attrs.get("data-result").map(String::as_str),
            Some("1:true")
        );
        assert_eq!(
            element.attrs.get("data-ready").map(String::as_str),
            Some("true")
        );
    }

    #[test]
    fn iframe_modules_have_independent_instances_and_globals() {
        let (doc, body) = doc_with_body("");
        let mut modules = HashMap::new();
        modules.insert("https://example.test/counter.mjs".into(),
            "globalThis.count = (globalThis.count || 0) + 1; export const count = globalThis.count;".into());
        let source = r#"
            var fixtures = [];
            for (var i = 0; i < 2; i++) {
                var frame = document.createElement('iframe');
                frame.srcdoc = '<body><script type="module">import {count} from "https://example.test/counter.mjs"; document.body.setAttribute("data-count", count + ":" + import.meta.resolve("./a"));</script></body>';
                document.body.appendChild(frame);
                fixtures.push(frame);
            }
            document.body.setAttribute('data-result', fixtures.map(f => f.contentWindow.count + ':' + f.contentDocument.body.getAttribute('data-count')).join(',') + ':' + typeof globalThis.count);
        "#;
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![source.into()],
            vec![],
            modules,
            "https://example.test/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "{out:?}");
        let dom::NodeData::Element(element) = &snapshot.get(body).data else {
            panic!("body")
        };
        assert_eq!(
            element.attrs.get("data-result").map(String::as_str),
            Some("1:1:https://example.test/a,1:1:https://example.test/a:undefined")
        );
    }

    #[test]
    fn iframe_document_imports_parent_realm_subtree_on_append() {
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var f = document.createElement('iframe');
                document.body.appendChild(f);
                var loads = 0;
                var referenceDoc = document.implementation.createHTMLDocument('');
                referenceDoc.removeChild(referenceDoc.documentElement);
                f.onload = function () {
                  loads++;
                  var foreignClone = f.contentDocument.documentElement.cloneNode(true);
                  document.body.setAttribute('data-foreign-has-body', foreignClone.innerHTML.indexOf('<body') >= 0 ? 'yes' : 'no');
                  referenceDoc.appendChild(foreignClone);
                  document.body.setAttribute('data-reference-root-before-restore', referenceDoc.documentElement ? referenceDoc.documentElement.tagName : 'null');
                  document.body.setAttribute('data-reference-body-before-restore', referenceDoc.body ? referenceDoc.body.tagName : 'null');
                  while (f.contentDocument.firstChild) {
                    f.contentDocument.removeChild(f.contentDocument.firstChild);
                  }
                  f.contentDocument.appendChild(referenceDoc.documentElement.cloneNode(true));
                  document.body.setAttribute('data-frame-root-after-restore', f.contentDocument.documentElement ? f.contentDocument.documentElement.tagName : 'null');
                  document.body.setAttribute('data-frame-body-after-restore', f.contentDocument.body ? f.contentDocument.body.tagName : 'null');
                  f.contentDocument.body.insertBefore(f.contentDocument.createElement('div'), f.contentDocument.body.firstChild);
                  document.body.setAttribute('data-imported', f.contentWindow.readImported());
                  document.body.setAttribute('data-exported-range', typeof f.contentWindow.exportedRange);
                  f.contentWindow.rangeStart = 1;
                  f.contentWindow.makeRange();
                  document.body.setAttribute('data-late-range', typeof f.contentWindow.testRange);
                  document.body.setAttribute('data-frame-global-write', String(f.contentWindow.testRange.startOffset));
                  document.body.setAttribute('data-loads', String(loads));
                  document.body.setAttribute('data-reference-root', referenceDoc.documentElement ? referenceDoc.documentElement.tagName : 'null');
                };
                f.src = 'frame.html';
            "#
            .to_string(),
        );
        let request_fetcher: crate::RequestFetcher = Arc::new(|_m, u, _b, _h| {
            if u.ends_with("frame.html") {
                let frame = r#"<!doctype html><title>Range test iframe</title><body><p id='marker' data-value='copied'>inside</p><script>window.readImported = function () { var n = document.querySelector('#marker'); return n && n.getAttribute('data-value') + ':' + n.textContent; }; window.exportedRange = document.createRange(); window.makeRange = function () { var n = document.querySelector('#marker').firstChild; var r = document.createRange(); r.setStart(n, window.rangeStart); r.setEnd(n, window.rangeStart + 1); window.testRange = r; };</script></body>"#;
                Some(format!(
                    r#"{{"ok":true,"status":200,"statusText":"OK","url":"{u}","contentType":"text/html","body":"{frame}"}}"#
                ).into())
            } else {
                None
            }
        });
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            request_fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = |name: &str| match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get(name).cloned(),
            _ => None,
        };
        assert_eq!(
            attr("data-reference-root-before-restore").as_deref(),
            Some("HTML")
        );
        assert_eq!(attr("data-foreign-has-body").as_deref(), Some("yes"));
        assert_eq!(
            attr("data-reference-body-before-restore").as_deref(),
            Some("BODY")
        );
        assert_eq!(
            attr("data-frame-root-after-restore").as_deref(),
            Some("HTML")
        );
        assert_eq!(
            attr("data-frame-body-after-restore").as_deref(),
            Some("BODY")
        );
        let imported = attr("data-imported");
        assert_eq!(imported.as_deref(), Some("copied:inside"));
        assert_eq!(attr("data-exported-range").as_deref(), Some("object"));
        assert_eq!(attr("data-late-range").as_deref(), Some("object"));
        assert_eq!(attr("data-frame-global-write").as_deref(), Some("1"));
        assert_eq!(attr("data-loads").as_deref(), Some("1"));
        assert_eq!(attr("data-reference-root").as_deref(), Some("HTML"));
    }

    #[test]
    fn dedicated_worker_async_fetch_resolves() {
        // A worker's async fetch() resolves: its completion is routed back into the worker context by
        // pump_workers (its own fetch channel), so the promise settles and the worker posts the body.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var w = new Worker('worker.js');
                w.onmessage = function (e) { document.body.setAttribute('data-reply', e.data); };
            "#
            .to_string(),
        );
        let request_fetcher: crate::RequestFetcher = Arc::new(|_m, u, _b, _h| {
            let body = if u.ends_with("worker.js") {
                "fetch('data.txt').then(function (r) { return r.text(); }).then(function (t) { postMessage('got:' + t); });".to_string()
            } else if u.ends_with("data.txt") {
                r#"{"ok":true,"status":200,"statusText":"OK","url":"x","contentType":"text/plain","body":"HELLO"}"#.to_string()
            } else {
                return None;
            };
            if u.ends_with("data.txt") {
                Some(body.into())
            } else {
                Some(format!(
                    r#"{{"ok":true,"status":200,"statusText":"OK","url":"{u}","contentType":"text/javascript","body":"{body}"}}"#
                ).into())
            }
        });
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            request_fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let reply = match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get("data-reply").cloned(),
            _ => None,
        };
        assert_eq!(reply.as_deref(), Some("got:HELLO"));
    }

    #[test]
    fn blob_views_slice_and_file_reader_use_snapshot_bytes() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
            const src=new Uint8Array([0,65,66,67,0]);
            const file=new File([src.subarray(1,4)],'letters.txt',{type:'text/plain'});
            src.fill(0);
            const copy=structuredClone(file.slice(-2));
            const reader=new FileReader();
            let count=0;
            reader.onload=()=>count++;
            reader.onloadend=()=>document.body.setAttribute('result',
              [file instanceof Blob, file.size,copy.size,reader.result,count].join('|'));
            reader.readAsDataURL(copy);
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None);
        assert_eq!(
            attr_of(&doc, body, "result").as_deref(),
            Some("true|3|2|data:text/plain;base64,QkM=|1")
        );
    }

    #[test]
    fn dedicated_worker_instantiates_wasm_without_changing_page_instances() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
                // (module (func (export "answer") (result i32) i32.const 42))
                const bytes = Uint8Array.of(
                    0,97,115,109,1,0,0,0, 1,5,1,96,0,1,127, 3,2,1,0,
                    7,10,1,6,97,110,115,119,101,114,0,0, 10,6,1,4,0,65,42,11
                );
                const page = new WebAssembly.Instance(new WebAssembly.Module(bytes));
                const src = `
                    const initial = typeof WebAssembly;
                    onmessage = async e => {
                        WebAssembly.workerOnly = true;
                        const {instance} = await WebAssembly.instantiate(Uint8Array.from(e.data));
                        postMessage([initial, instance.exports.answer(), typeof __wasm]);
                    };
                `;
                const worker = new Worker(URL.createObjectURL(new Blob([src], {type:'text/javascript'})));
                worker.onmessage = e => document.body.setAttribute('data-reply',
                    [...e.data, page.exports.answer(), typeof WebAssembly.workerOnly].join());
                worker.postMessage(Array.from(bytes));
            "#.into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None);
        assert_eq!(
            attr_of(&doc, body, "data-reply").as_deref(),
            Some("object,42,undefined,42,undefined")
        );
    }

    #[test]
    fn worker_wasm_imports_share_live_memory_with_existing_views() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
                const src = `
                    // Store 7 at address zero, call f, then read that address.
                    const bytes = Uint8Array.of(
                        0,97,115,109,1,0,0,0,1,8,2,96,0,0,96,0,1,127,
                        2,9,1,3,101,110,118,1,102,0,0,3,2,1,1,5,3,1,0,1,
                        7,9,2,1,109,2,0,1,103,0,1,10,18,1,16,0,65,0,65,
                        7,58,0,0,16,0,65,0,45,0,0,11
                    );
                    let seen;
                    const {m,g} = new WebAssembly.Instance(new WebAssembly.Module(bytes), {
                        env: {f() {seen = view[0]; view[0] = 9;}}
                    }).exports;
                    const view = new Uint8Array(m.buffer);
                    const result = g();
                    postMessage([seen,result,view[0]].join(','));
                `;
                const worker = new Worker(URL.createObjectURL(new Blob([src], {type:'text/javascript'})));
                worker.onmessage = e => document.body.setAttribute('data-reply', e.data);
            "#.into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None);
        assert_eq!(attr_of(&doc, body, "data-reply").as_deref(), Some("7,9,9"));
    }

    #[test]
    fn worker_initializes_exported_wasm_externrefs() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
                const src = `
                    // (module (table (export "t") 1 5 externref))
                    const bytes = Uint8Array.of(0,97,115,109,1,0,0,0,
                        4,5,1,111,1,1,5, 7,5,1,1,116,1,0);
                    const {t} = new WebAssembly.Instance(new WebAssembly.Module(bytes)).exports;
                    const offset = t.grow(4);
                    const values = [undefined, null, true, false];
                    values.forEach((value, i) => t.set(offset + i, value));
                    postMessage(offset === 1 && values.every((value, i) => t.get(offset + i) === value));
                `;
                const worker = new Worker(URL.createObjectURL(new Blob([src], {type:'text/javascript'})));
                worker.onmessage = e => document.body.setAttribute('data-reply', String(e.data));
            "#.into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None);
        assert_eq!(attr_of(&doc, body, "data-reply").as_deref(), Some("true"));
    }

    #[test]
    fn worker_wasm_import_can_reenter_a_branching_table_function() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
                const src = `
                    // Import f(i32) and export it alongside g(i32). The table entry g
                    // selects 7 or 9 with if/else, then branches out of its block.
                    const bytes = Uint8Array.of(
                        0,97,115,109,1,0,0,0, 1,6,1,96,1,127,1,127,
                        2,9,1,3,101,110,118,1,102,0,0, 3,2,1,0,
                        7,9,2,1,102,0,0,1,103,0,1,
                        10,24,1,22,0,2,64,32,0,4,127,65,7,5,65,9,11,33,0,12,0,0,11,32,0,11
                    );
                    const table = new WebAssembly.Table({element:'anyfunc', initial:1});
                    const {f,g} = new WebAssembly.Instance(new WebAssembly.Module(bytes), {
                        env: {f: x => table.get(0)(x)}
                    }).exports;
                    table.set(0,g);
                    postMessage([f(1), f(0)].join(','));
                `;
                const worker = new Worker(URL.createObjectURL(new Blob([src], {type:'text/javascript'})));
                worker.onmessage = e => document.body.setAttribute('data-reply', e.data);
            "#.into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None);
        assert_eq!(attr_of(&doc, body, "data-reply").as_deref(), Some("7,9"));
    }

    #[test]
    fn nested_worker_messages_use_the_creating_realm() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
                function url(code) {
                    return URL.createObjectURL(new Blob([code], {type:'text/javascript'}));
                }
                const inner = url("onmessage = e => postMessage('inner:' + e.data)");
                const outer = new Worker(url(`
                    const child = new Worker(${JSON.stringify(inner)});
                    child.onmessage = e => postMessage('reply:' + e.data);
                    onmessage = e => child.postMessage('outer:' + e.data);
                `));
                outer.onmessage = e => document.body.setAttribute('data-reply', e.data);
                outer.postMessage('ping');
            "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None);
        assert_eq!(
            attr_of(&doc, body, "data-reply").as_deref(),
            Some("reply:inner:outer:ping")
        );
    }

    #[test]
    fn blob_worker_fetch_uses_creator_origin_for_cors() {
        let (doc, body) = doc_with_body("");
        let entry = "https://example.test/app.js".to_string();
        let script = r#"
            const src = `fetch('https://cdn.test/module.wasm')
                .then(r => r.arrayBuffer())
                .then(b => postMessage(b.byteLength), () => postMessage('failed'))`;
            const worker = new Worker(URL.createObjectURL(new Blob([src])));
            worker.onmessage = e => document.body.setAttribute('data-bytes', e.data);
        "#;
        let fetcher: crate::RequestFetcher = Arc::new(|_, url, _, headers| {
            let headers: serde_json::Value = serde_json::from_str(headers).ok()?;
            if url != "https://cdn.test/module.wasm" || headers["Origin"] != "https://example.test"
            {
                return None;
            }
            Some(r#"{"status":200,"headers":[["Access-Control-Allow-Origin","https://example.test"]],"bodyBase64":"AGFzbQ=="}"#.into())
        });
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry.clone()],
            std::collections::HashMap::from([(entry, script.to_string())]),
            "https://example.test/",
            no_fetch(),
            fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert_eq!(attr_of(&snapshot, body, "data-bytes").as_deref(), Some("4"));
    }

    #[test]
    fn starting_a_worker_preserves_pending_page_microtasks() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
                const page = document.body;
                let phase = 'creating';
                (async () => {
                    await 0;
                    page.setAttribute('data-page', phase + ':' + typeof document);
                })();
                const src = "onmessage = e => postMessage(e.data + ':' + typeof document)";
                const url = URL.createObjectURL(new Blob([src]));
                const worker = new Worker(url);
                URL.revokeObjectURL(url);
                worker.onmessage = e => page.setAttribute('data-worker', e.data);
                worker.postMessage('started');
                phase = 'ready';
            "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None);
        assert_eq!(
            attr_of(&doc, body, "data-page").as_deref(),
            Some("ready:object")
        );
        assert_eq!(
            attr_of(&doc, body, "data-worker").as_deref(),
            Some("started:undefined")
        );
    }

    #[test]
    fn worker_object_urls_preserve_origin_until_revoked() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
            const code = 'postMessage([origin, location.origin, location.protocol].join("|"))';
            const blob = new Blob([code], {type:'text/javascript;charset=utf-8'});
            const url = URL.createObjectURL(blob);
            const live = new Worker(url);
            live.onmessage = e => document.body.setAttribute('data-worker', e.data);
            URL.revokeObjectURL(url);
            const dead = new Worker(url);
            dead.onerror = () => document.body.setAttribute('data-revoked', 'yes');
            const opaque = new Worker('data:text/javascript,' + encodeURIComponent(code));
            opaque.onmessage = e => document.body.setAttribute('data-opaque', e.data);
        "#
            .into()],
            "https://example.test:8443/path",
        );
        assert_eq!(out[0].error, None);
        assert_eq!(
            attr_of(&doc, body, "data-worker").as_deref(),
            Some("https://example.test:8443|https://example.test:8443|blob:")
        );
        assert_eq!(attr_of(&doc, body, "data-revoked").as_deref(), Some("yes"));
        assert_eq!(
            attr_of(&doc, body, "data-opaque").as_deref(),
            Some("null|null|data:")
        );
    }

    #[test]
    fn worker_schedulers_do_not_select_document_mutation_observers() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
                const src = `
                    function schedule(callback) {
                        if (typeof MutationObserver !== "function") {
                            Promise.resolve().then(callback);
                            return;
                        }
                        const node = document.createTextNode("before");
                        new MutationObserver(callback).observe(node, {characterData: true});
                        node.data = "after";
                    }
                    schedule(() => postMessage([typeof document, typeof MutationRecord]));
                `;
                const worker = new Worker(URL.createObjectURL(new Blob([src])));
                worker.onmessage = e => document.body.setAttribute("data-reply",
                    [typeof MutationObserver, typeof MutationRecord, ...e.data].join());
            "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None, "{out:?}");
        assert_eq!(
            attr_of(&doc, body, "data-reply").as_deref(),
            Some("function,function,undefined,undefined")
        );
    }

    #[test]
    fn module_worker_uses_its_own_url_and_rejects_import_scripts() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
            const url = URL.createObjectURL(new Blob([`
                export const here = import.meta.url;
                try { importScripts(); } catch (e) {
                    postMessage([here === location.href, typeof document, e.name].join('|'));
                }
            `], {type:'text/javascript'}));
            const w = new Worker(url, {type:'module'});
            w.onmessage = e => document.body.setAttribute('reply', e.data);
            URL.revokeObjectURL(url);
            try { new Worker(url, {type:'bad'}); }
            catch(e) { document.body.setAttribute('invalid', e.name); }
        "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None);
        assert_eq!(attr_of(&doc, body, "invalid").as_deref(), Some("TypeError"));
        assert_eq!(
            attr_of(&doc, body, "reply").as_deref(),
            Some("true|undefined|TypeError")
        );
    }

    #[test]
    fn module_worker_fetches_same_origin_entry_and_reports_failures() {
        let (doc, body) = doc_with_body("");
        let request: crate::RequestFetcher = Arc::new(|method, url, _, headers| {
            assert_eq!(method, "GET");
            assert!(url.starts_with("https://x/workers/"));
            assert!(headers.contains("X-Lucid-No-Redirect"));
            Some(crate::FetchResponse::Http {
                status: 200,
                status_text: "OK".into(),
                url: url.into(),
                content_type: if url.ends_with("bad.js") {
                    "text/html"
                } else {
                    "text/javascript; charset=utf-8"
                }
                .into(),
                headers: vec![],
                body: b"postMessage(new URL('./beam.wasm', import.meta.url).href)".to_vec(),
            })
        });
        let (_, doc, out) = Session::new(doc, vec![r#"
            for (const [name,url] of [['ok','workers/main.js'],['bad','workers/bad.js'],['foreign','https://other.test/x.js']]) {
                const w = new Worker(url, {type:'module'});
                w.onmessage = e => document.body.setAttribute(name,e.data);
                w.onerror = e => document.body.setAttribute(name,e.type);
            }
        "#.into()],vec![],std::collections::HashMap::new(),"https://x/",no_fetch(),request,no_ws(),noop_cookie_get(),noop_cookie_set(),None);
        assert!(out.iter().all(|o| o.error.is_none()), "{out:?}");
        assert_eq!(
            attr_of(&doc, body, "ok").as_deref(),
            Some("https://x/workers/beam.wasm")
        );
        for name in ["bad", "foreign"] {
            assert_eq!(attr_of(&doc, body, name).as_deref(), Some("error"));
        }
    }

    #[test]
    fn dedicated_worker_from_blob_object_url() {
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var src = "postMessage([typeof performance.timeOrigin, typeof document, typeof window, 'webkitURL' in self, btoa('A')].join('|'));";
                var w = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })));
                w.onmessage = function (e) { document.body.setAttribute('data-reply', e.data); };
            "#
            .to_string(),
        );
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let reply = match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get("data-reply").cloned(),
            _ => None,
        };
        assert_eq!(
            reply.as_deref(),
            Some("number|undefined|undefined|false|QQ==")
        );
    }

    #[test]
    fn cross_origin_isolated_reflects_engine_flag() {
        // The engine sets the COOP+COEP isolation flag from the main document's response; the JS env
        // reflects it as self.crossOriginIsolated (and a worker inherits the page's value).
        set_cross_origin_isolated(true);
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var w = new Worker('worker.js');
                w.onmessage = function (e) { document.body.setAttribute('data-worker', e.data); };
                document.body.setAttribute('data-page', String(self.crossOriginIsolated));
            "#
            .to_string(),
        );
        let request_fetcher: crate::RequestFetcher = Arc::new(|_m, u, _b, _h| {
            let body = if u.ends_with("worker.js") {
                "postMessage('w:' + self.crossOriginIsolated)"
            } else {
                ""
            };
            Some(format!(
                r#"{{"ok":true,"status":200,"statusText":"OK","url":"{u}","contentType":"text/javascript","body":"{body}"}}"#
            ).into())
        });
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            request_fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        set_cross_origin_isolated(false); // reset the process-global flag for other tests
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = |name: &str| match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get(name).cloned(),
            _ => None,
        };
        assert_eq!(attr("data-page").as_deref(), Some("true"));
        assert_eq!(attr("data-worker").as_deref(), Some("w:true"));
    }

    #[test]
    fn performance_timeorigin_now_and_crossoriginisolated() {
        // timeOrigin + now() should track wall time even if session startup takes seconds.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var b = document.body;
                var before = Date.now();
                var elapsed = performance.now();
                var epoch = performance.timeOrigin + elapsed;
                var after = Date.now();
                // The first read can fall in the same 100 microsecond bucket as the origin.
                b.setAttribute('data-now-nonnegative', String(Number.isFinite(elapsed) && elapsed >= 0));
                b.setAttribute('data-origin-close', String(epoch > before - 1000 && epoch < after + 1000));
                b.setAttribute('data-tojson', String(performance.toJSON().timeOrigin === performance.timeOrigin));
                b.setAttribute('data-coi', typeof self.crossOriginIsolated);
                var n1 = performance.now(), n2 = performance.now();
                b.setAttribute('data-monotonic', String((n2 - n1) >= 0));
                var dateNow = Date.now;
                Date.now = function () { return 0; };
                var start = performance.now(), fractional = false;
                for (var i = 0; i < 1000; i++) {
                    var sample = performance.now();
                    fractional = fractional || sample % 1 !== 0;
                }
                b.setAttribute('data-real-clock', String(sample > start && fractional));
                Date.now = dateNow;
            "#
            .to_string(),
        );
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let attr = |name: &str| match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get(name).cloned(),
            _ => None,
        };
        assert_eq!(
            attr("data-now-nonnegative").as_deref(),
            Some("true"),
            "now() should be finite and nonnegative"
        );
        assert_eq!(
            attr("data-origin-close").as_deref(),
            Some("true"),
            "timeOrigin + now() should track Date.now()"
        );
        assert_eq!(
            attr("data-tojson").as_deref(),
            Some("true"),
            "toJSON().timeOrigin matches"
        );
        assert_eq!(
            attr("data-coi").as_deref(),
            Some("boolean"),
            "crossOriginIsolated is boolean"
        );
        assert_eq!(
            attr("data-monotonic").as_deref(),
            Some("true"),
            "now() monotonic"
        );
        assert_eq!(attr("data-real-clock").as_deref(), Some("true"));
    }

    #[test]
    fn native_canvas_snapshots_styles_and_crops_transparent_pixels() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const c=new OffscreenCanvas(4,4), p=c.getContext('2d');
            const grad=p.createLinearGradient(0,0,2,2);
            grad.addColorStop(0,'red');grad.addColorStop(1,'blue');
            p.fillStyle=grad;p.save();p.translate(1,1);
            p.fillStyle='#ff0000';p.fillRect(0,0,2,2);p.restore();
            const log=[p.fillStyle===grad,p.getTransform().e,p.getImageData(-1,1,3,1).data.join(',')];
            p.fillRect(0,0,2,2);grad.addColorStop(.5,'green');
            log.push(p.__list[1].stops.length);
            p.setLineDash([2,3,4]);p.save();p.setLineDash([]);p.restore();
            log.push(p.getLineDash().join(','));c.width=4;log.push(p.__list.length);
            log.join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("true|0|0,0,0,0,0,0,0,0,255,0,0,255|2|2,3,4,2,3,4|0"),
            "{out:?}"
        );
    }

    #[test]
    fn offscreen_canvas_2d_reads_back_drawn_pixels() {
        // An OffscreenCanvas 2D context records a display list; getImageData rasterizes it
        // synchronously via the paint-crate rasterizer, so a filled
        // rect reads back as the fill color — no engine compositing pass needed.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var oc = new OffscreenCanvas(10, 10);
                var ctx = oc.getContext('2d');
                ctx.fillStyle = '#ff0000';
                ctx.fillRect(0, 0, 10, 10);
                var d = ctx.getImageData(2, 2, 1, 1).data;
                document.body.setAttribute('data-px', d[0] + ',' + d[1] + ',' + d[2] + ',' + d[3]);
            "#
            .to_string(),
        );
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let px = match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get("data-px").cloned(),
            _ => None,
        };
        assert_eq!(px.as_deref(), Some("255,0,0,255"));
    }

    #[test]
    fn service_worker_intercepts_controlled_fetch() {
        // After the worker activates and clients.claim()s the page, a fetch() from the page is
        // dispatched to the worker's `fetch` handler, which respondWith()s a synthetic Response.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                navigator.serviceWorker.addEventListener('controllerchange', function () {
                  fetch('https://x/magic').then(function (r) { return r.text(); })
                    .then(function (t) { document.body.setAttribute('data-fetch', t); });
                });
                navigator.serviceWorker.register('sw.js', { scope: '/' });
            "#
            .to_string(),
        );
        let worker_body = "self.addEventListener('install', function (e) { self.skipWaiting(); });\\nself.addEventListener('activate', function (e) { e.waitUntil(self.clients.claim()); });\\nself.addEventListener('fetch', function (e) { if (e.request.url.indexOf('magic') >= 0) { e.respondWith(new Response('intercepted')); } });";
        let request_fetcher: crate::RequestFetcher = Arc::new(move |_m, u, _b, _h| {
            // Serve the worker script as JS; anything else (shouldn't be hit) as a marker.
            let body = if u.ends_with("sw.js") {
                worker_body
            } else {
                "NETWORK"
            };
            Some(format!(
                r#"{{"ok":true,"status":200,"statusText":"OK","url":"{u}","contentType":"text/javascript","body":"{body}"}}"#
            ).into())
        });
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            request_fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let got = match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get("data-fetch").cloned(),
            _ => None,
        };
        assert_eq!(got.as_deref(), Some("intercepted"));
    }

    #[test]
    fn async_fetches_run_concurrently() {
        // All five host requests must enter before any completes. Measure overlap directly:
        // engine bootstrap and machine load must not affect a network-concurrency assertion.
        let (doc, body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var urls = ['a','b','c','d','e'].map(function(s){ return 'https://x/' + s; });
                Promise.all(urls.map(function(u){ return fetch(u).then(function(r){ return r.text(); }); }))
                  .then(function(texts){ document.body.setAttribute('data-all', texts.join(',')); });
            "#
            .to_string(),
        );
        let arrivals = Arc::new((std::sync::Mutex::new(0usize), std::sync::Condvar::new()));
        let overlapped = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let arrivals_host = arrivals.clone();
        let overlapped_host = overlapped.clone();
        let request_fetcher: crate::RequestFetcher = Arc::new(move |_m, u, _b, _h| {
            let (lock, ready) = &*arrivals_host;
            let mut count = lock.lock().unwrap();
            *count += 1;
            ready.notify_all();
            let (count, _) = ready
                .wait_timeout_while(count, std::time::Duration::from_secs(2), |n| *n < 5)
                .unwrap();
            if *count < 5 {
                overlapped_host.store(false, Ordering::Relaxed);
            }
            drop(count);
            // Echo the last path segment back as the body so we can verify all five resolved.
            let seg = u.rsplit('/').next().unwrap_or("");
            Some(format!(
                r#"{{"ok":true,"status":200,"statusText":"OK","url":"{u}","contentType":"text/plain","body":"{seg}"}}"#
            ).into())
        });
        let (_session, snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            request_fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        let got = match &snapshot.get(body).data {
            dom::NodeData::Element(e) => e.attrs.get("data-all").cloned(),
            _ => None,
        };
        assert_eq!(
            got.as_deref(),
            Some("a,b,c,d,e"),
            "all five fetches should resolve"
        );
        assert!(
            overlapped.load(Ordering::Relaxed),
            "all five host fetches must overlap"
        );
    }

    #[test]
    fn async_fetch_rejects_when_host_returns_none() {
        // A None envelope from the (async) request fetcher rejects the promise with a TypeError, and
        // the page's .catch runs during the drain.
        let (doc, _body) = doc_with_body("");
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"fetch('https://x/nope').catch(function(e){ console.log('caught:' + e.name + ':' + e.message); });"#
                .to_string(),
        );
        let request_fetcher: crate::RequestFetcher = Arc::new(|_m, _u, _b, _h| {
            std::thread::sleep(std::time::Duration::from_millis(30));
            None
        });
        let (_session, _snapshot, out) = Session::new(
            doc,
            vec![],
            vec![entry],
            modules,
            "https://x/",
            no_fetch(),
            request_fetcher,
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        let console = all_console(&out);
        assert!(
            console
                .iter()
                .any(|l| l == "caught:TypeError:Failed to fetch"),
            "console was {console:?}"
        );
    }

    #[test]
    fn formdata_api_append_get_getall_has_delete_entries() {
        // Exercise the core FormData methods purely in JS.
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var fd = new FormData();
                fd.append("a", "1");
                fd.append("a", "2");
                fd.append("b", "3");
                console.log("get:" + fd.get("a"));
                console.log("getAll:" + fd.getAll("a").join(","));
                console.log("has:" + fd.has("a") + "," + fd.has("z"));
                fd.set("a", "9");
                console.log("set:" + fd.getAll("a").join(","));
                fd.delete("b");
                console.log("del:" + fd.has("b"));
                var ents = [];
                for (var e of fd.entries()) { ents.push(e[0] + "=" + e[1]); }
                console.log("entries:" + ents.join("&"));
                var it = [];
                for (var p of fd) { it.push(p[0] + "=" + p[1]); }
                console.log("iter:" + it.join("&"));
            "#
            .to_string(),
        );
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            no_fetch(),
            no_request(),
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(console.contains(&"get:1".to_string()), "{console:?}");
        assert!(console.contains(&"getAll:1,2".to_string()), "{console:?}");
        assert!(
            console.contains(&"has:true,false".to_string()),
            "{console:?}"
        );
        assert!(console.contains(&"set:9".to_string()), "{console:?}");
        assert!(console.contains(&"del:false".to_string()), "{console:?}");
        // After set("a","9") (collapses a to one entry at end) and delete("b"), only a=9 remains.
        assert!(console.contains(&"entries:a=9".to_string()), "{console:?}");
        assert!(console.contains(&"iter:a=9".to_string()), "{console:?}");
    }

    #[test]
    fn formdata_from_form_collects_named_controls() {
        // Constructing FormData from a <form> collects its successful named controls.
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                document.body.innerHTML =
                  '<form id="f">' +
                    '<input name="user" value="luna">' +
                    '<input name="pass" type="password" value="secret">' +
                    '<input name="agree" type="checkbox" value="yes">' +
                    '<input name="news" type="checkbox" value="on1" checked>' +
                    '<input name="ignored" type="submit" value="go">' +
                    '<textarea name="bio">hi there</textarea>' +
                  '</form>';
                var f = document.getElementById("f");
                var fd = new FormData(f);
                console.log("user:" + fd.get("user"));
                console.log("pass:" + fd.get("pass"));
                console.log("agree:" + fd.has("agree"));
                console.log("news:" + fd.get("news"));
                console.log("submit:" + fd.has("ignored"));
                console.log("bio:" + fd.get("bio"));
            "#
            .to_string(),
        );
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            no_fetch(),
            no_request(),
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(console.contains(&"user:luna".to_string()), "{console:?}");
        assert!(console.contains(&"pass:secret".to_string()), "{console:?}");
        assert!(console.contains(&"agree:false".to_string()), "{console:?}");
        assert!(console.contains(&"news:on1".to_string()), "{console:?}");
        assert!(console.contains(&"submit:false".to_string()), "{console:?}");
        assert!(console.contains(&"bio:hi there".to_string()), "{console:?}");
    }

    #[test]
    fn request_copies_and_fetch_ignore_shadowed_request_properties() {
        let (doc, _) = doc_with_body("");
        let (_,out)=run_with_dom(doc,vec![r#"
            const sent = [];
            hostTestBridge.__startFetch = function(method, url, body, headers) {
                sent.push([method, url, body, JSON.parse(headers)["x-test"]].join("|"));
                return sent.length;
            };
            const r = new Request("/real",{method:"POST",body:"original"});
            r.headers.set("X-Test","live");
            let reads = 0;
            for (const key of ["url","method","body","mode","credentials","headers","signal","cache","redirect","referrer"]) {
                Object.defineProperty(r,key,{get(){reads++;throw new Error(key);}});
            }
            const copy = new Request(r);
            const clone = r.clone();
            fetch(r);
            fetch(r,{method:"PUT",body:"changed"});
            [reads,copy.url,clone.body,clone.headers.get("x-test"),...sent].join("|")
        "#.into()],"https://example.com/");
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(),Some("0|https://example.com/real|original|live|POST|https://example.com/real|original|live|PUT|https://example.com/real|changed|live"));
    }

    #[test]
    fn fetch_inherits_request_options_before_applying_overrides() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const sent = [];
            hostTestBridge.__startFetch = function(method, url, body, headers) {
                sent.push([method, body, JSON.parse(headers)["x-test"]].join(":"));
                return sent.length;
            };
            const controller = new AbortController();
            const req = new Request("/submit", {
                method: "POST", body: "first", headers: {"X-Test": "old"}, signal: controller.signal
            });
            fetch(req.clone());
            fetch(req.clone(), {method: "PUT", body: "second", headers: {"X-Test": "new"}});
            controller.abort();
            fetch(req).catch(() => {});
            sent.join("|")
            "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("POST:first:old|PUT:second:new")
        );
    }

    #[test]
    fn byte_length_strategy_measures_chunks_with_a_shared_size_function() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                const strategy = new ByteLengthQueuingStrategy({highWaterMark: "8"});
                const other = new ByteLengthQueuingStrategy({highWaterMark: -1});
                const size = strategy.size;
                [strategy.highWaterMark === 8, other.highWaterMark, size === other.size,
                 size(new Uint16Array(3)), size({byteLength: "raw"}), size({}) === undefined,
                 Object.prototype.toString.call(strategy)].join("|")
            "#
            .into()],
            "https://railway.com/new",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|-1|true|6|raw|true|[object ByteLengthQueuingStrategy]")
        );
    }

    #[test]
    fn byte_length_strategy_requires_initialization_and_branded_getters() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                const Strategy = ByteLengthQueuingStrategy;
                let reads = 0;
                const strategy = new Strategy({get highWaterMark() { reads++; return Infinity; }});
                const fake = Object.create(Strategy.prototype);
                const invalid = [
                    () => Strategy({highWaterMark: 1}), () => new Strategy(),
                    () => new Strategy({}), () => new Strategy({highWaterMark: undefined}),
                    () => new Strategy(null), () => new Strategy(1),
                    () => fake.highWaterMark, () => fake.size, () => strategy.size(null)
                ];
                const rejected = invalid.every(call => {
                    try { call(); return false; } catch (e) { return e instanceof TypeError; }
                });
                [rejected, strategy.highWaterMark, reads, Reflect.set(strategy, "highWaterMark", 5)].join("|")
            "#.into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true|Infinity|1|false"));
    }

    #[test]
    fn native_streams_pipe_transform_and_decode_split_utf8() {
        let (doc, body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
            const chunks=[];
            const source=new ReadableStream({start(c){
                c.enqueue(new Uint8Array([0x61,0xe2]));
                c.enqueue(new Uint8Array([0x82,0xac]));
                c.close();
            }});
            source.pipeThrough(new TextDecoderStream())
              .pipeThrough(new TransformStream({transform(s,c){c.enqueue(s.toUpperCase())}}))
              .pipeTo(new WritableStream({write(s){chunks.push(s)}}))
              .then(()=>document.body.setAttribute('data-text',chunks.join('')));
        "#
            .into()],
            "https://x/",
        );
        assert_eq!(out[0].error, None);
        assert_eq!(attr_of(&doc, body, "data-text").as_deref(), Some("A€"));
    }

    #[test]
    fn reopening_xhr_ignores_the_previous_completion() {
        let out = env_eval(
            "https://x/",
            r#"
            let calls=0;hostTestBridge.__startFetch =()=>++calls;
            const x=new XMLHttpRequest();let loads=[];
            x.onload=()=>loads.push(x.responseText);
            x.open('GET','/one');x.send();x.open('GET','/two');x.send();
            hostTestBridge.__resolveFetch(1,JSON.stringify({body:'old'}));
            hostTestBridge.__resolveFetch(2,JSON.stringify({body:'new'}));
            [x.status,loads.join()].join('|')
        "#,
        );
        assert_eq!(out.value.as_deref(), Some("200|new"));
    }

    #[test]
    fn fetch_stream_uploads_bytes_only_after_successful_reads() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let capture = Arc::clone(&seen);
        let fetcher: RequestFetcher = Arc::new(move |method, url, bytes, _| {
            capture
                .lock()
                .unwrap()
                .push((method.to_string(), url.to_string(), bytes.to_vec()));
            Some(r#"{"ok":true,"status":200,"url":"https://x/echo","body":"ok"}"#.into())
        });
        let entry = "https://x/app.js".to_string();
        let source = r#"
            const data = new Uint8Array([1,0,255,2]);
            const body = new ReadableStream({
                start(c) { c.enqueue(data.subarray(1,3)); },
                pull(c) { return Promise.resolve().then(() => {
                    data.fill(9); c.enqueue(new Uint8Array([128,65])); c.close();
                }); }
            });
            const req = new Request('/echo', {method:'POST',body,duplex:'half'});
            fetch(req).then(r=>r.text()).then(t=>console.log(t));
            fetch(req).catch(e=>console.log('reuse:'+e.name));
            function send(source) {
                return fetch('/fail',{method:'POST',duplex:'half',body:new ReadableStream(source)});
            }
            send({start(c){ c.enqueue(new Uint8Array([42])); },pull(c){ c.error('broken'); }})
                .catch(e=>console.log('error:'+e));
            send({start(c){ c.enqueue('wrong'); c.close(); }})
                .catch(e=>console.log('chunk:'+e.name));
            const abort = new AbortController();
            fetch('/abort',{method:'POST',body:new ReadableStream({cancel(){console.log('cancelled');}}),signal:abort.signal,duplex:'half'})
                .catch(e=>console.log('aborted'));
            abort.abort();
        "#;
        let (doc, _) = doc_with_body("");
        let (_, out) = run_modules(
            doc,
            "https://x/",
            vec![entry.clone()],
            std::collections::HashMap::from([(entry, source.to_string())]),
            no_fetch(),
            fetcher,
            noop_cookie_get(),
            noop_cookie_set(),
        );
        assert!(out.iter().all(|o| o.error.is_none()), "{out:?}");
        let console = all_console(&out);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![(
                "POST".into(),
                "https://x/echo".into(),
                vec![0, 255, 128, 65]
            )]
        );
        for expected in [
            "ok",
            "reuse:TypeError",
            "error:broken",
            "chunk:TypeError",
            "aborted",
            "cancelled",
        ] {
            assert!(console.iter().any(|line| line == expected), "{console:?}");
        }
    }

    #[test]
    fn fetch_snapshots_binary_bodies_with_view_offsets() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let capture = Arc::clone(&seen);
        let fetcher: RequestFetcher = Arc::new(move |_, _, bytes, _| {
            capture.lock().unwrap().push(bytes.to_vec());
            Some(r#"{"ok":true,"status":200,"url":"https://x/","body":""}"#.into())
        });
        let entry = "https://x/app.js".to_string();
        let source = r#"
            const data = new Uint8Array([8, 0, 255, 128, 9]);
            for (const body of [data.buffer, data.subarray(1,4), new DataView(data.buffer,2,2), 'é']) {
                fetch(new Request('https://x/', {method:'POST',body}));
            }
            data.fill(1);
        "#;
        let (doc, _) = doc_with_body("");
        let (_, out) = run_modules(
            doc,
            "https://x/",
            vec![entry.clone()],
            std::collections::HashMap::from([(entry, source.to_string())]),
            no_fetch(),
            fetcher,
            noop_cookie_get(),
            noop_cookie_set(),
        );
        assert!(out.iter().all(|o| o.error.is_none()), "{out:?}");
        let mut bodies = seen.lock().unwrap();
        bodies.sort();
        assert_eq!(
            *bodies,
            [
                vec![0, 255, 128],
                vec![8, 0, 255, 128, 9],
                vec![195, 169],
                vec![255, 128]
            ]
        );
    }

    #[test]
    fn fetch_post_forwards_method_and_body() {
        // A custom request_fetcher records the method + body and returns a canned envelope; the
        // Response's text()/status must reach the page (proving the round trip + Promise drain).
        use std::sync::{Arc, Mutex};
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                fetch("submit", { method: "post", body: "hello=world",
                    headers: { "X-Test": "1" } })
                  .then(r => r.text().then(t => console.log("resp:" + r.status + ":" + t)));
            "#
            .to_string(),
        );
        let seen: Arc<Mutex<(String, String, String)>> =
            Arc::new(Mutex::new((String::new(), String::new(), String::new())));
        let seen2 = Arc::clone(&seen);
        let request_fetcher: crate::RequestFetcher = Arc::new(move |method, url, body, headers| {
            *seen2.lock().unwrap() = (
                method.to_string(),
                std::str::from_utf8(body).unwrap().to_owned(),
                headers.to_string(),
            );
            assert_eq!(url, "https://x/submit");
            Some(
                    r#"{"ok":true,"status":201,"statusText":"Created","url":"https://x/submit","contentType":"text/plain","body":"done"}"#
                        .to_string().into(),
                )
        });
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            no_fetch(),
            request_fetcher,
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(
            console.contains(&"resp:201:done".to_string()),
            "{console:?}"
        );
        let (method, body, headers) = seen.lock().unwrap().clone();
        assert_eq!(method, "POST", "method uppercased + forwarded");
        assert_eq!(body, "hello=world", "body forwarded");
        assert!(headers.contains("X-Test"), "headers forwarded: {headers}");
    }

    #[test]
    fn fetch_with_formdata_body_sends_urlencoded() {
        // fetch(url, { body: formData }) serializes the FormData as urlencoded and sets the
        // Content-Type, which the request_fetcher observes.
        use std::sync::{Arc, Mutex};
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
                var fd = new FormData();
                fd.append("name", "ada lovelace");
                fd.append("role", "math");
                fetch("u", { method: "POST", body: fd })
                  .then(r => r.text().then(t => console.log("ok:" + t)));
            "#
            .to_string(),
        );
        let seen: Arc<Mutex<(String, String)>> =
            Arc::new(Mutex::new((String::new(), String::new())));
        let seen2 = Arc::clone(&seen);
        let request_fetcher: crate::RequestFetcher = Arc::new(
            move |_method, _url, body, headers| {
                *seen2.lock().unwrap() = (
                    std::str::from_utf8(body).unwrap().to_owned(),
                    headers.to_string(),
                );
                Some(
                    r#"{"ok":true,"status":200,"statusText":"OK","url":"https://x/u","contentType":"text/plain","body":"ok"}"#
                        .to_string().into(),
                )
            },
        );
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            no_fetch(),
            request_fetcher,
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(console.contains(&"ok:ok".to_string()), "{console:?}");
        let (body, headers) = seen.lock().unwrap().clone();
        assert_eq!(
            body, "name=ada%20lovelace&role=math",
            "urlencoded body: {body}"
        );
        assert!(
            headers.to_lowercase().contains("x-www-form-urlencoded"),
            "content-type set: {headers}"
        );
    }

    #[test]
    fn shared_event_methods_and_attribute_maps_keep_node_state_separate() {
        let (_, out) = run_with_dom(
            html::parse("<body>"),
            vec![r#"
                const a = document.createElement("canvas"), b = document.createElement("canvas");
                const log = [];
                a.addEventListener.call(b, "click", () => log.push("b"));
                a.onclick = () => log.push("a");
                b.click();
                a.click();
                a.setAttributeNS.call(b, "urn:test", "t:label", "label");
                [a.getContext === b.getContext, a.addEventListener === b.addEventListener,
                 b.onclick === null, log.join(""), a.attributes.length, b.attributes.length,
                 b.getAttributeNodeNS("urn:test","label") === b.attributes[0]].join(",")
            "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("true,true,true,ba,0,1,true"),
            "{:?}",
            out[0]
        );
    }

    #[test]
    fn shared_methods_use_the_receiver_and_live_tree() {
        let (_, out) = run_with_dom(
            html::parse("<body><div></div><div></div>"),
            vec![r#"
            const elements = document.getElementsByTagName("div");
            const a = elements[0], b = elements[1];
            a.append.call(b, "one", a);
            a.insertAdjacentText("afterend","two");
            const ok = [a.animate === b.animate, a.append === b.append && a.setAttribute === b.setAttribute,
                !Object.hasOwn(b,"append"), b.firstElementChild === a,
                a.nextSibling.data, a.previousSibling.data, b.childElementCount];
            b.ariaLabel = "second";
            a.ariaLabel = 42;
            ok.push(a.getAttribute("aria-label"), b.ariaLabel);
            a.ariaLabel = null;
            a.remove();
            ok.push(a.ariaLabel === null, a.parentNode === null, b.childElementCount,
                CSSMediaRule.prototype instanceof CSSGroupingRule, CSSRule.MEDIA_RULE);
            ok.join(",")
        "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("true,true,true,true,two,one,1,42,second,true,true,0,true,4"),
            "{:?}",
            out[0]
        );
    }

    #[test]
    fn native_dom_wrappers_preserve_identity_and_svg_descriptors() {
        let (_, out) = run_with_dom(
            html::parse("<body><div></div><div id='second'></div>"),
            vec![r#"
                const list = document.getElementsByTagName("div");
                const first = list[0], second = list[1];
                const rect = document.createElementNS("http://www.w3.org/2000/svg", "s:rect");
                const key = "SVG_LENGTHTYPE_PX";
                const constants = [SVGLength, SVGLength.prototype].every(obj => {
                    const d = Object.getOwnPropertyDescriptor(obj, key);
                    return d.value === 5 && d.enumerable && !d.configurable && !d.writable;
                });
                [first instanceof HTMLDivElement, second === document.getElementById("second"),
                 second.nodeName, second.constructor === HTMLDivElement,
                 document.createTextNode("x").nodeName, document.createComment("x").nodeType,
                 rect.tagName, rect.prefix, rect.localName, rect instanceof SVGRectElement,
                 rect.getBBox().width,
                 Object.getPrototypeOf(SVGRectElement) === SVGGeometryElement, constants].join(",")
            "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("true,true,DIV,true,#text,8,s:rect,s,rect,true,0,true,true"),
            "{:?}",
            out[0].error
        );
    }

    #[test]
    fn native_setup_preserves_svg_interfaces_and_body_load_handlers() {
        let doc =
            html::parse(r#"<title>before</title><body onload="document.title='loaded'"></body>"#);
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
            let ctor = SVGRectElement;
            let rejected = false;
            try { new ctor(); } catch (e) { rejected = e instanceof TypeError; }
            [ctor.name, ctor.prototype.constructor === ctor, rejected].join(',')
        "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].value.as_deref(), Some("SVGRectElement,true,true"));
        let title = find_by_tag(&doc, doc.root(), "title").unwrap();
        assert_eq!(text_content(&doc, title), "loaded");
    }

    #[test]
    fn svg_baseval_stub_does_not_throw() {
        // Reading SVG geometry props (width/height/viewBox .baseVal) must not throw.
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"var svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
               console.log("dims:" + svg.width.baseVal.value + "," + svg.height.baseVal.value
                 + "," + svg.viewBox.baseVal.width);"#
                .to_string(),
        );

        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            no_fetch(),
            no_request(),
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        // The geometry props are now real SVGAnimatedLength/SVGAnimatedRect reflections (not 0 stubs);
        // the invariant is that reading `.baseVal.value` resolves without throwing.
        assert!(
            console.iter().any(|l| l.starts_with("dims:")),
            "console was {console:?}"
        );
    }

    #[test]
    fn modules_see_document_global() {
        // A module can touch the shared DOM-wired `document`/`window`, like page scripts.
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"document.title = "from-module"; console.log("title:" + document.title);"#
                .to_string(),
        );

        let (doc, _) = doc_with_body("orig");
        let (doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            no_fetch(),
            no_request(),
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(
            console.iter().any(|l| l == "title:from-module"),
            "console was {console:?}"
        );
        // The mutation is visible in the returned document.
        let title = find_by_tag(&doc, doc.root(), "title").map(|n| text_content(&doc, n));
        assert_eq!(title.as_deref(), Some("from-module"));
    }

    #[test]
    fn sibling_dynamic_imports_start_before_waiting_for_sources() {
        let entry = "https://x/start.js".to_owned();
        let modules = ModuleSources::from(std::collections::HashMap::from([(
            entry.clone(), r#"
                const [a,b,c] = await Promise.all([import('./a.js'), import('./b.js'), import('./a.js')]);
                console.log(a.name+','+b.name+','+(a===c));
            "#.to_owned(),
        )]));
        assert_parallel_imports(entry, modules, "https://x/a.js,https://x/b.js,true");
    }

    #[test]
    fn completed_import_discovers_dependencies_while_an_earlier_import_waits() {
        let entry = "https://x/start.js".to_owned();
        let mut modules = ModuleSources::from(std::collections::HashMap::from([(
            entry.clone(),
            r#"
                const [a,later] = await Promise.all([import('./a.js'), import('./later.js')]);
                console.log(a.name+','+later.name);
            "#
            .to_owned(),
        )]));
        modules.static_dependencies = Some(|source| {
            if source.starts_with("export {name}") {
                vec!["./a.js".into(), "./b.js".into()]
            } else {
                vec![]
            }
        });
        assert_parallel_imports(entry, modules, "https://x/a.js,https://x/b.js");
    }

    #[test]
    fn runtime_module_starts_static_siblings_before_linking() {
        let entry = "https://x/start.js".to_owned();
        let mut modules = ModuleSources::from(std::collections::HashMap::from([(
            entry.clone(),
            r#"
                const {a,b,c} = await import('./dir/parent.js');
                console.log(a.name+','+b.name+','+(a===c));
            "#
            .to_owned(),
        )]));
        modules.static_dependencies = Some(|source| {
            if source.starts_with("import") {
                vec![
                    "./a.js".into(),
                    "./b.js".into(),
                    "./a.js".into(),
                    "https://other.test/c.js".into(),
                ]
            } else {
                vec![]
            }
        });
        assert_parallel_imports(entry, modules, "https://x/dir/a.js,https://x/dir/b.js,true");
    }

    fn assert_parallel_imports(entry: String, mut modules: ModuleSources, expected: &str) {
        use std::sync::{Arc, Condvar, Mutex};
        // Neither sibling can finish until the other starts.
        let gate = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
        let log = gate.clone();
        modules.preload = Some(Arc::new(move |url| {
            if url == "https://x/later.js" {
                return Some("export {name} from './b.js'; import './a.js';".into());
            }
            if url == "https://x/dir/parent.js" {
                return Some("import * as a from './a.js'; import * as b from './b.js'; export {a,b,a as c};".into());
            }
            let (calls, wake) = &*log;
            let mut guard = calls.lock().unwrap();
            guard.push(url.to_owned());
            wake.notify_all();
            let (calls, _) = wake
                .wait_timeout_while(guard, std::time::Duration::from_secs(3), |v| v.len() < 2)
                .unwrap();
            (calls.len() >= 2).then(|| format!("export const name='{url}';"))
        }));
        let (doc, _) = doc_with_body("");
        let (_, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            Box::new(|_| None),
            no_request(),
            noop_cookie_get(),
            noop_cookie_set(),
        );
        assert_eq!(all_console(&out), [expected], "{out:?}");
        assert_eq!(gate.0.lock().unwrap().len(), 2);
    }

    #[test]
    fn inserted_modulepreloads_share_dynamic_import_sources_without_running_them() {
        let entry = "https://x/start.js".to_owned();
        let mut modules = ModuleSources::from(std::collections::HashMap::from([(
            entry.clone(), r#"
                for (const href of ["./part.js", "/part.js", "https://other.test/x.js", "./retry.js"]) {
                    const link = document.createElement("link");
                    link.rel = "modulepreload";
                    link.href = href;
                    document.head.appendChild(link);
                }
                console.log("before:" + globalThis.loaded);
                const part = await import("./part.js");
                const retry = await import("./retry.js");
                console.log("ready:" + part.name + retry.name);
            "#.to_owned(),
        )]));
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = requests.clone();
        modules.preload = Some(std::sync::Arc::new(move |url| {
            log.lock().unwrap().push(url.to_owned());
            (url == "https://x/part.js")
                .then(|| "globalThis.loaded=true;export const name='Sign in';".to_owned())
        }));
        let (doc, _) = doc_with_body("");
        let (_, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            Box::new(|url| {
                (url == "https://x/retry.js").then(|| {
                    (
                        "export const name=' Book a demo';".to_owned(),
                        "text/javascript".to_owned(),
                    )
                })
            }),
            no_request(),
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let mut requested = requests.lock().unwrap().clone();
        requested.sort();
        assert_eq!(requested, ["https://x/part.js", "https://x/retry.js"]);
        assert_eq!(
            all_console(&out),
            ["before:undefined", "ready:Sign in Book a demo"],
            "{out:?}"
        );
    }

    #[test]
    fn dynamic_import_of_on_demand_fetched_module_resolves() {
        // Module A is in the pre-fetched map and dynamically imports B at runtime. B is provided
        // ONLY by the fetcher (not in `modules`), simulating browserscore's per-feature modules
        // computed at runtime. The dynamic import must resolve and B's export be observed.
        let entry = "https://x/a.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"const m = await import("https://x/b.js"); console.log("dyn:" + m.answer);"#
                .to_string(),
        );

        let fetcher: Box<dyn Fn(&str) -> Option<(String, String)> + Send> = Box::new(|u: &str| {
            if u == "https://x/b.js" {
                Some((
                    "export const answer = 99;".to_string(),
                    "text/javascript".to_string(),
                ))
            } else {
                None
            }
        });

        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            fetcher,
            no_request(),
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(
            console.iter().any(|l| l == "dyn:99"),
            "console was {console:?}"
        );
    }

    // --- DOM interface globals + element identity / expandos -----------------------------

    #[test]
    fn dom_interface_globals_are_constructors_with_prototypes() {
        let out = env_eval(
            "https://example.com/",
            "[typeof Node, typeof Element, typeof HTMLElement, typeof HTMLUnknownElement, \
              typeof SVGElement, typeof Text, typeof Comment, typeof DocumentFragment, \
              typeof HTMLDivElement, typeof CharacterData, typeof Event, typeof CustomEvent].join(',') \
             + '|' + (HTMLElement.prototype && Element.prototype && Node.prototype ? 'protos' : 'no') \
             + '|' + (Object.getPrototypeOf(HTMLDivElement.prototype) === HTMLElement.prototype) \
             + '|' + (Object.getPrototypeOf(HTMLElement.prototype) === Element.prototype) \
             + '|' + (Object.getPrototypeOf(Element.prototype) === Node.prototype)",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("function,function,function,function,function,function,function,function,function,function,function,function|protos|true|true|true")
        );
    }

    #[test]
    fn style_element_exposes_sheet_with_css_rules() {
        // Feature-detection libs (e.g. browserscore) read `styleEl.sheet.cssRules[0].cssText`.
        // cssText is serialized per the CSSOM "serialize a CSS rule" algorithm (declarations end
        // with a trailing `;`, single space inside the braces).
        let out = env_eval(
            "https://example.com/",
            "var s = document.createElement('style'); \
             document.documentElement.appendChild(s); \
             s.textContent = 'a { color: red }'; \
             [typeof s.sheet, s.sheet.cssRules.length, s.sheet.cssRules[0].cssText].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("object|1|a { color: red; }"));
    }

    #[test]
    fn cssom_priority_loop_keeps_indices_and_refreshes_rule_text() {
        let out = env_eval(
            "https://example.com/",
            r#"
            var el = document.createElement('style');
            document.head.appendChild(el);
            el.textContent = 'div { opacity: 1 !important } .panel div {height:100%; opacity:0.6; top:0px; position:fixed}';
            var r = el.sheet.cssRules[1], s = r.style;
            var before = r.cssText;
            for (let i=0; i<s.length; i++) {
                let key = s.item(i);
                s.setProperty(key, s.getPropertyValue(key), 'important');
            }
            [s.item(1), s.getPropertyPriority('opacity'), r.cssText.includes('0.6 !important'), el.textContent.includes('0.6 !important')].join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("opacity|important|true|true"),
            "{out:?}"
        );
    }

    #[test]
    fn cssom_style_rule_selector_and_css_text() {
        // A <style> rule is a CSSStyleRule with the right selectorText/style/cssText, and
        // document.styleSheets[0] is the same CSSStyleSheet as the element's .sheet.
        let out = env_eval(
            "https://example.com/",
            "var s = document.createElement('style'); \
             document.documentElement.appendChild(s); \
             s.textContent = 'div { margin: 10px; padding: 0px; }'; \
             var r = document.styleSheets[0].cssRules[0]; \
             [r instanceof CSSStyleRule, r instanceof CSSRule, r.type, r.selectorText, \
              r.style.margin, r.cssText, document.styleSheets[0] === s.sheet].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("true|true|1|div|10px|div { margin: 10px; padding: 0px; }|true")
        );
    }

    #[test]
    fn cssom_insert_and_delete_rule_preserve_same_object() {
        // insertRule/deleteRule update cssRules; existing wrappers keep their identity ([SameObject]).
        let out = env_eval(
            "https://example.com/",
            "var s = document.createElement('style'); \
             document.documentElement.appendChild(s); \
             s.textContent = 'body { width: 50%; }\\n#foo { height: 100px; }'; \
             var ss = s.sheet; ss.cssRules[0].mark = 1; ss.cssRules[1].mark = 2; \
             ss.insertRule('#bar { margin: 10px; }', 1); \
             var a = [ss.cssRules.length, ss.cssRules[1].cssText, ss.cssRules[0].mark, ss.cssRules[2].mark]; \
             ss.deleteRule(1); \
             a.push(ss.cssRules.length, ss.cssRules[0].mark, ss.cssRules[1].mark); a.join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("3|#bar { margin: 10px; }|1|2|2|1|2")
        );
    }

    #[test]
    fn cssom_nested_edits_preserve_lists_and_detach_removed_rules() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const el=document.head.appendChild(document.createElement("style"));
            el.textContent="@media all and (COLOR) { a { color: red } }";
            const sheet=el.sheet, list=sheet.cssRules, group=list[0], children=group.cssRules;
            const old=children[0];
            group.insertRule("b { display: block; }",0);
            old.style.color="blue";
            const ok=[list===sheet.cssRules, children[1]===old, old.parentRule===group,
                old.parentStyleSheet===sheet,el.textContent.includes("color: blue;")];
            group.deleteRule(1);
            ok.push(old.parentRule===null,old.parentStyleSheet===null,children.length);
            el.textContent="p { opacity: .5; }";
            ok.push(sheet.cssRules===list,list[0].selectorText,group.parentStyleSheet===null);
            ok.join("|")
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("true|true|true|true|true|true|true|1|true|p|true")
        );
    }

    #[test]
    fn cssom_selector_serialization_reads_only_the_namespace_prefix() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const sheet = new CSSStyleSheet();
            sheet.replaceSync('@namespace svg url("urn:svg"); svg|g { color: red } p {}');
            const rules = sheet.cssRules;
            const first = rules[1], last = rules[2];
            let reads = 0;
            Object.defineProperty(rules, "2", {get() { reads++; return last; }});
            first.selectorText = "svg|path";
            [first.selectorText, first.cssText.includes("svg|path"), reads].join(",")
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("svg|path,true,0"));
    }

    #[test]
    fn cssom_keyframes_font_features_and_namespace_bindings() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const sheet=new CSSStyleSheet({media:"print"});
            sheet.replaceSync('@namespace svg url("urn:svg"); svg|g { fill: red } @keyframes slide { from { opacity: 0 } } @font-feature-values Example { @styleset { alt: 2 3; } }');
            const a=sheet.cssRules[1], k=sheet.cssRules[2], f=sheet.cssRules[3];
            a.selectorText="missing|g";
            k.appendRule("to { opacity: 1 }");
            const result=[sheet.media[0],a.selectorText,k.findRule("100%")===k[1],k[1].style.opacity,
                f.styleset.get("alt").join(","),f.fontFamily];
            k.deleteRule("0%");
            f.styleset.set("newName",5);
            result.push(k.length,k[0].keyText,f.cssText.includes("newName: 5;"));
            result.join("|")
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("print|svg|g|true|1|2,3|Example|1|to|true")
        );
    }

    #[test]
    fn cssom_link_media_and_foreign_rule_access() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const el=document.createElement("link");
            el.rel="stylesheet"; el.href="data:text/css,a%7Bcolor%3Ared%7D";
            document.head.appendChild(el);
            const s=el.sheet;
            s.media.appendMedium("print");
            const link=document.createElement("link");
            link.rel="stylesheet";link.href="https://foreign.test/theme.css";
            document.head.appendChild(link);
            let denied;try{link.sheet.cssRules}catch(e){denied=e.name}
            [s.cssRules[0].style.color,el.getAttribute("media"),s.ownerNode===el,denied].join("|")
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("red|print|true|SecurityError"));
    }

    #[test]
    fn cssom_media_and_import_rules() {
        // @media serializes per CSSOM; @import exposes href/media.
        let out = env_eval(
            "https://example.com/",
            "var s = document.createElement('style'); \
             document.documentElement.appendChild(s); \
             s.textContent = '@import url(\"a.css\") screen;\\n@media all and (color) {}'; \
             var imp = s.sheet.cssRules[0]; var med = s.sheet.cssRules[1]; \
             [imp instanceof CSSImportRule, imp.type, imp.href, imp.media.mediaText, imp.cssText, \
              med instanceof CSSMediaRule, med.type, med.cssText].join('~')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("true~3~a.css~screen~@import url(\"a.css\") screen;~true~4~@media (color) {\n}")
        );
    }

    #[test]
    fn created_element_is_instanceof_html_element_and_node() {
        let out = env_eval(
            "https://example.com/",
            "var d = document.createElement('div'); \
             [d instanceof HTMLDivElement, d instanceof HTMLElement, d instanceof Element, \
              d instanceof Node, d instanceof SVGElement].join(',')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true,true,true,true,false"));
    }

    #[test]
    fn expando_set_on_created_element_persists_and_identity_is_stable() {
        // Vue stashes internal state directly on DOM nodes (el.__vnode, el._vei). A node looked
        // up twice must be the SAME JS object so those expandos survive.
        let mut doc = dom::Document::new();
        let root = doc.root();
        let html = doc.append_element(root, "html");
        let body = doc.append_element(html, "body");
        let p = doc.append_element(body, "p");
        if let dom::NodeData::Element(e) = &mut doc.get_mut(p).data {
            e.attrs.insert("id".into(), "t".into());
        }
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
                var a = document.getElementById("t");
                a.__vnode = { stashed: 42 };
                a._vei = "x";
                var b = document.getElementById("t");
                [a === b, b.__vnode && b.__vnode.stashed, b._vei,
                 document.body.firstElementChild === a].join("|")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        // Same identity, expandos visible on the second lookup, and navigation returns the same obj.
        assert_eq!(out[0].value.as_deref(), Some("true|42|x|true"));
    }

    #[test]
    fn created_element_accepts_arbitrary_expando_properties() {
        let out = env_eval(
            "https://example.com/",
            "var el = document.createElement('div'); \
             el.$once = function () { return 7; }; el.__custom = { k: 1 }; \
             document.body.appendChild(el); \
             var same = document.body.lastChild; \
             [same.$once ? same.$once() : 'no', same.__custom ? same.__custom.k : 'no', same === el].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("7|1|true"));
    }

    #[test]
    fn create_element_ns_returns_enriched_appendable_element() {
        // Vue's runtime-dom createElement uses document.createElementNS for SVG/MathML. The result
        // must be a real, enriched element (appendChild/setAttribute present) and record namespaceURI.
        let out = env_eval(
            "https://example.com/",
            "var ns = 'http://www.w3.org/2000/svg'; \
             var el = document.createElementNS(ns, 'svg:path'); \
             el.setAttribute('d', 'M0 0'); \
             document.body.appendChild(el); \
             [el.tagName.toLowerCase(), el.namespaceURI === ns, el.localName, \
              typeof el.appendChild, document.body.lastChild === el].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        // tagName preserves the given qualifiedName (non-HTML namespace); localName drops the prefix.
        assert_eq!(
            out.value.as_deref(),
            Some("svg:path|true|path|function|true")
        );
    }

    #[test]
    fn concurrent_sessions_keep_host_context_isolated() {
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let handles: Vec<_> = [false, true].into_iter().map(|dark| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let context = HostContext::default();
                let _host = context.enter();
                let width = if dark { 640 } else { 320 };
                let bytes = if dark { 2200 } else { 1100 };
                set_device_metrics(width, 400, if dark { 2.0 } else { 1.0 });
                set_color_scheme_dark(dark);
                set_cross_origin_isolated(dark);
                set_response_body_size(bytes);
                // Both tabs have installed their settings before either JS worker starts.
                barrier.wait();
                let (session, _, outputs) = Session::new(
                    html::parse("<style>#box{width:50vw;color:rgb(1,2,3)}@media(prefers-color-scheme:dark){#box{color:rgb(4,5,6)}}</style><div id=box>text</div>"),
                    vec!["window.ready = true".to_string()], Vec::new(), HashMap::new(),
                    "https://example.com/", no_fetch(), no_request(), no_ws(),
                    noop_cookie_get(), noop_cookie_set(), None,
                );
                assert!(outputs[0].error.is_none(), "{:?}", outputs[0]);
                let (metrics,_,_) = session.repl_eval("[innerWidth,innerHeight,devicePixelRatio,crossOriginIsolated,performance.getEntriesByType('navigation')[0].encodedBodySize].join(',')");
                assert_eq!(metrics,format!("{width},400,{},{dark},{bytes}",if dark {2} else {1}));
                let (initial,_,_) = session.repl_eval("getComputedStyle(document.getElementById('box')).width");
                assert_eq!(initial,format!("{}px",width/2));
                let offset = if dark { 1 } else { 2 };
                let script = format!("const text=document.getElementById('box').firstChild;
                    getSelection().setBaseAndExtent(text,{offset},text,4);
                    CSS.highlights.set('tab{offset}',new Highlight(getSelection().getRangeAt(0)));
                    window.scrollTo(0,{}); text.__node",width/2);
                let marker = session.repl_eval(&script).0.parse::<usize>().unwrap();
                barrier.wait();
                assert_eq!(active_selection(),Some((marker,offset,marker,4)));
                assert_eq!(active_highlights(),vec![(marker,format!("tab{offset}"))]);
                assert_eq!(take_pending_scroll(),Some((width/2) as f32));
                assert_eq!(take_pending_scroll(),None);
                // Live host changes must reach the already-running session and invalidate its
                // CSS cache even when its DOM version remains unchanged.
                set_device_metrics(width+100,400,1.0);
                set_color_scheme_dark(!dark);
                barrier.wait();
                let (live,_,_) = session.repl_eval("[matchMedia('(prefers-color-scheme: dark)').matches,getComputedStyle(document.getElementById('box')).width,getComputedStyle(document.getElementById('box')).color].join('|')");
                assert_eq!(live,format!("{}|{}px|{}",!dark,(width+100)/2,if dark {"rgb(1, 2, 3)"} else {"rgb(4, 5, 6)"}));
            })
        }).collect();
        for handle in handles {
            handle.join().unwrap();
        }
    }

    // --- persistent Session ------------------------------------------------------------------

    #[test]
    fn session_click_handler_mutates_dom() {
        let doc = html::parse("<button id=btn></button><span id=out>idle</span>");
        let (session, snapshot, outputs) = Session::new(
            doc,
            vec![r#"
                var b = document.getElementById('btn');
                b.addEventListener('click', function () {
                    document.getElementById('out').textContent = 'clicked';
                });
            "#
            .to_string()],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert_eq!(outputs[0].error, None, "{:?}", outputs[0]);

        // Find the button's node id in the returned snapshot.
        let btn = find_by_id(&snapshot, snapshot.root(), "btn").expect("btn node");

        let (after, _console) = session.dispatch_event(btn.0, "click", 0.0, 0.0);
        let out = find_by_id(&after, after.root(), "out").expect("out node");
        assert_eq!(text_content(&after, out), "clicked");
    }

    #[test]
    fn iframe_intervals_resume_on_subsequent_ticks() {
        let (session,_,outputs)=Session::new(
            html::parse("<body></body>"),
            vec![r#"var f=document.createElement('iframe');
                f.srcdoc="<body><script>var count=0;setInterval(()=>{document.body.id=String(++count)},1)</script></body>";
                document.body.appendChild(f);"#.to_owned()],
            vec![],HashMap::new(),"https://example.test/",no_fetch(),no_request(),no_ws(),noop_cookie_get(),noop_cookie_set(),None,
        );
        assert_eq!(outputs[0].error, None);
        let count = || {
            let frames = session.frame_snapshots();
            let doc = &frames[0].doc;
            let body = find_by_tag(doc, doc.root(), "body").unwrap();
            attr_of(doc, body, "id")
                .unwrap_or_default()
                .parse::<usize>()
                .unwrap_or(0)
        };
        for _ in 0..2 {
            let before = count();
            std::thread::sleep(std::time::Duration::from_millis(12));
            session.tick();
            assert_eq!(count(), before + 1);
        }
    }

    #[test]
    fn session_timer_runs_on_tick() {
        let doc = html::parse("<body></body>");
        // An interval fires during load, then again over real time as ticks pump the loop.
        let (session, snapshot, outputs) = Session::new(
            doc,
            vec![r#"globalThis.__c = 0; setInterval(function () { globalThis.__c++; document.body.setAttribute('data-c', String(globalThis.__c)); }, 30);"#
                .to_string()],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert_eq!(outputs[0].error, None, "{:?}", outputs[0]);
        // Ran at least once during load.
        let body0 = find_by_tag(&snapshot, snapshot.root(), "body").expect("body node");
        let initial: i32 = attr_of(&snapshot, body0, "data-c")
            .unwrap_or_default()
            .parse()
            .unwrap_or(0);
        assert!(
            initial >= 1,
            "interval should run during load, got {initial}"
        );

        // After real time elapses, a tick fires it again (real-clock cadence) → count increases.
        std::thread::sleep(std::time::Duration::from_millis(80));
        let (after, _console) = session.tick().expect("interval should fire again on tick");
        let body = find_by_tag(&after, after.root(), "body").expect("body node");
        let c: i32 = attr_of(&after, body, "data-c")
            .unwrap_or_default()
            .parse()
            .unwrap_or(0);
        assert!(
            c > initial,
            "interval should have fired again on tick: {initial} -> {c}"
        );
    }

    #[test]
    fn session_event_bubbles_to_ancestor() {
        let doc =
            html::parse("<div id=parent><button id=child></button></div><span id=out>idle</span>");
        let (session, snapshot, outputs) = Session::new(
            doc,
            vec![r#"
                var p = document.getElementById('parent');
                p.addEventListener('click', function () {
                    document.getElementById('out').textContent = 'bubbled';
                });
            "#
            .to_string()],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert_eq!(outputs[0].error, None, "{:?}", outputs[0]);

        let child = find_by_id(&snapshot, snapshot.root(), "child").expect("child node");
        let (after, _console) = session.dispatch_event(child.0, "click", 0.0, 0.0);
        let out = find_by_id(&after, after.root(), "out").expect("out node");
        assert_eq!(text_content(&after, out), "bubbled");
    }

    #[test]
    fn input_default_value_does_not_overwrite_dirty_value() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            var input = document.createElement('input');
            input.defaultValue = 'initial';
            var values = [input.value];
            input.value = 'edited';
            input.addEventListener('input', () => { input.defaultValue = ''; });
            input.dispatchEvent(new Event('input', {bubbles:true}));
            values.push(input.value, input.defaultValue, input.getAttribute('value'));
            values.push(input.cloneNode().value);
            values.join('|')
        "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("initial|edited|||edited"));
    }

    #[test]
    fn select_prototype_accessors_update_the_receivers_live_selection() {
        let doc = html::parse("<select><option>A</option><option>B</option></select>");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                const s = document.querySelector('select');
                const proto = HTMLSelectElement.prototype;
                const descriptor = Object.getOwnPropertyDescriptor(proto, 'value');
                const selected = s.selectedOptions;
                descriptor.set.call(s, 'B');
                const log = [Object.hasOwn(s, 'value'), descriptor.get.call(s),
                    s.selectedIndex, selected[0] === s.options[1]];
                for (const key of ['value','options','selectedOptions','selectedIndex']) {
                    const d = Object.getOwnPropertyDescriptor(proto, key);
                    try { d.get.call(document.body); } catch (e) { log.push(e.name); }
                }
                try { descriptor.set.call(document.body, 'A'); } catch (e) { log.push(e.name); }
                log.join('|')
            "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("false|B|1|true|TypeError|TypeError|TypeError|TypeError|TypeError")
        );
    }

    #[test]
    fn select_wrappers_update_live_selected_options_without_changing_defaults() {
        let doc = html::parse(
            "<select><button><selectedcontent></selectedcontent></button><option selected>A</option><div><option selected>B</option></div></select>",
        );
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const s=document.querySelector('select'), selected=s.selectedOptions;
            const content=s.querySelector('selectedcontent');
            const report=()=>Array.from(selected,o=>o.textContent).join('')+':'+content.textContent;
            const log=[selected===s.selectedOptions,report()];
            const wrapper=document.createElement('div');
            wrapper.innerHTML='<span><option selected>C</option></span>';
            s.prepend(wrapper);
            log.push(report(),s.value,s.selectedIndex,s.options[2].defaultSelected,s.options[2].selected);
            s.options[1].selected=true;
            s.append(document.createElement('div'));
            log.push(report(),s.selectedIndex,s.options[0].defaultSelected,s.options[0].matches(':checked'));
            s.multiple=true;
            s.options[0].selected=true;
            log.push(Array.from(selected,o=>o.textContent).join(''));
            s.multiple=false;
            s.innerHTML='<option selected>X</option><div><option selected>Y</option></div>';
            log.push(s.value,s.selectedIndex);
            log.join('|')
        "#.into()],
            "https://example.test/",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|B:B|C:C|C|0|true|false|A:A|1|true|false|CA|Y|1"),
            "{out:?}"
        );
    }

    #[test]
    fn select_disabled_state_stops_at_nested_control_boundaries() {
        let doc = html::parse(
            "<style>option{color:black}option:disabled{color:gray}</style><select><optgroup><div><option>A</option></div></optgroup></select>",
        );
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const s=document.querySelector('select'), group=s.firstChild, option=s.options[0];
            const style=getComputedStyle(option), log=[style.color];
            group.disabled=true;
            log.push(style.color,option.matches(':disabled'),option.disabled);
            group.disabled=false;
            log.push(style.color);
            s.disabled=true;
            const nested=document.createElement('optgroup');
            group.append(nested);
            const child=document.createElement('option');
            nested.append(child);
            log.push(s.options.length,group.matches(':disabled'),option.matches(':disabled'),nested.matches(':disabled'),child.matches(':disabled'));
            log.join('|')
        "#.into()],
            "https://example.test/",
        );
        assert_eq!(
            out[0].value.as_deref(),
            Some("rgb(0, 0, 0)|rgb(128, 128, 128)|true|false|rgb(0, 0, 0)|1|true|true|false|false"),
            "{out:?}"
        );
    }

    #[test]
    fn document_stream_replaces_doctype_and_sections() {
        let doc = html::parse("<!doctype html><title>old</title><body>before");
        let script = r#"
            document.open();
            document.write('<!DOCTYPE HTML PUBLIC "new"><title>after</title><span></span>');
            document.close();
            [document.doctype.publicId, document.head.firstChild.tagName, document.body.firstChild.tagName].join('|')
        "#;
        let (_, out) = run_with_dom(doc, vec![script.into()], "https://example.test/");
        assert_eq!(out[0].value.as_deref(), Some("new|TITLE|SPAN"), "{out:?}");
    }

    #[test]
    fn checked_property_updates_only_the_named_radio_group() {
        let doc=html::parse("<form><input type=radio name=g checked><input type=radio name=g></form><input type=radio name=g checked>");
        let script = r#"
            const [a,b,c]=document.querySelectorAll('input');
            b.checked=true;
            const result=[a.checked,b.checked,c.checked,a.defaultChecked];
            b.type="text";
            result.concat(b.matches(':checked')).join('|')
        "#;
        let (_, out) = run_with_dom(doc, vec![script.into()], "https://example.test/");
        assert_eq!(
            out[0].value.as_deref(),
            Some("false|true|true|true|false"),
            "{out:?}"
        );
    }

    #[test]
    fn table_factories_reuse_and_remove_direct_children() {
        let doc = html::parse("<table><colgroup></colgroup><tbody></tbody></table>");
        let script = r#"
            const t = document.querySelector('table');
            const foot = t.createTFoot(), head = t.createTHead(), cap = t.createCaption();
            const order = Array.from(t.children, n=>n.localName).join(',');
            const same = t.createCaption() === cap && cap === t.caption &&
                head === t.createTHead() && foot === t.createTFoot();
            t.deleteCaption(); t.deleteTHead(); t.deleteTFoot(); t.deleteCaption();
            [order,same,t.children.length,t.caption === null].join('|')
        "#;
        let (_, out) = run_with_dom(doc, vec![script.into()], "https://example.test/");
        assert_eq!(
            out[0].value.as_deref(),
            Some("caption,colgroup,thead,tbody,tfoot|true|2|true"),
            "{out:?}"
        );
    }

    #[test]
    fn form_collection_tracks_names_and_ownership() {
        let doc = html::parse(
            "<input form=f name=outside><form id=f><input type=image><input name=inside></form>",
        );
        let script = r#"
            const f = document.getElementById('f'), list = f.elements;
            const a = [list === f.elements, f.length, list[0] === list.outside];
            list.inside.name = 'renamed';
            a.push(list.renamed === list[1], !list.inside);
            f.remove();
            a.push(list.length, list[0].name);
            a.join('|')
        "#;
        let (_, out) = run_with_dom(doc, vec![script.into()], "https://example.test/");
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|2|true|true|true|1|renamed"),
            "{out:?}"
        );
    }

    #[test]
    fn form_controls_sharing_a_name_return_a_live_radio_node_list() {
        let doc = html::parse(
            "<input form=f name=b id=outside><form id=f><input name=b><input id=b><input name=solo></form>",
        );
        let script = r#"
            const f = document.getElementById('f'), list = f.elements, b = list.b;
            const a = [Object.prototype.toString.call(list), list instanceof HTMLCollection,
                Object.prototype.toString.call(b), b instanceof NodeList, b.length,
                b[0] === list.outside, b.item(2) === list[2], b[3], [...b].length,
                list.namedItem('b') instanceof RadioNodeList, list.namedItem('solo') === list[3],
                list.namedItem(''), list.namedItem('none'), list.none,
                Object.getOwnPropertyDescriptor(list, 'b').value.length];
            b[0].remove();
            a.push(b.length, b[0] === list[0]);
            const extra = f.appendChild(document.createElement('select'));
            extra.name = 'b';
            a.push(b.length, b[2] === extra);
            list[0].name = '';
            extra.remove();
            a.push(b.length, list.b === b[0]);
            a.join('|')
        "#;
        let (_, out) = run_with_dom(doc, vec![script.into()], "https://example.test/");
        assert_eq!(out[0].error, None, "{out:?}");
        assert_eq!(
            out[0].value.as_deref(),
            Some(concat!(
                "[object HTMLFormControlsCollection]|true|[object RadioNodeList]|true|3|",
                "true|true||3|true|true||||3|2|true|3|true|1|true"
            ))
        );
    }

    #[test]
    fn radio_node_list_value_reads_and_checks_radio_buttons() {
        let doc = html::parse(
            "<form id=f><input type=checkbox name=r value=box checked><input type=radio name=r>\
             <input type=radio name=r value=2><input type=radio name=r value=\u{e9}></form>",
        );
        let script = r#"
            const list = document.getElementById('f').elements, r = list.r, a = [r.value];
            const state = () => a.push(r.value + [...r].map(e => +e.checked).join(''));
            list[1].checked = true; state();
            r.value = '2'; state();
            r.value = 'box'; state();
            r.value = '\u00e9'; state();
            r.value = 'on'; state();
            const thrown = f => { try { f(); return 'none' } catch (e) { return e.name } };
            const value = Object.getOwnPropertyDescriptor(RadioNodeList.prototype, 'value');
            a.push(thrown(() => value.get.call(document.querySelectorAll('input'))),
                thrown(() => HTMLFormControlsCollection.prototype.namedItem.call(document.forms, 'f')),
                thrown(() => new RadioNodeList()));
            a.join('|')
        "#;
        let (_, out) = run_with_dom(doc, vec![script.into()], "https://example.test/");
        assert_eq!(out[0].error, None, "{out:?}");
        assert_eq!(
            out[0].value.as_deref(),
            Some("|on1100|21010|21010|\u{e9}1001|on1100|TypeError|TypeError|TypeError")
        );
    }

    #[test]
    fn fieldset_elements_lists_descendant_controls() {
        let doc = html::parse(
            "<form id=f></form><fieldset id=s><input type=image name=a><div><input form=f name=a>\
             <fieldset name=inner><output name=o></output></fieldset></div></fieldset><input name=a>",
        );
        let script = r#"
            const s = document.getElementById('s'), list = s.elements;
            const a = [list === s.elements, list instanceof HTMLFormControlsCollection,
                list.length, list.a.length, list.o === list.inner.elements[0]];
            list.inner.remove();
            a.push(list.length, s.length);
            a.join('|')
        "#;
        let (_, out) = run_with_dom(doc, vec![script.into()], "https://example.test/");
        assert_eq!(out[0].error, None, "{out:?}");
        assert_eq!(out[0].value.as_deref(), Some("true|true|4|2|true|2|"));
    }

    #[test]
    fn live_table_collections_follow_section_and_cell_moves() {
        let doc = html::parse("<body><table id=t><tfoot><tr></tr></tfoot><tbody><tr><th>A</th><td>B</td></tr></tbody><thead><tr></tr></thead></table>");
        let script = r#"
            const t = document.getElementById('t'), bodies = t.tBodies, rows = t.rows;
            const b = bodies[0], r = b.rows[0], cells = r.cells, cell = cells[1];
            const a = [bodies === t.tBodies, rows instanceof HTMLCollection, rows.length,
                rows[0] === t.tHead.rows[0], rows[2] === t.tFoot.rows[0],
                r.rowIndex, r.sectionRowIndex, cell.cellIndex];
            r.insertCell(0);
            a.push(cells.length, cell.cellIndex);
            t.tHead.appendChild(r);
            a.push(b.rows.length, r.sectionRowIndex, rows[1] === r);
            t.tHead = null;
            a.push(rows.length, r.rowIndex, r.sectionRowIndex);
            t.tHead = document.createElement('thead');
            t.tHead.insertRow();
            a.push(rows.length, t.firstElementChild === t.tHead);
            try { t.tFoot = b } catch(e) { a.push(e.name) }
            b.remove();
            a.push(bodies.length);
            a.join('|')
        "#;
        let (_, out) = run_with_dom(doc, vec![script.into()], "https://example.test/");
        assert_eq!(
            out[0].value.as_deref(),
            Some("true|true|3|true|true|1|0|1|3|2|0|1|true|1|-1|1|2|true|HierarchyRequestError|0"),
            "{out:?}"
        );
    }

    #[test]
    fn table_insertions_use_section_order_and_ignore_non_cells() {
        let doc = html::parse("<body><table id=t><tfoot><tr></tr></tfoot><tbody></tbody><thead><tr></tr></thead></table>");
        let script = r#"
            const t = document.getElementById('t'), b = t.querySelector('tbody');
            const result = [t.insertRow(0).parentNode.tagName, t.insertRow(-1).parentNode.tagName];
            const row = b.insertRow();
            row.appendChild(document.createTextNode(' '));
            const h = document.createElement('th');
            row.appendChild(h);
            const first = row.insertCell(0);
            const last = row.insertCell();
            result.push(first.tagName, first.nextSibling === h, h.nextSibling === last);
            const empty = document.createElement('table');
            for (const fn of [()=>empty.insertRow(1), ()=>row.insertCell(-2), ()=>b.insertRow(2),
                              ()=>HTMLTableElement.prototype.insertRow.call(row)]) {
                try { fn() } catch(e) { result.push(e.name) }
            }
            result.push(empty.childNodes.length, empty.insertRow().parentNode.tagName);
            result.join('|')
        "#;
        let (_, out) = run_with_dom(doc, vec![script.into()], "https://example.test/");
        assert_eq!(out[0].value.as_deref(), Some("THEAD|TFOOT|TD|true|true|IndexSizeError|IndexSizeError|IndexSizeError|TypeError|0|TBODY"), "{out:?}");
    }

    #[test]
    fn select_add_resolves_indices_inside_groups_and_preserves_selected_options() {
        let doc = html::parse("<body><select id=s></select>");
        let script = r#"
            const s = document.getElementById('s'), opts = s.options;
            function option(text) {
                const o = document.createElement('option');
                o.text = text;
                return o;
            }
            const group = document.createElement('optgroup');
            const b = option('B');
            group.appendChild(b);
            s.add(group);
            const a = option('A');
            opts.add(a, 0);
            const c = option('C');
            c.selected = true;
            s.add(c, -1);
            s.add(b, a);
            s.add(a, a);
            const result = [opts.length, opts[0] === b, a.parentNode === group, s.value, s.selectedIndex];
            try { s.add(option('D'), document.body); } catch (e) { result.push(e.name); }
            try { s.add(document.createElement('div')); } catch (e) { result.push(e.name); }
            result.join('|')
        "#;
        let (_, out) = run_with_dom(doc, vec![script.into()], "https://example.test/");
        assert_eq!(
            out[0].value.as_deref(),
            Some("3|true|true|C|2|NotFoundError|TypeError"),
            "{out:?}"
        );
    }

    #[test]
    fn select_options_remain_live_across_mutation_and_selection() {
        let doc = html::parse(
            "<html><body><select id=s><option value=a>A</option></select></body></html>",
        );
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                var s = document.getElementById('s'), opts = s.options;
                var result = [opts === s.options, opts.length, opts.item(0).value];
                var group = document.createElement('optgroup');
                group.innerHTML = '<option id=b value=b>B</option>';
                s.appendChild(group);
                result.push(opts.length, opts.namedItem('b') === group.firstChild);
                opts[1].selected = true;
                result.push(s.value);
                s.firstChild.remove();
                result.push(opts.length, opts[0].value);
                result.join('|')
            "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("true|1|a|2|true|b|1|b"));
    }

    #[test]
    fn computed_width_for_new_auto_sized_descendant_flushes_layout() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            var parent = document.createElement('div');
            parent.style.width = '120px';
            parent.innerHTML = '<div></div>';
            document.body.appendChild(parent);
            var before = getComputedStyle(parent.firstChild).width;
            parent.style.width = '240px';
            before + '|' + getComputedStyle(parent.firstChild).width
        "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("120px|240px"));
    }

    #[test]
    fn nested_flex_scroll_container_keeps_assigned_viewport_height() {
        let doc = html::parse("<body style='display:flex;height:600px;padding:5px;margin:0;box-sizing:border-box'><div id='app' style='flex:1;display:flex;flex-direction:column'><div style='height:30px'></div><div id='editor' style='flex:1;overflow:auto;padding:2px 5px'><div style='height:2000px'></div></div></div></body>");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            var a = document.getElementById('app'), e = document.getElementById('editor');
            [a.clientHeight, e.clientHeight, e.scrollHeight > e.clientHeight].join('|')
        "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("590|560|true"));
    }

    #[test]
    fn computed_overflow_resolves_axes_and_does_not_inherit() {
        let doc = html::parse(
            "<body><div id='box' style='overflow:auto'><div id='child'></div></div></body>",
        );
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            var b = document.getElementById('box'), c = document.getElementById('child');
            var values = [getComputedStyle(b).overflow, getComputedStyle(c).overflow];
            b.style.overflow = 'visible hidden';
            values.push(getComputedStyle(b).overflowX, getComputedStyle(b).overflowY);
            b.style.overflow = 'clip';
            values.push(getComputedStyle(b).overflow);
            b.style.overflow = 'visible';
            values.push(getComputedStyle(b).overflow);
            values.join('|')
        "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("auto|visible|auto|hidden|clip|visible")
        );
    }

    #[test]
    fn sticky_grid_offsets_use_the_aligned_grid_area() {
        let doc = html::parse(
            r#"<body><div style="display:grid;position:relative;overflow:auto;
                  width:180px;height:140px;grid:60px 80px / 70px 110px">
                <div style="width:10px;height:10px"></div>
                <div id="target" style="grid-area:2/2;align-self:center;position:sticky;
                    top:0;width:20px;height:20px"></div>
            </div></body>"#,
        );
        let (_, out) = run_with_dom(
            doc,
            vec![r#"const item = document.getElementById("target");
                    [item.offsetLeft, item.offsetTop].join(",")"#
                .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].value.as_deref(), Some("70,90"), "{out:?}");
    }

    #[test]
    fn offset_parent_tracks_positioned_boxes_and_layout_changes() {
        let doc = html::parse(
            r#"<body>
            <div id="panel" style="position:relative;border:3px solid">
              <div id="wrapper"><div id="child" style="height:20px"></div></div>
              <div id="fixed" style="position:fixed;height:10px"></div>
            </div></body>"#,
        );
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const panel = document.getElementById("panel");
            const wrapper = document.getElementById("wrapper");
            const child = document.getElementById("child");
            const checks = [
                child.offsetParent === panel, panel.offsetParent === document.body,
                document.body.offsetParent === null, document.documentElement.offsetParent === null,
                document.getElementById("fixed").offsetParent === null,
                document.createElement("div").offsetParent === null
            ];
            panel.style.transform = "translateX(1px)";
            checks.push(document.getElementById("fixed").offsetParent === panel);
            wrapper.style.position = "relative";
            checks.push(child.offsetParent === wrapper);
            wrapper.style.display = "none";
            checks.push(child.offsetParent === null);
            checks.map((passed, index) => passed ? "" : String(index)).join("")
        "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].value.as_deref(), Some(""), "{out:?}");
    }

    #[test]
    fn client_dimensions_use_layout_for_auto_and_border_box_sizes() {
        let doc = html::parse("<body><div style='width:240px'><div id='auto' style='padding:5px;border:3px solid'><div style='height:40px'></div></div></div><div id='border' style='box-sizing:border-box;width:100px;height:80px;padding:7px;border:3px solid'></div></body>");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            var a = document.getElementById('auto'), b = document.getElementById('border');
            [a.clientWidth, a.clientHeight, b.clientWidth, b.clientHeight].join('|')
            "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("234|50|94|74"));
    }

    #[test]
    fn vertical_listbox_scrolls_in_the_block_direction() {
        let doc = html::parse(
            r#"<body><select id="list" size="2" style="writing-mode:vertical-rl">
            <option>A</option><option>B</option><option>C</option><option>D</option>
            </select></body>"#,
        );
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const list = document.getElementById("list");
            list.scrollLeft = 100;
            const initial = list.scrollLeft;
            list.scrollLeft = -100;
            const moved = list.scrollLeft < 0;
            const width = list.clientWidth;
            list.size = 4;
            [initial, moved, list.clientWidth > width].join()
        "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].value.as_deref(), Some("0,true,true"), "{out:?}");
    }

    #[test]
    fn scrollable_grid_includes_empty_track_space_and_padding() {
        let doc = html::parse(
            r#"<body><div id="box" style="display:grid;grid:160px / 70px 80px;gap:10px;overflow:auto;width:80px;height:80px;padding:3px 5px"><div style="width:10px;height:10px"></div></div></body>"#,
        );
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const box = document.getElementById('box');
            const before = [box.scrollWidth, box.scrollHeight];
            box.firstElementChild.style.transform = 'translateX(1px)';
            before.concat([box.scrollWidth, box.scrollHeight]).join(',')
        "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].value.as_deref(), Some("170,166,170,166"), "{out:?}");
    }

    #[test]
    fn scroll_ranges_exclude_owner_borders_on_both_axes() {
        let doc = html::parse(
            r#"<body>
            <div id="box" style="overflow:auto;width:100px;height:50px;border:10px solid">
              <div id="child" style="width:100px;height:50px"></div>
            </div></body>"#,
        );
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const box = document.getElementById("box"), child = document.getElementById("child");
            function measure() {
                box.scrollTo(500, 500);
                return [box.scrollWidth, box.scrollHeight, box.clientWidth, box.clientHeight,
                        box.scrollLeft, box.scrollTop].join();
            }
            const fit = measure();
            child.style.width = "160px";
            child.style.height = "90px";
            fit + "|" + measure()
        "#
            .into()],
            "https://example.test/",
        );
        // Only the overflowing case reserves both 12px tracks. The 10px
        // borders never contribute to the client size or scroll range.
        assert_eq!(
            out[0].value.as_deref(),
            Some("100,50,100,50,0,0|160,90,88,38,72,52"),
            "{out:?}"
        );
    }

    #[test]
    fn client_border_offsets_are_numeric_for_html_and_svg() {
        let doc = html::parse("<body><div style='border-left:3px solid; border-top:5px solid'>x</div><svg><rect width='20' height='20'/></svg></body>");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            var d = document.querySelector('div'), r = document.querySelector('rect');
            [d.clientLeft, d.clientTop, r.clientLeft, r.clientTop].join('|')
        "#
            .into()],
            "https://example.test/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("3|5|0|0"));
    }

    #[test]
    fn media_query_lists_share_a_dedicated_event_target_prototype() {
        let out = env_eval(
            "https://example.test/",
            r#"
            const query = matchMedia("(min-width: 600px)");
            const proto = Object.getPrototypeOf(query);
            const log = [];
            if (!proto.addEventListener) proto.addEventListener = () => {};
            const onChange = event => log.push(event.matches);
            hostTestBridge.__viewportChanged(300, 600, 1);
            proto.addEventListener.call(query, 'change', onChange);
            hostTestBridge.__viewportChanged(900, 600, 1);
            proto.removeListener.call(query, onChange);
            hostTestBridge.__viewportChanged(300, 600, 1);
            !('addEventListener' in {}) && proto === MediaQueryList.prototype &&
                proto === Object.getPrototypeOf(matchMedia("print")) &&
                query instanceof EventTarget && log.join(',') === 'true'
            "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("true"));
    }

    #[test]
    fn media_lists_recheck_viewport_and_snapshot_listeners() {
        let out = env_eval(
            "https://example.test/",
            r#"
            hostTestBridge.__viewportChanged(400,800,1);
            const log=[], q=matchMedia("print, only screen and (min-width: 40em) and (min-resolution:192dpi)");
            function second(e){log.push(e.target===q)}
            q.addListener(function(e){log.push(e.matches);q.removeEventListener('change',second)});
            q.addListener(second);
            hostTestBridge.__viewportChanged(800,400,2);
            hostTestBridge.__viewportChanged(801,400,2);
            hostTestBridge.__viewportChanged(801,400,1);
            log.push(q.matches,outerWidth,matchMedia("not screen and (orientation: portrait)").matches);
            log.join('|')
        "#,
        );
        assert_eq!(
            out.value.as_deref(),
            Some("true|true|false|false|801|true"),
            "{out:?}"
        );
    }

    #[test]
    fn browser_bootstrap_propagates_failed_identity_writes() {
        let mut engine = Engine::new();
        let ctx = engine.ctx();
        install_host_state(
            ctx,
            HostState::new(Rc::new(RefCell::new(html::parse("<body>kept</body>")))),
        );
        assert!(eval_value(ctx,"Object.defineProperty(globalThis, 'navigator', {set(){throw new Error('interrupted')}})").is_ok());
        assert_eq!(
            install_browser_environment(ctx, "https://example.test/"),
            Err("browser bootstrap: set browser identity")
        );
    }

    #[test]
    fn frozen_nodes_keep_lazily_registered_listeners_across_collection() {
        let mut engine = Engine::new();
        let ctx = engine.ctx();
        install_host_state(
            ctx,
            HostState::new(Rc::new(RefCell::new(html::parse("<body></body>")))),
        );
        install_browser_environment(ctx, "https://example.test/").unwrap();
        let setup = eval_source(
            ctx,
            r#"
            const nodes = [document.createElement("span"), document.createTextNode("abc")];
            let calls = 0;
            for (const node of nodes) {
                Object.freeze(node);
                node.addEventListener("probe", () => calls++, {once: true});
            }
        "#,
            "frozen-listeners",
        );
        assert_eq!(setup.error, None);
        ctx.collect_garbage_for_host();
        let result = eval_source(
            ctx,
            r#"
            for (const node of nodes) {
                node.dispatchEvent(new Event("probe"));
                node.dispatchEvent(new Event("probe"));
            }
            calls
        "#,
            "dispatch-frozen",
        );
        assert_eq!(result.value.as_deref(), Some("2"), "{result:?}");
    }

    #[test]
    fn pending_image_keeps_its_event_target_alive_across_collection() {
        let mut engine = Engine::new();
        let ctx = engine.ctx();
        install_host_state(
            ctx,
            HostState::new(Rc::new(RefCell::new(html::parse("<body></body>")))),
        );
        install_browser_environment(ctx, "https://example.test/").unwrap();
        let result = eval_source(
            ctx,
            r#"
            (function () {
                var probe = new Image();
                probe.onerror = function () { globalThis.probeFailed = true; };
                probe.src = "data:image/png;base64,bad";
            })();
        "#,
            "image-probe",
        );
        assert_eq!(result.error, None);
        ctx.collect_garbage_for_host();
        let state = host_state(ctx);
        let (id, _wrapper) = state
            .pending_image_wrappers
            .borrow_mut()
            .drain()
            .next()
            .unwrap();
        let result = eval_source(
            ctx,
            &format!("hostTestBridge.__finishImage({}); probeFailed", id.0),
            "finish-image",
        );
        assert_eq!(result.value.as_deref(), Some("true"));
    }

    #[test]
    fn wrapper_anchors_are_private_and_use_the_original_weak_set() {
        let (doc, _) = doc_with_body("wrappers");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
                WeakSet.prototype.add = () => { throw new Error("page WeakSet.add"); };
                const element = document.createElement("ARTICLE");
                const text = document.createTextNode("hello");
                element.appendChild(text);
                document.body.appendChild(element);
                document.body.removeChild(element);
                [element.localName, text.parentNode === element,
                 Object.getOwnPropertySymbols(element).some(k => element[k] === element),
                 Object.getOwnPropertySymbols(text).some(k => text[k] === text)].join("|")
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(out[0].value.as_deref(), Some("article|true|false|false"));
    }

    #[test]
    fn dom_wrapper_gc_preserves_reachable_trees_and_collects_detached_cycles() {
        let mut engine = Engine::new();
        let ctx = engine.ctx();
        install_host_state(
            ctx,
            HostState::new(Rc::new(RefCell::new(html::parse("<body></body>")))),
        );
        install_browser_environment(ctx, "https://example.test/").unwrap();
        let result = eval_source(
            ctx,
            r#"
            var held;
            (function () {
                var parent = document.createElement('div');
                parent.innerHTML = '<span></span><i></i>';
                parent.firstChild.marker = 42;
                held = parent.lastChild;
                var live = document.createElement('p');
                live.marker = 7;
                document.body.appendChild(live);
            })();
        "#,
            "fixture",
        );
        assert_eq!(result.error, None);
        ctx.collect_garbage_for_host();
        assert_eq!(
            eval_source(
                ctx,
                "held.parentNode.firstChild.marker + '|' + document.body.firstChild.marker",
                "identity"
            )
            .value
            .as_deref(),
            Some("42|7")
        );
        assert!(eval_source(ctx, "held = null;", "release").error.is_none());
        ctx.collect_garbage_for_host();
        let first_new_node = host_state(ctx).doc.borrow().len();
        assert!(eval_source(
            ctx,
            r#"
            (function () {
                for (var i = 0; i < 300; i++) {
                    var parent = document.createElement('div');
                    parent.innerHTML = '<span></span><span></span>';
                    parent.firstChild.parentExpando = parent;
                    // Also leave a collection wrapper uninitialized. Its identity
                    // cache entry must not keep a detached tree alive.
                    var spans = parent.getElementsByTagName("span");
                    if (spans[1].nodeType !== 1) { throw new Error("missing span"); }
                    document.body.appendChild(parent);
                    parent.remove();
                }
            })();
        "#,
            "churn"
        )
        .error
        .is_none());
        let wrappers: Vec<_> = host_state(ctx)
            .node_wrappers
            .borrow()
            .iter()
            .filter(|(id, _)| id.0 >= first_new_node)
            .map(|(_, weak)| weak.clone())
            .collect();
        assert!(!wrappers.is_empty());
        ctx.collect_garbage_for_host();
        assert!(
            wrappers.iter().all(|weak| weak.upgrade().is_none()),
            "detached wrappers must not accumulate"
        );
    }

    #[test]
    fn session_keyboard_activates_buttons_unless_cancelled() {
        let doc = html::parse(r#"<body><button id="action" type="button">Option</button></body>"#);
        let (session, snapshot, outputs) = Session::new(
            doc,
            vec![r#"
            var action = document.getElementById("action"), events = [], cancel = "";
            for (const type of ["keydown", "keyup", "click"]) {
                action.addEventListener(type, e => {
                    events.push(type);
                    if (type === cancel) e.preventDefault();
                });
            }
        "#
            .into()],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert_eq!(outputs[0].error, None, "{outputs:?}");
        let id = find_by_id(&snapshot, snapshot.root(), "action").unwrap().0;
        let press = |key: &str, code: &str, setup: &str| {
            session.repl_eval(&format!("events=[];{setup}"));
            session.dispatch_key(id, key, code);
            session.repl_eval("events.join()").0
        };
        assert_eq!(press("Enter", "Enter", ""), "keydown,click,keyup");
        assert_eq!(press(" ", "Space", ""), "keydown,keyup,click");
        assert_eq!(press("Enter", "Enter", "cancel='keydown'"), "keydown,keyup");
        assert_eq!(press(" ", "Space", "cancel='keyup'"), "keydown,keyup");
        assert_eq!(
            press("Enter", "Enter", "cancel='';action.disabled=true"),
            "keydown,keyup"
        );
    }

    #[test]
    fn session_key_input_appends_and_fires_input_handler() {
        let doc = html::parse("<html><body><input id=f></body></html>");
        let (session, snapshot, outputs) = Session::new(
            doc,
            vec![r#"
                var i = document.getElementById('f');
                i.addEventListener('input', function () {
                    document.body.setAttribute('data-v', i.value);
                });
            "#
            .to_string()],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert_eq!(outputs[0].error, None, "{:?}", outputs[0]);

        let f = find_by_id(&snapshot, snapshot.root(), "f").expect("input node");
        let (_after, _c) = session.dispatch_key(f.0, "a", "KeyA");
        let (after, _c) = session.dispatch_key(f.0, "b", "KeyB");

        let input = find_by_id(&after, after.root(), "f").expect("input node");
        let dom::NodeData::Element(element) = &after.get(input).data else {
            panic!("input")
        };
        assert_eq!(element.current_value(), Some("ab"));
        assert_eq!(attr_of(&after, input, "value"), None);
        let body = find_by_tag(&after, after.root(), "body").expect("body node");
        assert_eq!(attr_of(&after, body, "data-v").as_deref(), Some("ab"));
    }

    #[test]
    fn session_key_backspace_drops_last_char() {
        let doc = html::parse("<input id=f value=hi>");
        let (session, snapshot, outputs) = Session::new(
            doc,
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs.is_empty() || outputs.iter().all(|o| o.error.is_none()));

        let f = find_by_id(&snapshot, snapshot.root(), "f").expect("input node");
        let (after, _c) = session.dispatch_key(f.0, "Backspace", "Backspace");
        let input = find_by_id(&after, after.root(), "f").expect("input node");
        let dom::NodeData::Element(element) = &after.get(input).data else {
            panic!("input")
        };
        assert_eq!(element.current_value(), Some("h"));
        assert_eq!(attr_of(&after, input, "value").as_deref(), Some("hi"));
    }

    #[test]
    fn session_toggle_checkbox_flips_checked_and_fires_change() {
        let doc = html::parse("<html><body><input id=c type=checkbox></body></html>");
        let (session, snapshot, outputs) = Session::new(
            doc,
            vec![r#"
                var c = document.getElementById('c');
                c.addEventListener('change', function () {
                    document.body.setAttribute('data-changed', c.checked ? 'on' : 'off');
                });
            "#
            .to_string()],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert_eq!(outputs[0].error, None, "{:?}", outputs[0]);

        let c = find_by_id(&snapshot, snapshot.root(), "c").expect("checkbox node");
        // Initially unchecked.
        assert!(attr_of(&snapshot, c, "checked").is_none());

        let (after, _console) = session.toggle_checkbox(c.0);
        let cb = find_by_id(&after, after.root(), "c").expect("checkbox node");
        assert!(
            attr_of(&after, cb, "checked").is_some(),
            "checkbox should be checked"
        );
        let body = find_by_tag(&after, after.root(), "body").expect("body node");
        assert_eq!(attr_of(&after, body, "data-changed").as_deref(), Some("on"));

        // Toggling again unchecks it (and the change handler sees the new state).
        let (after2, _c2) = session.toggle_checkbox(c.0);
        let cb2 = find_by_id(&after2, after2.root(), "c").expect("checkbox node");
        assert!(
            attr_of(&after2, cb2, "checked").is_none(),
            "checkbox should be unchecked"
        );
        let body2 = find_by_tag(&after2, after2.root(), "body").expect("body node");
        assert_eq!(
            attr_of(&after2, body2, "data-changed").as_deref(),
            Some("off")
        );
    }

    #[test]
    fn session_toggle_radio_unchecks_same_name_sibling() {
        let doc = html::parse(
            "<form>\
               <input id=a type=radio name=g checked>\
               <input id=b type=radio name=g>\
             </form>",
        );
        let (session, snapshot, outputs) = Session::new(
            doc,
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert!(outputs.iter().all(|o| o.error.is_none()));

        let a = find_by_id(&snapshot, snapshot.root(), "a").expect("radio a");
        let b = find_by_id(&snapshot, snapshot.root(), "b").expect("radio b");
        assert!(attr_of(&snapshot, a, "checked").is_some());
        assert!(attr_of(&snapshot, b, "checked").is_none());

        // Check b: a (same name) must become unchecked.
        let (after, _console) = session.toggle_checkbox(b.0);
        let aa = find_by_id(&after, after.root(), "a").expect("radio a");
        let bb = find_by_id(&after, after.root(), "b").expect("radio b");
        assert!(
            attr_of(&after, bb, "checked").is_some(),
            "b should be checked"
        );
        assert!(
            attr_of(&after, aa, "checked").is_none(),
            "a should be unchecked"
        );
    }

    #[test]
    fn session_hover_reaches_mouseover_listener() {
        let doc = html::parse("<html><body><div id=menu>menu</div></body></html>");
        let (session, snapshot, outputs) = Session::new(
            doc,
            vec![r#"
                var m = document.getElementById('menu');
                m.addEventListener('mouseover', function () {
                    document.body.setAttribute('data-hover', 'yes');
                });
            "#
            .to_string()],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert_eq!(outputs[0].error, None, "{:?}", outputs[0]);

        let menu = find_by_id(&snapshot, snapshot.root(), "menu").expect("menu node");
        let (after, _console) = session.dispatch_event(menu.0, "mouseover", 5.0, 5.0);
        let body = find_by_tag(&after, after.root(), "body").expect("body node");
        assert_eq!(attr_of(&after, body, "data-hover").as_deref(), Some("yes"));
    }

    #[test]
    fn session_nonbubbling_focus_does_not_reach_ancestor() {
        let doc = html::parse("<html><body><div id=wrap><input id=f></div></body></html>");
        let (session, snapshot, outputs) = Session::new(
            doc,
            vec![r#"
                var f = document.getElementById('f');
                f.addEventListener('focus', function () {
                    document.body.setAttribute('data-target', 'focused');
                });
                document.getElementById('wrap').addEventListener('focus', function () {
                    document.body.setAttribute('data-ancestor', 'reached');
                });
            "#
            .to_string()],
            Vec::new(),
            HashMap::new(),
            "https://example.com/",
            no_fetch(),
            no_request(),
            no_ws(),
            noop_cookie_get(),
            noop_cookie_set(),
            None,
        );
        assert_eq!(outputs[0].error, None, "{:?}", outputs[0]);

        let f = find_by_id(&snapshot, snapshot.root(), "f").expect("input node");
        let (after, _console) = session.fire_event_nonbubbling(f.0, "focus");
        let body = find_by_tag(&after, after.root(), "body").expect("body node");
        // The target's focus handler ran...
        assert_eq!(
            attr_of(&after, body, "data-target").as_deref(),
            Some("focused")
        );
        // ...but the ancestor's did NOT (focus does not bubble).
        assert_eq!(attr_of(&after, body, "data-ancestor").as_deref(), None);
    }

    // --- MutationObserver -------------------------------------------------------------------

    #[test]
    fn mutation_observer_childlist_fires_with_added_node() {
        // observe({childList:true}); append a child; the callback should run and see the addedNode.
        let (doc, _body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
                var target = document.body;
                var seenTag = "";
                var ran = 0;
                var mo = new MutationObserver(function (records) {
                    for (var i = 0; i < records.length; i++) {
                        var r = records[i];
                        if (r.type === "childList" && r.addedNodes.length) {
                            ran++;
                            seenTag = r.addedNodes[0].tagName;
                        }
                    }
                    document.body.setAttribute("data-mo-ran", String(ran));
                    document.body.setAttribute("data-mo-tag", seenTag);
                });
                mo.observe(target, { childList: true });
                var el = document.createElement("span");
                target.appendChild(el);
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        let body = find_by_tag(&doc, doc.root(), "body").expect("body");
        // Callback fired exactly once with the appended <span> in addedNodes.
        assert_eq!(attr_of(&doc, body, "data-mo-ran").as_deref(), Some("1"));
        assert_eq!(attr_of(&doc, body, "data-mo-tag").as_deref(), Some("SPAN"));
    }

    #[test]
    fn mutation_observer_attributes_with_old_value() {
        // observe({attributes:true, attributeOldValue:true}); change an attr; the callback should
        // see the attributeName and the captured oldValue.
        let (mut doc, body) = doc_with_body("");
        // Give body an initial attribute so the change has an old value.
        if let dom::NodeData::Element(e) = &mut doc.get_mut(body).data {
            e.attrs.insert("data-x".to_string(), "old".to_string());
        }
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
                var target = document.body;
                var captured = false;
                var mo = new MutationObserver(function (records) {
                    if (captured) { return; }
                    var r = records[0];
                    if (r.attributeName !== "data-x") { return; }
                    captured = true;
                    document.body.setAttribute("data-name", r.attributeName);
                    document.body.setAttribute("data-old", r.oldValue == null ? "<null>" : r.oldValue);
                });
                mo.observe(target, { attributes: true, attributeOldValue: true });
                target.setAttribute("data-x", "new");
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        let body = find_by_tag(&doc, doc.root(), "body").expect("body");
        assert_eq!(attr_of(&doc, body, "data-x").as_deref(), Some("new"));
        assert_eq!(attr_of(&doc, body, "data-name").as_deref(), Some("data-x"));
        assert_eq!(attr_of(&doc, body, "data-old").as_deref(), Some("old"));
    }

    #[test]
    fn mutation_observer_disconnect_stops_delivery_and_gate() {
        // After disconnect(), subsequent mutations must NOT invoke the callback.
        let (doc, _body) = doc_with_body("");
        let (doc, out) = run_with_dom(
            doc,
            vec![r#"
                var runs = 0;
                var mo = new MutationObserver(function () { runs++; });
                mo.observe(document.body, { childList: true });
                mo.disconnect();
                document.body.appendChild(document.createElement("span"));
                // Deliver any queued mutations synchronously via a microtask drain happens at end;
                // record the count on an attribute so we can read it post-drain.
                document.body.setAttribute("data-runs", String(runs));
            "#
            .to_string()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        let body = find_by_tag(&doc, doc.root(), "body").expect("body");
        assert_eq!(attr_of(&doc, body, "data-runs").as_deref(), Some("0"));
    }

    // ---- Node mutation method cluster (cloneNode / textContent / ChildNode / ParentNode) --------

    #[test]
    fn clone_node_deep_copies_attrs_and_children_and_is_detached() {
        let out = env_eval(
            "https://example.com/",
            "var d = document.createElement('div'); d.setAttribute('class', 'a b'); d.id = 'x'; \
             var s = document.createElement('span'); s.textContent = 'hi'; d.appendChild(s); \
             var deep = d.cloneNode(true); \
             var shallow = d.cloneNode(false); \
             [deep === d, deep.parentNode === null, deep.getAttribute('class'), deep.id, \
              deep.childNodes.length, deep.childNodes[0].tagName, deep.textContent, \
              shallow.childNodes.length, shallow.getAttribute('class'), \
              deep instanceof HTMLDivElement].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(
            out.value.as_deref(),
            Some("false|true|a b|x|1|SPAN|hi|0|a b|true")
        );
    }

    #[test]
    fn node_text_content_accessor_uses_the_receiver() {
        let (doc, _) = doc_with_body("");
        let (_, out) = run_with_dom(
            doc,
            vec![r#"
            const {get, set} = Object.getOwnPropertyDescriptor(Node.prototype, 'textContent');
            class Label extends HTMLElement {
                set textContent(s) { set.call(this, 'label=' + s); }
            }
            customElements.define('x-label', Label);
            const el = document.createElement('x-label');
            el.textContent = 'hello';
            const results = [get.call(el)];
            const text = el.firstChild;
            const range = document.createRange();
            range.setStart(text, 3);
            set.call(text, 'abc');
            results.push(get.call(el), range.startOffset);
            set.call(el, null);
            results.push(el.childNodes.length);
            const t = document.createElement('template');
            set.call(t.content, 'fragment');
            results.push(t.content.textContent, get.call(document) === null);
            try { get.call({}); } catch (e) { results.push(e.name); }
            results.join('|')
        "#
            .into()],
            "https://example.com/",
        );
        assert_eq!(out[0].error, None, "{:?}", out[0]);
        assert_eq!(
            out[0].value.as_deref(),
            Some("label=hello|abc|0|0|fragment|true|TypeError")
        );
    }

    #[test]
    fn text_content_get_and_set() {
        let out = env_eval(
            "https://example.com/",
            "var d = document.createElement('div'); \
             d.appendChild(document.createTextNode('foo')); \
             var b = document.createElement('b'); b.appendChild(document.createTextNode('bar')); \
             d.appendChild(b); \
             var got = d.textContent; \
             d.textContent = 'replaced'; \
             var afterChildren = d.childNodes.length; \
             var afterText = d.childNodes[0].nodeType; \
             var replacedText = d.textContent; \
             d.textContent = ''; \
             var c = document.createComment('cmt'); \
             [got, replacedText, afterChildren, afterText, d.childNodes.length, \
              c.textContent, document.textContent].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        // doc.textContent is null per spec; empty set removes children (length 0).
        assert_eq!(out.value.as_deref(), Some("foobar|replaced|1|3|0|cmt|"));
    }

    #[test]
    fn child_before_inserts_strings_and_nodes() {
        let out = env_eval(
            "https://example.com/",
            "var p = document.createElement('p'); \
             var mid = document.createElement('mid'); p.appendChild(mid); \
             var other = document.createElement('o'); \
             mid.before('x', other); \
             [p.childNodes.length, p.childNodes[0].nodeType, p.childNodes[0].textContent, \
              p.childNodes[1].tagName, p.childNodes[2].tagName].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("3|3|x|O|MID"));
    }

    #[test]
    fn replace_with_fragment() {
        let out = env_eval(
            "https://example.com/",
            "var p = document.createElement('p'); \
             var old = document.createElement('old'); p.appendChild(old); \
             var f = document.createDocumentFragment(); \
             f.appendChild(document.createElement('a')); \
             f.appendChild(document.createElement('b')); \
             old.replaceWith(f); \
             [p.childNodes.length, p.childNodes[0].tagName, p.childNodes[1].tagName, \
              old.parentNode === null].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("2|A|B|true"));
    }

    #[test]
    fn replace_children_replaces_all() {
        let out = env_eval(
            "https://example.com/",
            "var p = document.createElement('p'); \
             p.appendChild(document.createElement('keep1')); \
             p.appendChild(document.createElement('keep2')); \
             var a = document.createElement('a'); var b = document.createElement('b'); \
             p.replaceChildren(a, b, 'tail'); \
             [p.childNodes.length, p.childNodes[0].tagName, p.childNodes[1].tagName, \
              p.childNodes[2].textContent].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("3|A|B|tail"));
    }

    #[test]
    fn mutation_errors_follow_dom_validation_order() {
        let out = env_eval(
            "https://example.com/",
            r#"
            const p = document.createElement("p");
            const stranger = document.createElement("div");
            const t = document.createTextNode("");
            const dt = document.implementation.createDocumentType("html", "", "");
            const d = document.implementation.createHTMLDocument();
            const a = document.createElement("a");
            a.appendChild(p);
            function error(f) { try { f(); } catch(e) { return e.name; } }
            [
              error(() => p.insertBefore(d, stranger)),
              error(() => p.insertBefore(dt, stranger)),
              error(() => t.replaceChild(p, stranger)),
              error(() => p.replaceChild(a, stranger)),
              error(() => p.replaceChild(p, stranger)),
              error(() => p.replaceChild(dt, stranger)),
              p.parentNode === a && !p.firstChild && !stranger.parentNode
            ].join("|")
        "#,
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("NotFoundError|NotFoundError|HierarchyRequestError|HierarchyRequestError|HierarchyRequestError|NotFoundError|true"));
    }

    #[test]
    fn insert_before_throws_not_found_for_non_child_ref() {
        let out = env_eval(
            "https://example.com/",
            "var p = document.createElement('p'); \
             var n = document.createElement('n'); \
             var stranger = document.createElement('s'); \
             var name = ''; var code = -1; \
             try { p.insertBefore(n, stranger); } catch (e) { name = e.name; code = e.code; } \
             [name, code].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("NotFoundError|8"));
    }

    #[test]
    fn page_globals_cannot_shadow_host_network_primitives() {
        // Writing __request/__fetch/__startFetch/__pageURL on globalThis must not affect the
        // browser's own transport or relative-URL resolution (they use host storage + page_url).
        let entry = "https://x/app.js".to_string();
        let mut modules = std::collections::HashMap::new();
        modules.insert(
            entry.clone(),
            r#"
            globalThis.__request = () => "spoof";
            globalThis.__fetch = () => "spoof";
            globalThis.__startFetch = () => 1;
            globalThis.__pageURL = "https://evil.test/";
            fetch("relative.json").then(r => r.text()).then(t => console.log("got:" + t));
        "#
            .to_string(),
        );

        let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let rec = seen.clone();
        let request_fetcher: crate::RequestFetcher = Arc::new(move |_m, u, _b, _h| {
            rec.lock().unwrap().push(u.to_string());
            Some(
                r#"{"ok":true,"status":200,"statusText":"OK","url":"https://x/relative.json","contentType":"text/plain","body":"real"}"#
                    .into(),
            )
        });

        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_modules(
            doc,
            "https://x/",
            vec![entry],
            modules,
            no_fetch(),
            request_fetcher,
            noop_cookie_get(),
            noop_cookie_set(),
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert!(
            console.iter().any(|l| l == "got:real"),
            "console was {console:?}"
        );
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            &["https://x/relative.json".to_string()],
            "page-spoofed base or primitive was used"
        );
    }

    #[test]
    fn internal_host_primitives_are_not_on_the_page_global() {
        let (doc, _) = doc_with_body("");
        let (_doc, out) = run_with_dom(
            doc,
            vec![r#"
            console.log(JSON.stringify(Object.getOwnPropertyNames(globalThis).filter(k => k.startsWith("__")).sort()));
            console.log(typeof globalThis.__fetch, typeof globalThis.__request, typeof globalThis.__startFetch);
        "#
            .into()],
            "https://example.test/",
        );
        let console = all_console(&out);
        assert!(out.iter().all(|o| o.error.is_none()), "errors: {out:?}");
        assert_eq!(
            console.first().map(String::as_str),
            Some("[]"),
            "console was {console:?}"
        );
        assert_eq!(
            console.get(1).map(String::as_str),
            Some("undefined undefined undefined"),
            "console was {console:?}"
        );
    }

    #[test]
    fn append_child_ancestor_throws_hierarchy_request() {
        let out = env_eval(
            "https://example.com/",
            "var a = document.createElement('a'); \
             var b = document.createElement('b'); a.appendChild(b); \
             var name = ''; var code = -1; \
             try { b.appendChild(a); } catch (e) { name = e.name; code = e.code; } \
             [name, code].join('|')",
        );
        assert_eq!(out.error, None, "{out:?}");
        assert_eq!(out.value.as_deref(), Some("HierarchyRequestError|3"));
    }
}
