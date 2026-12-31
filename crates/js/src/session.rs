use crate::*;
use environment::{call, global, invoke, object};
use Value::Num;

mod webdriver;
pub use webdriver::{WebDriverCommand, WebDriverRead};
mod shadow;
pub(crate) use shadow::webdriver_handles;
pub use shadow::{WebDriverShadow, WebDriverShadowError};

// Only owned inputs cross the thread boundary. Lumen values are created and
// consumed on the runtime thread.
type Operation = Box<dyn FnOnce(&mut Ctx) -> Result<Value, Value> + Send>;

#[derive(Debug)]
pub enum WebDriverClearError {
    NoSuchWindow,
    NoSuchElement,
    StaleElement,
    InvalidState,
    NotInteractable,
    Script(String),
}

/// A navigation response and its optional parse, paired before crossing threads.
pub struct LinkedStyle {
    pub node: dom::NodeId,
    pub url: String,
    pub mime: String,
    pub text: Arc<str>,
    pub parsed: Option<css::Stylesheet>,
}

/// An engine-owned straight RGBA8 frame. A layout snapshot shares its
/// storage with paint, without copying unrelated images on every tick.
pub trait ImagePixels: Send + Sync {
    fn rgba(&self) -> (&[u8], u32, u32);
    fn svg_texture_size(&self, _dimensions: [Option<u32>; 2]) -> Option<[u32; 2]> {
        None
    }
    fn rasterize_svg(&self, _width: u32, _height: u32) -> Option<Vec<u8>> {
        None
    }
}

pub type VideoFrames = HashMap<dom::NodeId, Option<(ImageReadback, u32, u32)>>;

pub enum ImageReadback {
    Clean(std::sync::Arc<dyn ImagePixels>),
    Restricted,
}

/// Geometry from one layout pass, shared by initial script execution and later renders.
#[derive(Default)]
pub struct LayoutSnapshot {
    pub image_readbacks: HashMap<usize, ImageReadback>,
    pub failed_images: std::collections::HashSet<usize>,
    /// Navigation stylesheet responses for the initial script cascade.
    pub linked_styles: Vec<LinkedStyle>,
    /// Image constructor requests processed by this render, including failures.
    pub image_requests: Vec<(dom::NodeId, u64)>,
    pub paddings: HashMap<usize, [f32; 4]>,
    pub grid_tracks: HashMap<usize, [layout::UsedGridAxis; 2]>,
    pub hit_regions: layout::HitRegions,
    /// Element translations already applied to descendant rects, in CSS pixels.
    pub applied_scroll: HashMap<usize, (f32, f32)>,
    pub flow_ends: HashMap<usize, (f32, f32, [bool; 2])>,
    pub inline_fragments: HashMap<usize, Vec<layout::Rect>>,
    /// `(node_id, x, y, width, height)` per laid-out node, CSS px, document-absolute.
    pub rects: Vec<(usize, f32, f32, f32, f32)>,
    /// `(node_id, natural_width, natural_height)` per decoded `<img>`, CSS px. Backs
    /// `img.naturalWidth`/`naturalHeight`.
    pub naturals: Vec<(usize, f32, f32)>,
    pub vector_sizes: HashMap<dom::NodeId, layout::VectorSize>,
    pub generated_sizes: HashMap<layout::BoxOrigin, (f32, f32)>,
    pub animation_samples: HashMap<style::AnimationTarget, style::AnimationSample>,
    /// `(node_id, top, right, bottom, left)` per positioned box: the CSSOM *used* inset values
    /// in CSS px. Backs `getComputedStyle(el).top` etc. when the element has a box.
    pub insets: Vec<(usize, f32, f32, f32, f32)>,
    /// `(node_id, top, right, bottom, left)` per box: the CSSOM *used* margin values in CSS px.
    /// Backs `getComputedStyle(el).margin*` so resolved `auto` margins report their used value.
    pub margins: Vec<(usize, f32, f32, f32, f32)>,
    pub scroll_x_css: f32,
    pub doc_width_css: f32,
    /// Vertical scroll offset in CSS px (subtracted to make rects viewport-relative).
    pub scroll_y_css: f32,
    /// Full document content height in CSS px (reported as documentElement/body scrollHeight).
    pub doc_height_css: f32,
}
impl LayoutSnapshot {
    fn seed_links(&mut self, state: &HostState) {
        for link in self.linked_styles.drain(..) {
            state.linked_css.borrow_mut().seed_link(link);
        }
    }

    fn install(mut self, state: &HostState) {
        self.seed_links(state);
        *state.image_readbacks.borrow_mut() = self.image_readbacks;
        *state.failed_images.borrow_mut() = self.failed_images;
        *state.flow_ends.borrow_mut() = self.flow_ends;
        *state.inline_fragments.borrow_mut() = self.inline_fragments;
        *state.used_paddings.borrow_mut() = self.paddings;
        *state.grid_tracks.borrow_mut() = self.grid_tracks;
        *state.hit_regions.borrow_mut() = self.hit_regions;
        *state.applied_scroll.borrow_mut() = self.applied_scroll;
        {
            state.scroll_extents.borrow_mut().clear();
            let mut map = state.layout_rects.borrow_mut();
            map.clear();
            for (id, x, y, w, h) in self.rects {
                map.insert(id, (x, y, w, h));
            }
        }
        {
            let mut ins = state.used_insets.borrow_mut();
            ins.clear();
            for (id, t, r, b, l) in self.insets {
                ins.insert(id, (t, r, b, l));
            }
        }
        {
            let mut mar = state.used_margins.borrow_mut();
            mar.clear();
            for (id, t, r, b, l) in self.margins {
                mar.insert(id, (t, r, b, l));
            }
        }
        {
            *state.vector_sizes.borrow_mut() = self.vector_sizes;
            *state.generated_sizes.borrow_mut() = self.generated_sizes;
            *state.animation_samples.borrow_mut() = self.animation_samples;
            let mut nat = state.image_natural.borrow_mut();
            nat.clear();
            for (id, w, h) in self.naturals {
                nat.insert(id, (w, h));
            }
        }
        state.viewport_scroll_x.set(self.scroll_x_css);
        state.doc_width.set(self.doc_width_css);
        state.viewport_scroll_y.set(self.scroll_y_css);
        state.doc_height.set(self.doc_height_css);
        // The engine's rects reflect the current DOM: mark layout clean so reads don't re-lay-out
        // in-Session until the next script mutation bumps dom_version.
        state.rects_dom_version.set(state.dom_version.get());
    }
}

/// Desktop keystrokes include both transitions. Remote input can hold keys
/// across commands while other sources dispatch intervening actions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeyAction {
    #[default]
    Press,
    Down,
    Up,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct KeyInput {
    pub action: KeyAction,
    pub location: u8,
    pub repeat: bool,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

impl KeyInput {
    pub fn is_character(value: &str) -> bool {
        use unicode_segmentation::UnicodeSegmentation;
        value.graphemes(true).take(2).count() == 1
    }
}

/// Commands sent to the session's runtime thread. Each variant that produces a result carries a
/// one-shot reply channel (a fresh `mpsc` per call) so callers block on exactly their own answer.
pub(crate) enum SessionCmd {
    /// Dispatch a synthetic bubbling event to a node, drain the loop, reply with snapshot + console.
    Dispatch {
        frame: Option<u64>,
        node_id: usize,
        kind: String,
        x: f64,
        y: f64,
        modifiers: KeyInput,
        wheel: Option<(f64, f64)>,
        reply: std::sync::mpsc::Sender<(dom::Document, Vec<String>, bool)>,
    },
    /// Deliver a key press to a node (keydown → value mutation + input → keyup), drain the loop,
    /// reply with snapshot + console.
    Key {
        node_id: usize,
        key: String,
        code: String,
        input: KeyInput,
        reply: std::sync::mpsc::Sender<(dom::Document, Vec<String>, bool)>,
    },
    /// Run a host operation or console evaluation and drain the event loop.
    Run {
        operation: Operation,
        reply: std::sync::mpsc::Sender<(EvalOutput, dom::Document, Vec<String>)>,
    },
    /// Run due timers / microtasks; reply `Some(snapshot, console)` if work ran, else `None`.
    Tick {
        reply: std::sync::mpsc::Sender<Option<(dom::Document, Vec<String>)>>,
    },
    /// Push the engine's freshly-laid-out element rects (CSS px, document-absolute, top-origin)
    /// onto `HostState` so `getBoundingClientRect()` / `offsetWidth` / `scrollHeight` etc. can read
    /// real geometry. Fire-and-forget: no reply (the engine does not block on this).
    SetVideoFrames(VideoFrames),
    SetRects(Box<LayoutSnapshot>),
    SetScrollRects {
        geometry: layout::ClientRects,
        hit_regions: layout::HitRegions,
        scroll_y_css: f32,
    },
    /// Cached document rects remain valid when only the viewport moves.
    SetViewportScroll(f32, f32),
    /// Push the engine's freshly-rasterized canvas/image pixels onto `HostState` so `getImageData`
    /// can read real RGBA. Fire-and-forget: no reply. `(node_id, width, height, rgba8)` per source.
    SetCanvasPixels {
        pixels: Vec<(usize, u32, u32, Vec<u8>)>,
    },
    FramePixels {
        updates: Vec<crate::FramePixels>,
    },
    FrameSnapshots {
        reply: std::sync::mpsc::Sender<Vec<crate::FrameSnapshot>>,
    },
    WebDriverShadow {
        frame: Option<u64>,
        command: WebDriverShadow,
        reply: std::sync::mpsc::Sender<Result<u64, WebDriverShadowError>>,
    },
    WebDriverFrame {
        parent: Option<u64>,
        target: WebDriverFrame,
        reply: std::sync::mpsc::Sender<Result<u64, WebDriverFrameError>>,
    },
    WebDriverFirstRect {
        frame: Option<u64>,
        handle: usize,
        reply: std::sync::mpsc::Sender<Option<layout::Rect>>,
    },
    Inspect {
        operation: Operation,
        reply: std::sync::mpsc::Sender<String>,
    },
    /// Stop the loop; the engine is torn down on the thread it lives on.
    Stop(Option<std::sync::mpsc::Sender<()>>),
}

/// A persistent JS runtime bound to one page. The Lumen engine + realm live for the whole session
/// on a dedicated thread; [`dispatch_event`](Session::dispatch_event) and [`tick`](Session::tick)
/// post commands to that thread and block on the reply, returning a fresh DOM snapshot each time.
/// The session keeps mutating the live document; callers render the returned clone.
/// Per-tab runtime stats, sampled on the session thread and read lock-free by the engine/UI (for the
/// tab tooltip). `heap_bytes` is the allocated JS bytes when available; `cpu_ns` is cumulative time spent actively
/// running JS on this tab's thread — a CPU proxy, since the thread is otherwise blocked on `recv`.
#[derive(Default)]
pub struct TabStats {
    pub heap_bytes: AtomicU64,
    pub cpu_ns: AtomicU64,
}

pub struct Session {
    prompt: Option<ScriptPrompt>,
    execution: ExecutionControl,
    last_snapshot: std::sync::Mutex<dom::Document>,
    tx: std::sync::mpsc::Sender<SessionCmd>,
    handle: Option<std::thread::JoinHandle<()>>,
    stats: Arc<TabStats>,
}

// Lumen objects never leave the thread that allocated them. A spare runs
// only browser-owned code, accepts a single navigation, then becomes its
// ordinary session thread. It never returns to the spare state.
type StartSession = Box<dyn FnOnce(Option<Engine>) + Send>;
pub(crate) struct Spare {
    tx: Sender<StartSession>,
    pub(crate) handle: std::thread::JoinHandle<()>,
}

fn session_builder() -> std::thread::Builder {
    std::thread::Builder::new()
        .name("js-session".into())
        .stack_size(256 * 1024 * 1024)
}

impl Spare {
    pub(crate) fn prepare() -> Option<Self> {
        let (tx, rx) = std::sync::mpsc::channel::<StartSession>();
        let handle = session_builder()
            .spawn(move || {
                // No network, cookies, document contents, or tab settings are
                // available during construction. A failed preparation falls back
                // to the ordinary cold path, even if a job has already arrived.
                let prepared = std::panic::catch_unwind(|| {
                    let execution = ExecutionControl::default();
                    let _guard = execution.enter(execution_budget());
                    let mut engine = controlled_engine(&execution);
                    install_host_state(
                        engine.ctx(),
                        HostState::new(Rc::new(RefCell::new(dom::Document::new()))),
                    );
                    prepare_environment(engine.ctx(), "about:blank").ok()?;
                    Some(engine)
                })
                .ok()
                .flatten();
                if let Ok(start) = rx.recv_timeout(std::time::Duration::from_secs(30)) {
                    start(prepared);
                }
            })
            .ok()?;
        Some(Self { tx, handle })
    }
    fn launch(
        spare: Option<Self>,
        start: StartSession,
    ) -> std::io::Result<std::thread::JoinHandle<()>> {
        let start = if let Some(worker) = spare {
            match worker.tx.send(start) {
                Ok(()) => return Ok(worker.handle),
                Err(error) => error.0,
            }
        } else {
            start
        };
        session_builder().spawn(move || start(None))
    }
}

impl Session {
    fn receive<T>(
        &self,
        rx: &std::sync::mpsc::Receiver<T>,
        grace_secs: u64,
    ) -> Result<T, std::sync::mpsc::RecvTimeoutError> {
        execution::receive(
            rx,
            &self.execution,
            self.prompt.as_ref(),
            execution_budget(),
            std::time::Duration::from_secs(grace_secs),
        )
    }

    pub fn set_frame_pixels(&self, updates: Vec<crate::FramePixels>) {
        let _ = self.tx.send(SessionCmd::FramePixels { updates });
    }

    pub fn frame_snapshots(&self) -> Vec<crate::FrameSnapshot> {
        let (tx, rx) = std::sync::mpsc::channel();
        if self
            .tx
            .send(SessionCmd::FrameSnapshots { reply: tx })
            .is_err()
        {
            return Vec::new();
        }
        self.receive(&rx, 0).unwrap_or_default()
    }

    // Rendering queries must not advance timers, mutate the page, or drain future animation frames.
    fn inspect(
        &self,
        operation: impl FnOnce(&mut Ctx) -> Result<Value, Value> + Send + 'static,
    ) -> String {
        let (tx, rx) = std::sync::mpsc::channel();
        if self
            .tx
            .send(SessionCmd::Inspect {
                operation: Box::new(operation),
                reply: tx,
            })
            .is_err()
        {
            return String::new();
        }
        self.receive(&rx, 0).unwrap_or_default()
    }

    pub fn document_url(&self) -> String {
        self.inspect(|ctx| Ok(Value::str(environment::location::document_url(ctx))))
    }

    /// Read the lifecycle phase without running page code or taking a DOM snapshot.
    pub fn document_ready_state(&self) -> String {
        self.inspect(environment::lifecycle::document_ready_state)
    }

    pub fn execution_stopped(&self) -> bool {
        self.execution.is_cancelled()
    }
    fn snapshot(&self) -> dom::Document {
        self.last_snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    fn remember(&self, doc: &dom::Document) {
        *self.last_snapshot.lock().unwrap_or_else(|e| e.into_inner()) = doc.clone();
    }
    fn stopped_output(&self) -> (EvalOutput, dom::Document, Vec<String>) {
        (
            EvalOutput {
                error: Some(EXECUTION_STOPPED.to_string()),
                ..EvalOutput::default()
            },
            self.snapshot(),
            Vec::new(),
        )
    }
    /// Allocated JS bytes; currently zero because Lumen does not expose this measurement.
    pub fn heap_bytes(&self) -> u64 {
        self.stats.heap_bytes.load(Ordering::Relaxed)
    }
    /// Cumulative active JS time on this tab's thread (ns); the UI samples deltas to show a CPU %.
    pub fn cpu_ns(&self) -> u64 {
        self.stats.cpu_ns.load(Ordering::Relaxed)
    }
}

impl Session {
    /// Spawn the runtime thread, create the engine + context, install the browser environment, run
    /// the initial classic `scripts` in order then the module graph (`entries` + `modules`, via
    /// `fetcher`), drain once, and return the session plus the initial DOM snapshot + per-source
    /// [`EvalOutput`]s (one per classic script, then one per module entry — matching the order
    /// `run_with_dom`/`run_modules` would produce).
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    pub fn new(
        doc: dom::Document,
        scripts: Vec<String>,
        entries: Vec<String>,
        modules: impl Into<ModuleSources>,
        url: &str,
        fetcher: Box<dyn Fn(&str) -> Option<(String, String)> + Send>,
        request_fetcher: crate::RequestFetcher,
        ws_connector: WsConnector,
        cookie_getter: Arc<dyn Fn(&str) -> String + Send + Sync>,
        cookie_setter: Arc<dyn Fn(&str, &str) -> bool + Send + Sync>,
        // Layout rects to seed into HostState BEFORE the page's scripts run, so synchronous
        // layout-dependent reads during load see real geometry.
        initial_rects: Option<LayoutSnapshot>,
    ) -> (Session, dom::Document, Vec<EvalOutput>) {
        Self::new_with_script_nodes(
            doc,
            scripts.into_iter().map(|source| (None, source)).collect(),
            entries,
            modules,
            url,
            fetcher,
            request_fetcher,
            ws_connector,
            cookie_getter,
            cookie_setter,
            initial_rects,
        )
    }

    /// As `new`, retaining parser script nodes for currentScript and document.write.
    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    pub fn new_with_script_nodes(
        doc: dom::Document,
        scripts: Vec<(Option<usize>, String)>,
        entries: Vec<String>,
        modules: impl Into<ModuleSources>,
        url: &str,
        fetcher: Box<dyn Fn(&str) -> Option<(String, String)> + Send>,
        request_fetcher: crate::RequestFetcher,
        ws_connector: WsConnector,
        cookie_getter: Arc<dyn Fn(&str) -> String + Send + Sync>,
        cookie_setter: Arc<dyn Fn(&str, &str) -> bool + Send + Sync>,
        // Layout rects to seed into HostState BEFORE the page's scripts run, so synchronous
        // layout-dependent reads during load see real geometry. `(rects, naturals, insets,
        // margins, scroll_y_css, doc_height_css)` (CSS px). `None` to seed nothing.
        initial_rects: Option<LayoutSnapshot>,
    ) -> (Session, dom::Document, Vec<EvalOutput>) {
        Self::start_with_callback(
            doc,
            scripts,
            entries,
            modules,
            url,
            fetcher,
            request_fetcher,
            ws_connector,
            cookie_getter,
            cookie_setter,
            initial_rects,
            || {},
        )
    }

    /// Let the owner paint the parsed document while the script thread works
    /// on its own copy-on-write snapshot.
    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    pub fn start_with_callback(
        doc: dom::Document,
        scripts: Vec<(Option<usize>, String)>,
        entries: Vec<String>,
        modules: impl Into<ModuleSources>,
        url: &str,
        fetcher: Box<dyn Fn(&str) -> Option<(String, String)> + Send>,
        request_fetcher: crate::RequestFetcher,
        ws_connector: WsConnector,
        cookie_getter: Arc<dyn Fn(&str) -> String + Send + Sync>,
        cookie_setter: Arc<dyn Fn(&str, &str) -> bool + Send + Sync>,
        // Layout rects to seed into HostState BEFORE the page's scripts run, so synchronous
        // layout-dependent reads during load see real geometry. `(rects, naturals, insets,
        // margins, scroll_y_css, doc_height_css)` (CSS px). `None` to seed nothing.
        initial_rects: Option<LayoutSnapshot>,
        on_started: impl FnOnce(),
    ) -> (Session, dom::Document, Vec<EvalOutput>) {
        let url = url.to_string();
        let modules = modules.into();
        let fallback = doc.clone();
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<SessionCmd>();
        // One-shot channel for the initial snapshot + per-source outputs.
        let (init_tx, init_rx) = std::sync::mpsc::channel::<(dom::Document, Vec<EvalOutput>)>();
        let stats = Arc::new(TabStats::default());
        let stats_thread = stats.clone();

        let host_context = HostContext::current();
        let prompt = host_context.script_prompt();
        let execution = host_context.new_execution();
        let thread_execution = execution.clone();
        let selectors = initial_rects
            .as_ref()
            .and_then(|_| style::SelectorSnapshot::capture());
        let spawn = Spare::launch(
            host_context.take_spare(),
            Box::new(move |prepared| {
                let _host = host_context.enter();
                // Catch any panic so it never crosses the thread boundary; on panic the init
                // channel is dropped and the caller falls back to an empty snapshot.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    if let Some(snapshot) = selectors {
                        snapshot.install();
                    }
                    session_thread_main(
                        prepared,
                        doc,
                        scripts,
                        entries,
                        modules,
                        url,
                        fetcher,
                        request_fetcher,
                        ws_connector,
                        cookie_getter,
                        cookie_setter,
                        init_tx,
                        cmd_rx,
                        initial_rects,
                        stats_thread,
                        thread_execution,
                    );
                }));
            }),
        );

        let handle = match spawn {
            Ok(h) => h,
            Err(e) => {
                return (
                    Session {
                        prompt,
                        execution,
                        last_snapshot: std::sync::Mutex::new(fallback.clone()),
                        tx: cmd_tx,
                        handle: None,
                        stats,
                    },
                    fallback,
                    vec![EvalOutput {
                        value: None,
                        console: Vec::new(),
                        error: Some(format!("could not start JS session thread: {e}")),
                    }],
                );
            }
        };

        on_started();
        // Block (bounded) for the initial load to finish. On timeout/panic, render the pre-script
        // DOM — matching the existing channel-timeout fallback in run_with_dom/run_modules.
        let (snapshot, outputs) = match execution::receive(
            &init_rx,
            &execution,
            prompt.as_ref(),
            execution_budget(),
            std::time::Duration::from_secs(2),
        ) {
            Ok(result) => result,
            Err(_) => {
                execution.cancel();
                (
                    fallback,
                    vec![EvalOutput {
                        value: None,
                        console: Vec::new(),
                        error: Some(EXECUTION_STOPPED.to_string()),
                    }],
                )
            }
        };

        (
            Session {
                prompt,
                execution,
                last_snapshot: std::sync::Mutex::new(snapshot.clone()),
                tx: cmd_tx,
                handle: Some(handle),
                stats,
            },
            snapshot,
            outputs,
        )
    }

    /// Dispatch a synthetic bubbling event to `node_id`, drain the event loop, and return a fresh
    /// DOM snapshot + the console lines produced during this operation. Synchronous (blocks on the
    /// reply): callers invoke this from their load/UI thread. Returns an empty snapshot/console if
    /// the session thread is gone.
    pub fn dispatch_event(
        &self,
        node_id: usize,
        kind: &str,
        client_x: f64,
        client_y: f64,
    ) -> (dom::Document, Vec<String>) {
        self.dispatch_mouse_in(None, node_id, kind, client_x, client_y)
    }

    /// Dispatch to the page or to the live frame matching a rendered generation.
    pub fn dispatch_mouse_in(
        &self,
        frame: Option<u64>,
        node_id: usize,
        kind: &str,
        client_x: f64,
        client_y: f64,
    ) -> (dom::Document, Vec<String>) {
        let (doc, lines, _) =
            self.dispatch_mouse_with_default(frame, node_id, kind, client_x, client_y);
        (doc, lines)
    }

    /// The final flag indicates whether the mouse default action may run.
    pub fn dispatch_mouse_with_default(
        &self,
        frame: Option<u64>,
        node_id: usize,
        kind: &str,
        client_x: f64,
        client_y: f64,
    ) -> (dom::Document, Vec<String>, bool) {
        self.dispatch_modified_mouse(
            frame,
            node_id,
            kind,
            (client_x, client_y),
            KeyInput::default(),
        )
    }

    pub fn dispatch_modified_mouse(
        &self,
        frame: Option<u64>,
        node_id: usize,
        kind: &str,
        (client_x, client_y): (f64, f64),
        modifiers: KeyInput,
    ) -> (dom::Document, Vec<String>, bool) {
        self.dispatch_pointer(frame, node_id, kind, (client_x, client_y), modifiers, None)
    }

    pub fn dispatch_wheel(
        &self,
        frame: Option<u64>,
        node_id: usize,
        position: (f64, f64),
        delta: (f64, f64),
    ) -> (dom::Document, Vec<String>, bool) {
        self.dispatch_pointer(
            frame,
            node_id,
            "wheel",
            position,
            KeyInput::default(),
            Some(delta),
        )
    }

    fn dispatch_pointer(
        &self,
        frame: Option<u64>,
        node_id: usize,
        kind: &str,
        (client_x, client_y): (f64, f64),
        modifiers: KeyInput,
        wheel: Option<(f64, f64)>,
    ) -> (dom::Document, Vec<String>, bool) {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let cmd = SessionCmd::Dispatch {
            wheel,
            modifiers,
            frame,
            node_id,
            kind: kind.to_string(),
            x: client_x,
            y: client_y,
            reply: reply_tx,
        };
        if self.tx.send(cmd).is_ok() {
            if let Ok(result) = self.receive(&reply_rx, 2) {
                self.remember(&result.0);
                return result;
            }
            self.execution.cancel();
        }
        (self.snapshot(), vec![EXECUTION_STOPPED.to_string()], false)
    }

    /// Deliver a key press to `node_id`: fires `keydown`, mutates the focused text field's value
    /// (firing `input`) unless `keydown` was default-prevented, then fires `keyup`. Drains the
    /// event loop and returns a fresh DOM snapshot + console. Synchronous (blocks on the reply).
    pub fn dispatch_key(
        &self,
        node_id: usize,
        key: &str,
        code: &str,
    ) -> (dom::Document, Vec<String>) {
        let (doc, console, _) = self.dispatch_key_with_shift(node_id, key, code, false);
        (doc, console)
    }

    /// The last result signals that Tab reached the document boundary.
    pub fn dispatch_key_with_shift(
        &self,
        node_id: usize,
        key: &str,
        code: &str,
        shift: bool,
    ) -> (dom::Document, Vec<String>, bool) {
        self.dispatch_key_input(
            node_id,
            key,
            code,
            KeyInput {
                shift,
                ..Default::default()
            },
        )
    }

    pub fn dispatch_key_input(
        &self,
        node_id: usize,
        key: &str,
        code: &str,
        input: KeyInput,
    ) -> (dom::Document, Vec<String>, bool) {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let cmd = SessionCmd::Key {
            node_id,
            key: key.to_string(),
            code: code.to_string(),
            input,
            reply: reply_tx,
        };
        if self.tx.send(cmd).is_ok() {
            if let Ok(result) = self.receive(&reply_rx, 2) {
                self.remember(&result.0);
                return result;
            }
            self.execution.cancel();
        }
        (
            self.snapshot(),
            vec![EXECUTION_STOPPED.to_string()],
            key == "Tab",
        )
    }

    /// Publish the progressive video frames currently available to canvas.
    pub fn set_video_frames(&self, frames: VideoFrames) {
        let _ = self.tx.send(SessionCmd::SetVideoFrames(frames));
    }

    /// Push the engine's laid-out element rects (CSS px, document-absolute, top-origin) to the
    /// worker so element-geometry reads (`getBoundingClientRect`, `offsetWidth`, `scrollHeight`, …)
    /// return real values. Fire-and-forget: does not block on a reply, so the engine (which holds
    /// the DOM while the worker is idle between commands) never stalls on this. The worker stores
    /// the rects on `HostState`; the next geometry read serves them.
    pub fn set_layout_rects(&self, snapshot: LayoutSnapshot) {
        let _ = self.tx.send(SessionCmd::SetRects(Box::new(snapshot)));
    }

    /// A fixed or sticky subtree moved without changing layout. Retain used
    /// margins, insets, grid tracks and resource state from the last layout.
    pub fn set_scroll_rects(
        &self,
        geometry: layout::ClientRects,
        hit_regions: layout::HitRegions,
        scroll_y_css: f32,
    ) {
        let _ = self.tx.send(SessionCmd::SetScrollRects {
            geometry,
            hit_regions,
            scroll_y_css,
        });
    }

    pub fn set_viewport_scroll(&self, x_css: f32, y_css: f32) {
        let _ = self.tx.send(SessionCmd::SetViewportScroll(x_css, y_css));
    }

    /// Push freshly-rasterized canvas/image RGBA pixels to the worker so `getImageData` returns real
    /// pixels. Fire-and-forget (no reply). `pixels` is `(node_id, width, height, rgba8)` per source.
    pub fn set_canvas_pixels(&self, pixels: Vec<(usize, u32, u32, Vec<u8>)>) {
        let _ = self.tx.send(SessionCmd::SetCanvasPixels { pixels });
    }

    /// Notify the page that the OS appearance (prefers-color-scheme) changed: re-evaluates every
    /// live `MediaQueryList` and fires `change` on those whose `.matches` flipped. The session host
    /// flag is already updated via [`set_color_scheme_dark`]; this just dispatches the JS events and
    /// drains the loop so any DOM mutations the handlers make are reflected.
    pub fn notify_color_scheme_changed(&self) -> (dom::Document, Vec<String>) {
        self.interact(|ctx| {
            let _ = call(ctx, "__mediaChanged", &[]);
            crate::iframe::notify_media_changed_in_children(ctx);
            Ok(Value::Undefined)
        })
    }

    /// Returns whether `node_id` is currently an attached, enabled `<input type="file">` in the
    /// live JS document.
    pub fn is_active_file_input(&self, node_id: usize) -> bool {
        let (out, _, _) = self.run(move |ctx| {
            let state = host_state(ctx);
            let doc = state.doc.borrow();
            Ok(Value::Bool(is_live_file_input(&doc, dom::NodeId(node_id))))
        });
        out.value.as_deref() == Some("true")
    }

    /// Populates `<input type="file">` (`node_id`) with selected files `(name, mime, bytes)`,
    /// updates its `files` `FileList` and `value`, and fires bubbling `input` and `change` events.
    /// Rejects detached, disabled, or non-file inputs.
    pub fn set_input_files(
        &self,
        node_id: usize,
        files: Vec<(String, String, Vec<u8>)>,
    ) -> (bool, dom::Document, Vec<String>) {
        let (out, doc, console) = self.run(move |ctx| {
            let id = dom::NodeId(node_id);
            let valid = {
                let state = host_state(ctx);
                let doc = state.doc.borrow();
                is_live_file_input(&doc, id)
            };
            if !valid {
                return Ok(Value::Bool(false));
            }
            let el = creation::document::wrap(ctx, id)?;
            let mut js_files = Vec::with_capacity(files.len());
            let first_name = files.first().map(|(n, _, _)| n.clone());
            let file_ctor = global(ctx, "File")?;
            for (name, mime, bytes) in files {
                let ab = environment::blob::buffer(ctx, &bytes)?;
                let parts = ctx.make_array(vec![ab]);
                let opts = object(ctx, &[("type", Value::str(mime))])?;
                let file =
                    ctx.construct_value(file_ctor.clone(), &[parts, Value::str(name), opts])?;
                js_files.push(file);
            }
            let arr = ctx.make_array(js_files);
            let list = collections::files::file_list(ctx, arr)?;
            ctx.member_set(&el, "files", list)?;
            let fake_value = first_name
                .map(|n| format!("C:\\fakepath\\{n}"))
                .unwrap_or_default();
            if let dom::NodeData::Element(data) =
                &mut host_state(ctx).doc.borrow_mut().get_mut(id).data
            {
                data.value = Some(fake_value);
            }
            host_state(ctx).bump_dom_version();
            for ev_name in ["input", "change"] {
                let ev = environment::event(
                    ctx,
                    "Event",
                    ev_name,
                    &[
                        ("bubbles", Value::Bool(true)),
                        ("cancelable", Value::Bool(false)),
                    ],
                )?;
                let _ = invoke(ctx, &el, "dispatchEvent", &[ev]);
            }
            Ok(Value::Bool(true))
        });
        (out.value.as_deref() == Some("true"), doc, console)
    }

    /// Trusted Rust-native credential autofill: validates that every target node is still attached,
    /// enabled, belongs to `form_root_id`, and retains its expected credential input kind before
    /// writing values and firing `input` + `change` events.
    pub fn fill_input_values(
        &self,
        form_root_id: usize,
        fields: Vec<(CredFieldInfo, String)>,
    ) -> (bool, dom::Document, Vec<String>) {
        let (out, doc, console) = self.run(move |ctx| {
            if fields.is_empty() {
                return Ok(Value::Bool(false));
            }
            // Validate and write under one native DOM borrow. A page-defined
            // value setter must not run between validation and the last write.
            let state = host_state(ctx);
            {
                let mut doc = state.doc.borrow_mut();
                if !fields.iter().all(|(expected, _)| {
                    expected.form_root.0 == form_root_id
                        && CredFieldInfo::from_document(&doc, dom::NodeId(expected.node_id))
                            .as_ref()
                            == Some(expected)
                }) {
                    return Ok(Value::Bool(false));
                }
                for (field, value) in &fields {
                    let node = doc.get_mut(dom::NodeId(field.node_id));
                    if let dom::NodeData::Element(data) = &mut node.data {
                        data.value = Some(environment::input::sanitize(data, value));
                        node.value_user_edited = false;
                    }
                }
            }
            state.bump_dom_version();
            for (field, _) in fields {
                let id = dom::NodeId(field.node_id);
                let still_attached = {
                    let state = host_state(ctx);
                    let doc = state.doc.borrow();
                    id.0 < doc.len() && doc.in_document(id)
                };
                if !still_attached {
                    continue;
                }
                let el = creation::document::wrap(ctx, id)?;
                for ev_name in ["input", "change"] {
                    let ev = environment::event(
                        ctx,
                        "Event",
                        ev_name,
                        &[
                            ("bubbles", Value::Bool(true)),
                            ("cancelable", Value::Bool(false)),
                        ],
                    )?;
                    let _ = invoke(ctx, &el, "dispatchEvent", &[ev]);
                }
            }
            Ok(Value::Bool(true))
        });
        (out.value.as_deref() == Some("true"), doc, console)
    }

    /// Replaces the trailing `remove_chars` characters of focused text input `node_id` with
    /// `insert_text` and dispatches an `input` event (used for IME preedit composition & commit).
    pub fn replace_input_tail(
        &self,
        node_id: usize,
        remove_chars: usize,
        insert_text: &str,
    ) -> (bool, dom::Document, Vec<String>) {
        let insert_text = insert_text.to_owned();
        let (out, doc, console) = self.run(move |ctx| {
            let id = dom::NodeId(node_id);
            let exists = id.0 < host_state(ctx).doc.borrow().len();
            if !exists {
                return Ok(Value::Bool(false));
            }
            let el = creation::document::wrap(ctx, id)?;
            let current = ctx
                .member_get(&el, "value")
                .ok()
                .and_then(|v| ctx.coerce_string(&v).ok().map(|s| s.to_string()))
                .unwrap_or_default();
            let mut chars: Vec<char> = current.chars().collect();
            let keep = chars.len().saturating_sub(remove_chars);
            chars.truncate(keep);
            let mut next: String = chars.into_iter().collect();
            next.push_str(&insert_text);
            ctx.member_set(&el, "value", Value::str(&next))?;
            if let dom::NodeData::Element(data) =
                &mut host_state(ctx).doc.borrow_mut().get_mut(id).data
            {
                data.value = Some(next);
            }
            host_state(ctx).bump_dom_version();
            let ev = environment::event(
                ctx,
                "Event",
                "input",
                &[
                    ("bubbles", Value::Bool(true)),
                    ("cancelable", Value::Bool(false)),
                ],
            )?;
            let _ = invoke(ctx, &el, "dispatchEvent", &[ev]);
            Ok(Value::Bool(true))
        });
        (out.value.as_deref() == Some("true"), doc, console)
    }

    /// Push a resized viewport into the live context: refreshes `innerWidth`, `innerHeight` and
    /// `devicePixelRatio`, re-evaluates media query lists, and fires `resize`.
    pub fn notify_viewport_changed(
        &self,
        w: u32,
        h: u32,
        dpr: f32,
    ) -> (dom::Document, Vec<String>) {
        self.interact(move |ctx| {
            call(
                ctx,
                "__viewportChanged",
                &[Num(w as f64), Num(h as f64), Num(dpr as f64)],
            )
        })
    }

    /// The desktop window reported its content size, or closed.
    pub fn update_picture_in_picture(
        &self,
        sequence: u64,
        size: Option<(u32, u32)>,
    ) -> (dom::Document, Vec<String>) {
        self.interact(move |ctx| environment::pip::update(ctx, sequence, size))
    }

    fn interact(
        &self,
        operation: impl FnOnce(&mut Ctx) -> Result<Value, Value> + Send + 'static,
    ) -> (dom::Document, Vec<String>) {
        let (_, doc, console) = self.run(operation);
        (doc, console)
    }

    pub fn animation_events(
        &self,
        changes: Vec<style::AnimationEvent>,
    ) -> (dom::Document, Vec<String>) {
        self.interact(move |ctx| {
            for change in changes {
                let Some(id) = crate::wrappers::node_id(ctx, &Value::Num(change.target.0 as f64))
                else {
                    continue;
                };
                let target = crate::creation::document::wrap(ctx, id)?;
                crate::events::dispatch::animation(ctx, &target, &change)?;
            }
            Ok(Value::Undefined)
        })
    }

    /// Deliver the navigation loader's results in one turn. An earlier handler
    /// can detach, disable or retarget a later link before its event.
    pub fn stylesheet_events(
        &self,
        events: &[(usize, String, bool)],
    ) -> (dom::Document, Vec<String>) {
        let events = events.to_vec();
        self.interact(move |ctx| environment::stylesheet_events(ctx, &events))
    }

    /// Active end of a text control's selection, in UTF-16 code units.
    /// Inspect the existing wrapper without running another event-loop turn.
    pub fn caret_offset(&self, id: dom::NodeId) -> Option<usize> {
        self.inspect(move|ctx|{
            let el=call(ctx,"__cachedNode",&[Num(id.0 as f64)])?;
            let backward=matches!(ctx.member_get(&el,"selectionDirection")?,Value::Str(s) if &*s=="backward");
            ctx.member_get(&el,if backward{"selectionStart"}else{"selectionEnd"})
        })
        .parse()
        .ok()
    }

    /// Return the JSON list of currently-observed IntersectionObserver / ResizeObserver targets
    /// (`[{kind:"io"|"ro", observerId, nodeId}, ...]`). Empty `[]` when no such observers exist —
    /// the engine uses this to skip geometry work entirely on pages without observers.
    pub fn observed_targets(&self) -> String {
        self.inspect(|ctx| environment::json_result(ctx, "__observedTargets"))
    }

    /// Return the JSON display lists of every `<canvas>` that has a 2D context, for the engine to
    /// rasterize: `[{id,width,height,commands:[...]}, ...]`. Empty `[]` when no canvas has a
    /// context. The engine gates this on the DOM actually containing a `<canvas>`.
    pub fn canvas_lists(&self) -> String {
        self.inspect(|ctx| {
            #[cfg(feature = "experimental-webgl")]
            environment::canvas::present(ctx);
            environment::json_result(ctx, "__canvasLists")
        })
    }

    pub fn hover_scroll_control(
        &self,
        control: Option<dom::ScrollControl>,
    ) -> (dom::Document, Vec<String>) {
        self.interact(move |ctx| {
            let state = host_state(ctx);
            state.doc.borrow_mut().hovered_scroll_control = control;
            state.bump_dom_version();
            Ok(Value::Undefined)
        })
    }

    /// Run the default action only after listeners have had an opportunity
    /// to cancel the click or remove its originating element.
    pub fn activate_scroll_control(
        &self,
        origin: layout::BoxOrigin,
    ) -> (dom::Document, Vec<String>) {
        self.interact(move |ctx| environment::scroll::activate(ctx, origin))
    }

    /// Try the hit element and its scrollable ancestors in order, retaining scroll listener edits.
    pub fn scroll_elements(
        &self,
        ids: &[usize],
        delta: f32,
        horizontal: bool,
    ) -> (bool, dom::Document, Vec<String>) {
        let ids = ids.to_vec();
        let (out, doc, console) = self.run(move |ctx| {
            let arr = ctx.make_array(ids.into_iter().map(|id| Num(id as f64)).collect());
            call(
                ctx,
                "__scrollElements",
                &[arr, Num(delta as f64), Value::Bool(horizontal)],
            )
        });
        (out.value.as_deref() == Some("true"), doc, console)
    }

    pub fn webdriver_frame(
        &self,
        parent: Option<u64>,
        target: WebDriverFrame,
    ) -> Result<u64, WebDriverFrameError> {
        let (reply, rx) = std::sync::mpsc::channel();
        self.tx
            .send(SessionCmd::WebDriverFrame {
                parent,
                target,
                reply,
            })
            .map_err(|_| WebDriverFrameError::NoSuchWindow)?;
        self.receive(&rx, 0)
            .unwrap_or(Err(WebDriverFrameError::NoSuchWindow))
    }

    /// Resolve a WebDriver handle on the runtime thread. Geometry is viewport-relative in CSS pixels.
    pub fn webdriver_first_rect(&self, handle: usize) -> Option<layout::Rect> {
        self.webdriver_rect_in(None, handle)
    }

    pub fn webdriver_rect_in(&self, frame: Option<u64>, handle: usize) -> Option<layout::Rect> {
        let (reply, rx) = std::sync::mpsc::channel();
        self.tx
            .send(SessionCmd::WebDriverFirstRect {
                frame,
                handle,
                reply,
            })
            .ok()?;
        self.receive(&rx, 0).ok().flatten()
    }

    /// Run the editing steps on the runtime thread and keep DOM changes from listeners.
    pub fn webdriver_clear(
        &self,
        frame: Option<u64>,
        handle: Option<usize>,
    ) -> (Result<(), WebDriverClearError>, dom::Document, Vec<String>) {
        let (reply, rx) = std::sync::mpsc::channel();
        let (out, snapshot, console) = self.run(move |ctx| {
            let result = iframe::in_frame(ctx, frame, move |ctx| {
                environment::clear::clear(ctx, handle)
            })
            .unwrap_or(Ok(Err(WebDriverClearError::NoSuchWindow)))?;
            let _ = reply.send(result);
            Ok(Value::Undefined)
        });
        let result = rx
            .try_recv()
            .unwrap_or_else(|_| Err(WebDriverClearError::Script(out.error.unwrap_or_default())));
        (result, snapshot, console)
    }

    /// Return element scroll offsets as `node:left:top;...`. Only elements whose scrolling
    /// accessors have been written are included; zero entries remain present so the engine can
    /// undo a previously-applied translation.
    pub fn element_scroll_offsets(&self) -> String {
        self.inspect(|ctx| call(ctx, "__elementScrollOffsets", &[]))
    }

    /// Deliver computed IntersectionObserver/ResizeObserver geometry to the page: invokes the JS
    /// observer callbacks (which may mutate the DOM), drains the loop, and returns a fresh snapshot
    /// + console. `arr_json` is the JSON array described in `__deliverObservations`.
    pub fn deliver_observations(&self, arr_json: &str) -> (dom::Document, Vec<String>) {
        let json = arr_json.to_string();
        self.interact(move |ctx| {
            let parser = global(ctx, "JSON")?;
            let value = invoke(ctx, &parser, "parse", &[Value::str(json)])?;
            call(ctx, "__deliverObservations", &[value])
        })
    }

    /// Evaluate `source` and return the (result value / error EvalOutput, snapshot, console).
    fn eval_full(&self, source: String) -> (EvalOutput, dom::Document, Vec<String>) {
        self.run(move |ctx| eval_value(ctx, &source))
    }
    fn run(
        &self,
        operation: impl FnOnce(&mut Ctx) -> Result<Value, Value> + Send + 'static,
    ) -> (EvalOutput, dom::Document, Vec<String>) {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        if self
            .tx
            .send(SessionCmd::Run {
                operation: Box::new(operation),
                reply: reply_tx,
            })
            .is_err()
        {
            return self.stopped_output();
        }
        match self.receive(&reply_rx, 2) {
            Ok((out, doc, console)) => {
                self.remember(&doc);
                (out, doc, console)
            }
            Err(_) => {
                self.execution.cancel();
                self.stopped_output()
            }
        }
    }

    /// Visit a same-document history entry and retain changes made by page listeners.
    pub fn traverse_history_entry(
        &self,
        url: &str,
        delta: isize,
    ) -> (bool, dom::Document, Vec<String>) {
        let url = url.to_owned();
        let (out, doc, console) =
            self.run(move |ctx| environment::location::traverse_history_entry(ctx, &url, delta));
        (out.value.as_deref() == Some("true"), doc, console)
    }

    /// Devtools console REPL: evaluate `source` in the live page context and return a display
    /// string (the result value, or an `Uncaught …` error), plus the updated snapshot + console.
    pub fn repl_eval(&self, source: &str) -> (String, dom::Document, Vec<String>) {
        let (out, doc, console) = self.eval_full(source.to_string());
        let display = if let Some(err) = out.error {
            format!("Uncaught {err}")
        } else {
            out.value.unwrap_or_else(|| "undefined".to_string())
        };
        (display, doc, console)
    }

    /// Toggle a checkbox / radio `node_id`: flips a checkbox's `checked`, or sets a radio
    /// (unchecking same-`name` siblings in the same form/document), then fires bubbling `input`
    /// and `change` events. No-op for disabled / non-checkable controls. The caller is expected to
    /// have already fired `click`. Returns a fresh DOM snapshot + console.
    /// Toggle a `<details>` open/closed (from a `<summary>` click) + fire `toggle`. Snapshot + console.
    pub fn toggle_details(&self, node_id: usize) -> (dom::Document, Vec<String>) {
        self.interact(move |ctx| call(ctx, "__toggleDetails", &[Num(node_id as f64)]))
    }

    pub fn toggle_checkbox(&self, node_id: usize) -> (dom::Document, Vec<String>) {
        self.interact(move |ctx| call(ctx, "__toggleCheckable", &[Num(node_id as f64)]))
    }

    /// Pick the `index`-th `<option>` of `<select>` `node_id`: marks it selected (clearing the
    /// others), sets the select's `value` attribute, then fires bubbling `input` + `change` so the
    /// page's handlers run. Returns `(changed, snapshot, console)` where `changed` is whether the
    /// selection actually changed. No-op (changed=false) for disabled / non-select / bad index.
    pub fn set_select_index(
        &self,
        node_id: usize,
        index: usize,
    ) -> (bool, dom::Document, Vec<String>) {
        let (out, doc, console) = self.run(move |ctx| {
            call(
                ctx,
                "__setSelectIndex",
                &[Num(node_id as f64), Num(index as f64)],
            )
        });
        let changed = out.value.as_deref() == Some("true");
        (changed, doc, console)
    }

    /// Fire a synthetic **bubbling** event of `kind` on `node_id` (empty props), drain the loop,
    /// and return a fresh DOM snapshot + console. Used for `change`/`submit`.
    pub fn fire_event(&self, node_id: usize, kind: &str) -> (dom::Document, Vec<String>) {
        let kind = kind.to_owned();
        self.interact(move |ctx| {
            let props = Value::Obj(ctx.new_object());
            let name = js_str(ctx, &kind);
            call(
                ctx,
                "__dispatchSyntheticEvent",
                &[Num(node_id as f64), name, props],
            )
        })
    }

    /// Fire a synthetic **non-bubbling** event of `kind` on `node_id` (target only), drain the
    /// loop, and return a fresh DOM snapshot + console. Used for `focus`/`blur`/`mouseenter`/
    /// `mouseleave`.
    pub fn fire_event_nonbubbling(
        &self,
        node_id: usize,
        kind: &str,
    ) -> (dom::Document, Vec<String>) {
        let kind = kind.to_owned();
        self.interact(move |ctx| {
            let props = Value::Obj(ctx.new_object());
            let name = js_str(ctx, &kind);
            call(
                ctx,
                "__dispatchSyntheticEventNonBubbling",
                &[Num(node_id as f64), name, props],
            )
        })
    }

    /// Run due timers / microtasks (e.g. for animations or deferred work) and return a fresh DOM
    /// snapshot + console. Synchronous; empty snapshot/console if the session thread is gone.
    /// Run any due timers/microtasks. Returns the updated DOM snapshot + console ONLY if work
    /// actually ran (so an idle tick is cheap — no DOM clone, no re-render). `None` = nothing due.
    pub fn tick(&self) -> Option<(dom::Document, Vec<String>)> {
        let (reply_tx, reply_rx) =
            std::sync::mpsc::channel::<Option<(dom::Document, Vec<String>)>>();
        if self.tx.send(SessionCmd::Tick { reply: reply_tx }).is_err() {
            return None;
        }
        match self.receive(&reply_rx, 2) {
            Ok(result) => {
                if let Some((doc, _)) = &result {
                    self.remember(doc);
                }
                result
            }
            Err(_) => {
                self.execution.cancel();
                None
            }
        }
    }
}

/// The session has stopped executing page code. Only the worker draining
/// its old heap remains. Joining on drop keeps teardown bounded.
pub struct RetiredSession(Option<std::thread::JoinHandle<()>>);
impl Drop for RetiredSession {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            let _ = handle.join();
        }
    }
}
impl Session {
    /// Stop all page work before the next navigation. Keep the join handle until
    /// the caller drops this session so freeing the old heap can overlap loading.
    pub fn retire(mut self) -> RetiredSession {
        let (tx, rx) = std::sync::mpsc::channel();
        if self.tx.send(SessionCmd::Stop(Some(tx))).is_ok() {
            self.execution.cancel();
            let _ = rx.recv();
        }
        RetiredSession(self.handle.take())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.execution.cancel();
        // Interrupt execution before asking the runtime thread to stop and joining it.
        let _ = self.tx.send(SessionCmd::Stop(None));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Own the Lumen engine and its persistent page realm on the session thread.
pub(crate) fn session_thread_main(
    prepared: Option<Engine>,
    doc: dom::Document,
    scripts: Vec<(Option<usize>, String)>,
    entries: Vec<String>,
    modules: ModuleSources,
    url: String,
    fetcher: Box<dyn Fn(&str) -> Option<(String, String)> + Send>,
    request_fetcher: crate::RequestFetcher,
    ws_connector: WsConnector,
    cookie_getter: Arc<dyn Fn(&str) -> String + Send + Sync>,
    cookie_setter: Arc<dyn Fn(&str, &str) -> bool + Send + Sync>,
    init_tx: std::sync::mpsc::Sender<(dom::Document, Vec<EvalOutput>)>,
    cmd_rx: std::sync::mpsc::Receiver<SessionCmd>,
    initial_rects: Option<LayoutSnapshot>,
    stats: Arc<TabStats>,
    execution: ExecutionControl,
) {
    // A tab can close while navigation is fetching, before this thread is created.
    // Return its parsed document without attempting to bootstrap a cancelled realm.
    if execution.is_cancelled() {
        let _ = init_tx.send((
            doc,
            vec![EvalOutput {
                error: Some(EXECUTION_STOPPED.to_string()),
                ..EvalOutput::default()
            }],
        ));
        return;
    }
    let shared: SharedDoc = Rc::new(RefCell::new(doc));
    // Background fetch threads deliver completions here; the receiver lives for the whole session
    // (used by every drain — init load and each subsequent command).
    let (fetch_tx, fetch_rx) = std::sync::mpsc::channel::<FetchCompletion>();
    // Background socket threads deliver WebSocket events here; the receiver lives for the whole
    // session and is drained (non-blocking) on every drain pass alongside the fetch channel.
    let (ws_evt_tx, ws_evt_rx) = std::sync::mpsc::channel::<WsEvent>();
    let load_start = std::time::Instant::now();
    // Interactive tabs are supervised by the waiting host. A Lumen deadline
    // is irreversible, so only unattended sessions install one.
    let bounded = HostContext::current().script_prompt().is_none();
    let initial_operation = bounded.then(|| execution.enter(execution_budget()));
    let warm = prepared.is_some();
    let mut engine = prepared.unwrap_or_else(|| controlled_engine(&execution));
    if warm {
        engine.ctx().set_execution_control(execution.clone());
    }
    let fetcher: Rc<dyn Fn(&str) -> Option<(String, String)>> = Rc::new(move |u: &str| fetcher(u));
    // The script realm keeps the response URL, while relative imports use
    // the document base just like the engine's initial module graph.
    let module_base = document_base_url(&shared.borrow(), &url);
    let registry = install_module_loader(
        &mut engine,
        modules,
        fetcher.clone(),
        &module_base,
        &url,
        &shared.borrow(),
    );
    {
        let scope = engine.ctx();
        // Share one fetcher between the module loader and the JS `fetch()` primitive (as run_modules).
        let state = HostState::with_fetcher(
            Rc::clone(&shared),
            Rc::clone(&fetcher),
            request_fetcher,
            fetch_tx,
            ws_connector,
            ws_evt_tx,
            cookie_getter,
            cookie_setter,
        );
        let installed = if warm {
            let global = scope.global_this();
            // The only pre-existing DOM wrapper is the document facade.
            // All other per-page state comes from the new navigation.
            if let Some(document) = host_state(scope)
                .node_wrappers
                .borrow_mut()
                .remove(&dom::NodeId(0))
            {
                state
                    .node_wrappers
                    .borrow_mut()
                    .insert(dom::NodeId(0), document);
            }
            scope.set_realm_resource_for_host(&global, state);
            scope.set_realm_resource_for_host(&global, Rc::new(HostContext::current()));
            install_wrapper_gc(scope, &global);
            bind_page(engine.ctx(), &url)
        } else {
            install_host_state(scope, state);
            install_browser_environment(engine.ctx(), &url)
        };
        if let Err(reason) = installed {
            let error = if execution.is_cancelled() {
                crate::execution::EXECUTION_STOPPED
            } else {
                reason
            };
            let _ = init_tx.send((
                shared.borrow().clone(),
                vec![EvalOutput {
                    error: Some(error.to_string()),
                    ..EvalOutput::default()
                }],
            ));
            return;
        }

        // Register the page context NOW (before the initial scripts run), so a worker created during
        // page load can immediately deliver `postMessage` back into the page.
        let scope = engine.ctx();
        let page_realm = crate::realms::Realm::current(scope)
            .unwrap_or_else(|_| panic!("page realm must be available"));
        crate::set_page_context(scope, page_realm);

        // Seed the engine-computed layout rects BEFORE scripts run, so synchronous
        // getBoundingClientRect / elementFromPoint / caret*FromPoint reads during page load see real
        // geometry (the rect table is otherwise empty until the engine's first post-load push).
        if let Some(mut snapshot) = initial_rects {
            let state = host_state(scope);
            if snapshot.rects.is_empty() {
                // A stylesheet-only seed must leave geometry stale so the first
                // synchronous read measures the live DOM with the linked CSS.
                snapshot.seed_links(&state);
            } else {
                snapshot.install(&state);
            }
        }

        // Run parser-blocking classics, deferred classics, then the module graph.
        let mut results: Vec<EvalOutput> = Vec::with_capacity(scripts.len() + entries.len());
        // Only external classic scripts without async honor defer. Keep parser
        // scripts in source order and expose the complete DOM before deferred
        // scripts run, including non-executable data blocks later in the page.
        let (deferred, blocking): (Vec<_>, Vec<_>) = scripts.iter().partition(|(node, _)| {
            node.is_some_and(|id| {
                let doc = shared.borrow();
                id < doc.len()
                    && matches!(&doc.get(dom::NodeId(id)).data,
                    dom::NodeData::Element(el) if el.attrs.contains_key("src")
                        && el.attrs.contains_key("defer") && !el.attrs.contains_key("async"))
            })
        });
        if let Some(id) = blocking.iter().find_map(|(id, _)| *id) {
            scripts::prepare(scope, dom::NodeId(id));
        }
        for (is_deferred, group) in [(false, blocking), (true, deferred)] {
            if is_deferred && !group.is_empty() {
                if let Err(error) = environment::lifecycle::interactive(scope) {
                    timers::report(scope, &error);
                }
            }
            for (node, source) in group {
                if let Some(id) = node {
                    scripts::advance(scope, Some(dom::NodeId(*id)));
                }
                let external = node.is_some_and(|id| {
                    let doc = shared.borrow();
                    id < doc.len()
                        && matches!(&doc.get(dom::NodeId(id)).data,
                        dom::NodeData::Element(el) if el.attrs.contains_key("src"))
                });
                results.push(eval_classic(scope, source, external));
            }
            scripts::advance(scope, None);
        }
        for entry in &entries {
            results.push(run_one_entry(&mut engine, &registry, entry));
        }
        engine
            .ctx()
            .op_state()
            .put(crate::eval_loop::LoadStart(load_start));
        drain_runtime(&mut engine, &mut results, Some(&fetch_rx), Some(&ws_evt_rx));
        let scope = engine.ctx();
        // Load drain done; switch the timer clock to real time so subsequent ticks/events run
        // setInterval/setTimeout/rAF over actual elapsed time.
        call_global_fn(scope, "__enterRealtime", &[]);
        crate::worker::enter_realtime(scope);

        // Send the initial snapshot back to Session::new's caller.
        let _ = init_tx.send((shared.borrow().clone(), results));
    }

    drop(initial_operation);
    if execution.is_cancelled() {
        crate::clear_workers(engine.ctx());
        crate::clear_frames(engine.ctx());
        return;
    }
    engine.ctx().op_state().put(crate::eval_loop::RenderTurns);
    let mut last_scroll = (0., 0.);
    let mut pending_videos = HashMap::new();
    let mut pending_images: Vec<(dom::NodeId, u64)> = Vec::new();
    // Commands reuse the persistent Lumen page realm.
    let mut stopped = None;
    for cmd in cmd_rx {
        if execution.is_cancelled() && !matches!(cmd, SessionCmd::Stop(_)) {
            break;
        }
        let _operation = bounded.then(|| execution.enter(execution_budget()));
        let __cmd_t0 = std::time::Instant::now();
        crate::host_context::sync_interaction_state();
        match cmd {
            SessionCmd::Dispatch {
                wheel,
                modifiers,
                frame,
                node_id,
                kind,
                x,
                y,
                reply,
            } => {
                let scope = engine.ctx();
                let dispatch = move |scope: &mut Ctx| {
                    let mut allowed = false;
                    let result = run_operation(scope, |ctx| {
                        if let Some(delta) = wheel {
                            let target = call(ctx, "__nodeFor", &[Num(node_id as f64)])?;
                            let result =
                                crate::events::dispatch::wheel(ctx, &target, (x, y), delta)?;
                            allowed = matches!(result, Value::Bool(true));
                            return Ok(result);
                        }
                        host_state(ctx).pip_activation.set(kind == "click");
                        let props = object(
                            ctx,
                            &[
                                ("shiftKey", Value::Bool(modifiers.shift)),
                                ("ctrlKey", Value::Bool(modifiers.ctrl)),
                                ("metaKey", Value::Bool(modifiers.meta)),
                                ("altKey", Value::Bool(modifiers.alt)),
                                ("clientX", Num(x)),
                                ("clientY", Num(y)),
                                ("button", Num(0.)),
                            ],
                        )?;
                        let name = js_str(ctx, &kind);
                        let result = call(
                            ctx,
                            "__dispatchSyntheticEvent",
                            &[Num(node_id as f64), name, props],
                        )?;
                        allowed = matches!(result, Value::Bool(true));
                        Ok(result)
                    });
                    host_state(scope).pip_activation.set(false);
                    (result, allowed)
                };
                let (output, allowed) = if let Some(generation) = frame {
                    crate::iframe::frame_for_input(scope, generation)
                        .and_then(|(realm, host)| {
                            with_realm(scope, &realm, move |ctx| {
                                let _host = host.enter();
                                dispatch(ctx)
                            })
                            .ok()
                        })
                        .unwrap_or_default()
                } else {
                    dispatch(scope)
                };
                let mut results = vec![output];
                // Wheel default scrolling follows dispatch and its microtasks.
                // Timers and animation callbacks see the updated scroll offset.
                if wheel.is_none() {
                    drain_runtime(&mut engine, &mut results, Some(&fetch_rx), Some(&ws_evt_rx));
                }
                let console = results.into_iter().flat_map(|r| r.console).collect();
                let _ = reply.send((shared.borrow().clone(), console, allowed));
            }
            SessionCmd::Key {
                node_id,
                key,
                code,
                input,
                reply,
            } => {
                let scope = engine.ctx();
                // Native event dispatch returns to the host between keyboard events.
                // Each phase performs a microtask checkpoint, so e.g. a framework's
                // keydown update is visible to keypress and the default action.
                let mut results = Vec::new();
                let mut allowed = true;
                let mut leave_page = false;
                host_state(scope)
                    .pip_activation
                    .set(input.action != KeyAction::Up && key != "Escape");
                let phases: &[&str] = match input.action {
                    KeyAction::Press => &["keydown", "keypress", "default", "keyup"],
                    KeyAction::Down => &["keydown", "keypress", "default"],
                    KeyAction::Up => &["keyup"],
                };
                for &phase in phases {
                    let result = run_operation(scope, |ctx| {
                        let key = js_str(ctx, &key);
                        let code = js_str(ctx, &code);
                        call(
                            ctx,
                            "__handleKeyInput",
                            &[
                                Num(node_id as f64),
                                key,
                                code,
                                Value::str(phase),
                                Value::Bool(allowed),
                                Value::Bool(input.shift),
                                Value::Bool(input.ctrl),
                                Value::Bool(input.alt),
                                Value::Bool(input.meta),
                                Num(input.location.into()),
                                Value::Bool(input.repeat),
                            ],
                        )
                    });
                    leave_page |= result.value.as_deref() == Some("leave-page");
                    allowed = result.value.as_deref() == Some("true");
                    results.push(result);
                }
                host_state(scope).pip_activation.set(false);
                drain_runtime(&mut engine, &mut results, Some(&fetch_rx), Some(&ws_evt_rx));
                let console = results.into_iter().flat_map(|r| r.console).collect();
                let _ = reply.send((shared.borrow().clone(), console, leave_page));
            }
            SessionCmd::Run { operation, reply } => {
                let scope = engine.ctx();
                let mut results = vec![run_operation(scope, operation)];
                let mut first = EvalOutput {
                    value: results[0].value.clone(),
                    error: results[0].error.clone(),
                    console: Vec::new(),
                };
                drain_runtime(&mut engine, &mut results, Some(&fetch_rx), Some(&ws_evt_rx));
                let console = results.into_iter().flat_map(|r| r.console).collect();
                if execution.is_cancelled() {
                    first.value = None;
                    first.error = Some(EXECUTION_STOPPED.to_string());
                }
                let _ = reply.send((first, shared.borrow().clone(), console));
            }
            SessionCmd::Tick { reply } => {
                let mut results = vec![EvalOutput::default()];
                // Event handlers may replace the source of a later image.
                // Recheck each revision without holding the DOM across JS.
                let mut delivered = crate::iframe::notify_frame_images(engine.ctx());
                // Rect updates and viewport changes can both publish offsets.
                // Coalesce them before animation callbacks and dispatch only
                // once the page can observe the final, clamped coordinates.
                let state = host_state(engine.ctx());
                let scroll = (state.viewport_scroll_x.get(), state.viewport_scroll_y.get());
                let viewport_changed = scroll != last_scroll;
                last_scroll = scroll;
                let (changed, finished) = environment::scroll::take_notifications(engine.ctx());
                for (kind, nodes) in [("scroll", changed), ("scrollend", finished)] {
                    if viewport_changed {
                        delivered = true;
                        results.push(run_operation(engine.ctx(), |ctx| {
                            crate::events::dispatch::scroll_event(ctx, None, kind)
                        }));
                    }
                    for id in nodes {
                        delivered = true;
                        results.push(run_operation(engine.ctx(), |ctx| {
                            environment::scroll::notify(ctx, id, kind)
                        }));
                    }
                }
                let events = environment::mse::notifications(&shared.borrow());
                for (id, stream, kind) in events {
                    delivered = true;
                    results.push(run_operation(engine.ctx(), |ctx| {
                        environment::mse::notify(ctx, id, stream, kind)
                    }));
                }
                for (id, ready) in pending_videos.drain() {
                    let job = state.pending_video_plays.borrow_mut().remove(&id);
                    if let Some(job) = job {
                        delivered = true;
                        results.push(run_operation(engine.ctx(), |ctx| {
                            job.finish(ctx, id, ready)
                        }));
                    }
                }
                for (id, rev) in pending_images.drain(..) {
                    if shared.borrow().constructed_images.get(&id) != Some(&rev) {
                        continue;
                    }
                    let pending = host_state(engine.ctx())
                        .pending_image_wrappers
                        .borrow_mut()
                        .remove(&id);
                    let Some(_keep_alive) = pending else {
                        continue;
                    };
                    delivered = true;
                    results.push(run_operation(engine.ctx(), |ctx| {
                        call(ctx, "__finishImage", &[Num(id.0 as f64)])
                    }));
                }
                engine.ctx().op_state().put(crate::eval_loop::HostTick);
                let did_work =
                    drain_runtime(&mut engine, &mut results, Some(&fetch_rx), Some(&ws_evt_rx))
                        || delivered;
                // Only snapshot+report when something actually ran, so idle ticks are cheap.
                if did_work {
                    let console = results.into_iter().flat_map(|r| r.console).collect();
                    let _ = reply.send(Some((shared.borrow().clone(), console)));
                } else {
                    let _ = reply.send(None);
                }
            }
            SessionCmd::SetVideoFrames(frames) => {
                let state = host_state(engine.ctx());
                for (id, frame) in frames {
                    if state.pending_video_plays.borrow().contains_key(&id) {
                        pending_videos.insert(id, frame.is_some());
                    }
                    if let Some((image, width, height)) = frame {
                        state.image_readbacks.borrow_mut().insert(id.0, image);
                        state
                            .image_natural
                            .borrow_mut()
                            .insert(id.0, (width as f32, height as f32));
                    } else {
                        state.image_readbacks.borrow_mut().remove(&id.0);
                        state.image_natural.borrow_mut().remove(&id.0);
                    }
                }
            }
            SessionCmd::SetRects(mut snapshot) => {
                pending_images = std::mem::take(&mut snapshot.image_requests);
                snapshot.install(&host_state(engine.ctx()));
            }
            SessionCmd::SetScrollRects {
                geometry,
                hit_regions,
                scroll_y_css,
            } => {
                let state = host_state(engine.ctx());
                *state.flow_ends.borrow_mut() = geometry.flow_ends;
                *state.inline_fragments.borrow_mut() = geometry.fragments;
                *state.hit_regions.borrow_mut() = hit_regions;
                state.scroll_extents.borrow_mut().clear();
                let mut rects = state.layout_rects.borrow_mut();
                rects.clear();
                rects.extend(
                    geometry
                        .bounds
                        .into_iter()
                        .map(|(id, r)| (id, (r.x, r.y, r.width, r.height))),
                );
                state.viewport_scroll_y.set(scroll_y_css);
            }
            SessionCmd::SetViewportScroll(x, y) => {
                let state = host_state(engine.ctx());
                state.viewport_scroll_x.set(x);
                state.viewport_scroll_y.set(y);
            }
            SessionCmd::SetCanvasPixels { pixels } => {
                // Store the engine's rasterized RGBA on HostState for getImageData. Re-enter the
                // persistent context to reach the slot. Fire-and-forget: no reply.
                let scope = engine.ctx();
                let state = host_state(scope);
                state.canvas_pixels.borrow_mut().commit(pixels);
            }
            SessionCmd::FramePixels { updates } => {
                crate::iframe::set_frame_pixels(engine.ctx(), updates)
            }
            SessionCmd::FrameSnapshots { reply } => {
                let _ = reply.send(crate::iframe::snapshot_frames(engine.ctx()));
            }
            SessionCmd::WebDriverShadow {
                frame,
                command,
                reply,
            } => {
                let result = iframe::in_frame(engine.ctx(), frame, move |ctx| {
                    shadow::resolve(ctx, command)
                });
                let _ = reply.send(result.unwrap_or(Err(WebDriverShadowError::NoSuchWindow)));
            }
            SessionCmd::WebDriverFrame {
                parent,
                target,
                reply,
            } => {
                let result = iframe::in_frame(engine.ctx(), parent, move |ctx| {
                    iframe::webdriver_child(ctx, target)
                });
                let _ = reply.send(result.unwrap_or(Err(WebDriverFrameError::NoSuchWindow)));
            }
            SessionCmd::WebDriverFirstRect {
                frame,
                handle,
                reply,
            } => {
                let rect = iframe::in_frame(engine.ctx(), frame, move |ctx| {
                    environment::scroll::webdriver_first_rect(ctx, handle)
                        .ok()
                        .flatten()
                });
                let _ = reply.send(rect.flatten());
            }
            SessionCmd::Inspect { operation, reply } => {
                let scope = engine.ctx();
                let value = operation(scope)
                    .map(|v| v.to_rust_string_lossy(scope))
                    .unwrap_or_default();
                let _ = reply.send(value);
            }
            SessionCmd::Stop(reply) => {
                stopped = reply;
                break;
            }
        }
        // Per-tab stats for the tab tooltip: active JS time this command (CPU proxy — the thread is
        // otherwise blocked on recv) + the allocated JS bytes when available. Cheap, sampled once per command.
        stats
            .cpu_ns
            .fetch_add(__cmd_t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
        // Lumen does not expose an allocated-byte measurement. Zero means unavailable.
        stats.heap_bytes.store(0, Ordering::Relaxed);
        if execution.is_cancelled() {
            break;
        }
    }
    // Loop ended (Stop or sender dropped). Drop worker realms + the page-context handle BEFORE the
    // engine so the thread-local doesn't outlive the engine it holds handles into.
    crate::clear_workers(engine.ctx());
    crate::clear_frames(engine.ctx());
    if let Some(reply) = stopped {
        let _ = reply.send(());
    }
    drop(engine);
}

/// Returns whether `id` is an attached, enabled `<input type="file">` in `doc`.
fn is_live_file_input(doc: &dom::Document, id: dom::NodeId) -> bool {
    if id.0 >= doc.len()
        || !doc.in_document(id)
        || doc.control_disabled(id)
        || doc.disabled_by_fieldset(id)
    {
        return false;
    }
    matches!(
        &doc.get(id).data,
        dom::NodeData::Element(el)
            if el.tag.eq_ignore_ascii_case("input")
                && el
                    .attrs
                    .get("type")
                    .is_some_and(|t| t.eq_ignore_ascii_case("file"))
    )
}

/// Credential control identity captured from the native document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CredFieldInfo {
    pub node_id: usize,
    pub field_id: String,
    pub kind: &'static str,
    pub name: String,
    pub autocomplete: String,
    form_root: dom::NodeId,
    input_type: String,
}

impl CredFieldInfo {
    /// The associated form, or the document root for unowned inputs.
    pub fn form_root(&self) -> dom::NodeId {
        self.form_root
    }

    /// Detect a live credential control using the same rules as autofill.
    pub fn from_document(doc: &dom::Document, id: dom::NodeId) -> Option<Self> {
        if id.0 >= doc.len() {
            return None;
        }
        let dom::NodeData::Element(el) = &doc.get(id).data else {
            return None;
        };
        let kind = classify_cred_input_kind(el)?;
        if !doc.in_document(id) || doc.control_disabled(id) || doc.disabled_by_fieldset(id) {
            return None;
        }
        let is_form = |node| matches!(&doc.get(node).data, dom::NodeData::Element(e) if e.tag.eq_ignore_ascii_case("form"));
        let form_root = if let Some(name) = el.attrs.get("form") {
            // An explicit owner overrides ancestry. Reject missing or ambiguous
            // ownership instead of falling back to an enclosing form.
            if name.is_empty() {
                return None;
            }
            find_by_id(doc, doc.root(), name).filter(|&node| is_form(node))?
        } else {
            std::iter::successors(doc.get(id).parent, |&node| doc.get(node).parent)
                .find(|&node| is_form(node))
                .unwrap_or_else(|| doc.root())
        };
        Some(Self {
            node_id: id.0,
            field_id: format!("n{}", id.0),
            kind,
            name: el.attrs.get("name").cloned().unwrap_or_default(),
            autocomplete: el.attrs.get("autocomplete").cloned().unwrap_or_default(),
            form_root,
            input_type: environment::input::kind(el),
        })
    }
}
fn classify_cred_input_kind(el: &dom::ElementData) -> Option<&'static str> {
    if !el.tag.eq_ignore_ascii_case("input") || el.attrs.contains_key("disabled") {
        return None;
    }
    let ty = el
        .attrs
        .get("type")
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "text".to_string());
    let ac = el
        .attrs
        .get("autocomplete")
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let name = el
        .attrs
        .get("name")
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ty == "password" {
        if ac.contains("new-password") {
            return Some("new-password");
        }
        return Some("password");
    }
    if !matches!(
        ty.as_str(),
        "text" | "tel" | "username" | "email" | "number"
    ) {
        return None;
    }
    if ac.contains("one-time-code") || name.contains("otp") || name.contains("totp") {
        return Some("totp");
    }
    if ty == "email" || ac.contains("email") || name.contains("email") {
        return Some("email");
    }
    if matches!(ty.as_str(), "text" | "tel" | "username") {
        return Some("username");
    }
    None
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn websocket_stream_validates_before_connecting_and_settles_both_promises() {
        let (tx, rx) = std::sync::mpsc::channel();
        let connector: WsConnector = Arc::new(move |url, protocols, id, events| {
            tx.send((url, protocols.clone())).unwrap();
            if protocols.is_empty() {
                return Err("handshake failed".into());
            }
            events.send((id, 0, "chat".into())).unwrap();
            events.send((id, 1, "hello".into())).unwrap();
            events.send((id, 3, "1000:done".into())).unwrap();
            Ok(std::sync::mpsc::channel().0)
        });
        let s = Session::new(
            html::parse(""),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            "https://example.org/base",
            Box::new(|_| None),
            Arc::new(|_, _, _, _| None),
            connector,
            Arc::new(|_| String::new()),
            Arc::new(|_, _| false),
            None,
        )
        .0;
        let (out, _, _) = s.eval_full(
            r#"
            const bad = [[], ['/ws', true], ['/ws', {protocols: 'chat'}], ['/ws', {protocols: {}}],
                         ['file:///tmp/a'], ['ws://x/#'], ['/ws', {protocols: ['']}],
                         ['/ws', {protocols: ['a b']}], ['/ws', {protocols: ['a','a']}]];
            bad.map(args => {
                try { new WebSocketStream(...args); return 'connected' }
                catch (e) { return e.name }
            }).join(',')
        "#
            .into(),
        );
        assert_eq!(out.error, None);
        assert_eq!(out.value.as_deref(), Some("TypeError,TypeError,TypeError,TypeError,SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError"));
        assert!(rx.try_recv().is_err());
        let (out, _, _) = s.eval_full(
            r#"
            const ws = new WebSocketStream('/ws', {protocols: ['chat','other']});
            const failed = new WebSocketStream('/404');
            let result;
            Promise.all([
                ws.opened.then(async ({readable, writable, protocol}) => [
                    readable instanceof ReadableStream, writable instanceof WritableStream,
                    protocol, (await readable.getReader().read()).value
                ].join(',')),
                ws.closed.then(c => c.closeCode + ':' + c.reason),
                failed.opened.catch(e => e instanceof WebSocketError),
                failed.closed.catch(e => e instanceof WebSocketError),
            ]).then(values => result = values.join('|'));
        "#
            .into(),
        );
        assert_eq!(out.error, None);
        assert_eq!(
            rx.try_recv().unwrap(),
            ("wss://example.org/ws".into(), "chat, other".into())
        );
        assert_eq!(
            rx.try_recv().unwrap(),
            ("wss://example.org/404".into(), String::new())
        );
        // A render turn can yield after any socket event. Allow one turn per
        // queued event (open, message, close, error, close) before reading.
        for _ in 0..5 {
            s.eval_full("void 0".into());
        }
        let (out, _, _) = s.eval_full("result".into());
        assert_eq!(
            out.value.as_deref(),
            Some("true,true,chat,hello|1000:done|true|true"),
            "{out:?}"
        );
    }

    fn session() -> Session {
        Session::new(
            html::parse("<p>keep this document</p>"),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            "about:blank",
            Box::new(|_| None),
            Arc::new(|_, _, _, _| None),
            Arc::new(|_, _, _, _| Err("no sockets".into())),
            Arc::new(|_| String::new()),
            Arc::new(|_, _| false),
            None,
        )
        .0
    }
    #[test]
    fn canvas_reads_observe_successive_fills_in_the_same_task() {
        let session = session();
        let output = session
            .repl_eval(
                r#"
            const c = document.createElement('canvas');
            c.width = 2; c.height = 1;
            const p = c.getContext('2d');
            const read = () => p.getImageData(0, 0, 1, 1).data;
            const samples = [];
            for (const color of ['rgb(0, 255, 0)', '#f00', '#0f0f']) {
                p.fillStyle = color;
                p.fillRect(0, 0, 2, 1);
                samples.push(read());
            }
            p.clearRect(0, 0, 2, 1);
            samples.push(read());
            samples.map(pixel => pixel.join(',')).join('|')
        "#,
            )
            .0;
        assert_eq!(output, "0,255,0,255|255,0,0,255|0,255,0,255|0,0,0,0");
    }

    #[test]
    fn canvas_readback_replays_only_commands_after_the_rendered_prefix() {
        let session = session();
        session.repl_eval(
            r#"
            var c = document.createElement('canvas');
            c.width = 2; c.height = 1;
            var p = c.getContext('2d');
            p.fillRect(0,0,2,1);
        "#,
        );
        let lists = paint::canvas::parse_canvas_lists(&session.canvas_lists());
        let id = lists[0].id;
        // Simulate pixels only the frame renderer could supply. A second fill
        // arrives between submission and the worker receiving the bitmap.
        session.repl_eval("p.fillStyle='blue'; p.fillRect(0,0,1,1)");
        let frame = vec![(id, 2, 1, vec![0, 255, 0, 255, 0, 255, 0, 255])];
        session.set_canvas_pixels(frame.clone());
        let read = "p.getImageData(0,0,2,1).data.join(',')";
        assert_eq!(session.repl_eval(read).0, "0,0,255,255,0,255,0,255");
        session.canvas_lists();
        session.repl_eval("p.clearRect(0,0,2,1); p.fillStyle='red'; p.fillRect(0,0,1,1)");
        session.set_canvas_pixels(frame);
        assert_eq!(session.repl_eval(read).0, "255,0,0,255,0,0,0,0");
    }

    #[test]
    fn message_channel_can_finish_a_dialog_update_before_a_future_frame() {
        let session = session();
        let (out, _, _) = session.eval_full(
            r#"
            let now = Date.now();
            Date.now = () => now;
            const dialog = document.createElement("dialog");
            document.body.appendChild(dialog);
            const input = document.createElement("input");
            dialog.appendChild(input);
            const channel = new MessageChannel();
            const order = [];
            channel.port1.onmessage = e => {
              order.push(e.data);
              if (e.data < 3) {
                Promise.resolve().then(() => channel.port2.postMessage(e.data + 1));
              } else {
                dialog.showModal();
                input.focus();
                console.log(order.join(), dialog.open, document.activeElement === input);
              }
            };
            requestAnimationFrame(() => console.log("frame"));
            window.setTimeout = () => { throw Error("MessagePort must queue its own task"); };
            channel.port2.postMessage(0);
            "#
            .into(),
        );
        assert_eq!(out.error, None);
        let (_, log) = session.tick().unwrap();
        assert_eq!(log, ["0,1,2,3 true true"]);
        assert_eq!(session.repl_eval("now += 20; dialog.open").0, "true");
    }

    #[test]
    fn interactive_load_checkpoints_lifecycle_and_defers_tasks_until_a_tick() {
        let host = HostContext::default();
        host.defer_startup_tasks();
        let _guard = host.enter();
        // Hold the transport until after the first snapshot. The timeout
        // also lets a regressed implementation finish instead of hanging.
        let (release, pending) = std::sync::mpsc::channel();
        let pending = std::sync::Mutex::new(pending);
        let (session, _, out) = Session::new(
            html::parse("<body></body>"),
            vec![r#"
                const order = ['script'];
                fetch('/pending').then(r => r.text()).then(text => console.log(text));
                addEventListener('load', () => {
                    order.push('load');
                    Promise.resolve().then(() => console.log(order.concat('promise').join()));
                    setTimeout(() => console.log('timer'), 0);
                });
            "#
            .into()],
            Vec::new(),
            HashMap::new(),
            "https://example.test/",
            Box::new(|_| None),
            Arc::new(move |_, _, _, _| {
                pending
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .ok()?;
                Some(r#"{"status":200,"ok":true,"url":"https://example.test/pending","body":"delivered"}"#.into())
            }),
            Arc::new(|_, _, _, _| Err("no sockets".into())),
            Arc::new(|_| String::new()),
            Arc::new(|_, _| false),
            None,
        );
        assert_eq!(out[0].error, None);
        assert_eq!(out[0].console, ["script,load,promise"]);
        // The engine reports stylesheet results before the first live frame.
        let (_, log) = session.stylesheet_events(&[]);
        assert!(
            log.is_empty(),
            "stylesheet delivery ran a queued task: {log:?}"
        );
        let (_, log) = session.tick().expect("deferred timer");
        assert_eq!(log, ["timer"]);
        release.send(()).unwrap();
        let start = std::time::Instant::now();
        loop {
            if let Some((_, lines)) = session.tick() {
                if lines.iter().any(|line| line == "delivered") {
                    break;
                }
            }
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            std::thread::yield_now();
        }
    }

    #[test]
    fn tick_checkpoints_between_tasks_and_yields_on_mutation() {
        let session = session();
        let (output, _, _) = session.eval_full(
            r#"
            let events = [];
            setTimeout(() => events.push('command'), 0);
            setTimeout(() => Promise.resolve().then(() => events.push('promise')), 0);
            setTimeout(() => {
                events.push('paint');
                document.body.setAttribute('data-events', events.join(','));
                console.log(document.body.getAttribute('data-events'));
            }, 0);
            setTimeout(() => console.log('later'), 0);
        "#
            .into(),
        );
        assert_eq!(output.error, None);
        let (_, first) = session.tick().unwrap();
        assert_eq!(first, ["command,promise,paint"]);
        let (_, second) = session.tick().unwrap();
        assert_eq!(second, ["later"]);
    }

    #[test]
    fn timer_and_promise_deadlines_stop_threads_and_preserve_the_document() {
        for source in [
            "setTimeout(function(){while(true){}},0)",
            "Promise.resolve().then(function(){while(true){}})",
        ] {
            let session = session();
            let original_count = session.snapshot().len();
            let _short = session
                .execution
                .enter(std::time::Duration::from_millis(100));
            let start = std::time::Instant::now();
            let (out, snapshot, _) = session.eval_full(source.to_string());
            assert_eq!(out.error.as_deref(), Some(EXECUTION_STOPPED), "{out:?}");
            assert_eq!(snapshot.len(), original_count);
            let (stopped, retained, _) = session.eval_full("1+1".into());
            assert_eq!(stopped.error.as_deref(), Some(EXECUTION_STOPPED));
            assert_eq!(retained.len(), original_count);
            drop(session);
            assert!(start.elapsed() < std::time::Duration::from_secs(3));
        }
    }
    #[test]
    fn external_cancellation_stops_a_running_session() {
        let session = session();
        let execution = session.execution.clone();
        let cancel = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            execution.cancel();
        });
        let start = std::time::Instant::now();
        let (out, _, _) = session.eval_full("for (;;) {}".into());
        assert_eq!(out.error.as_deref(), Some(EXECUTION_STOPPED));
        drop(session);
        cancel.join().unwrap();
        assert!(start.elapsed() < std::time::Duration::from_secs(3));
    }
}
