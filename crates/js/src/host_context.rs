//! Per-browser host settings and page outputs shared with its JavaScript worker.
//!
//! A thread-local handle routes legacy host primitives to the current session. The data itself
//! belongs to the browser, not a thread: engine and JS workers share the same context explicitly.
use std::{
    cell::RefCell,
    marker::PhantomData,
    rc::Rc,
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub struct HostContext(Arc<Mutex<HostData>>);

pub enum FontSource {
    Urls(Vec<String>),
    Bytes(Vec<u8>),
}

pub enum FontAction {
    Load {
        id: usize,
        family: String,
        weight: (u16, u16),
        source: FontSource,
    },
    Activate {
        id: usize,
        active: bool,
    },
}
pub type FontLoader = Arc<dyn Fn(&HostContext, FontAction) -> bool + Send + Sync>;

pub(crate) fn font_action(action: FontAction) -> bool {
    let loader = with_data(|d| d.font_loader.clone());
    loader.is_some_and(|load| load(&HostContext::current(), action))
}

/// Kind of modal browser dialog initiated by page script or navigation (`beforeunload`).
#[derive(Clone, Debug)]
pub enum DialogKind {
    Alert(String),
    Confirm(String),
    Prompt {
        message: String,
        default_value: String,
    },
    BeforeUnload {
        is_reload: bool,
    },
}

/// Answer returned by an embedder [`DialogHandler`].
#[derive(Clone, Debug, Default)]
pub struct DialogAnswer {
    pub accept: bool,
    pub text: String,
}

pub type DialogHandler = Arc<dyn Fn(DialogKind) -> DialogAnswer + Send + Sync>;

/// Web permission categories queryable via `navigator.permissions` or prompted on API use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionKind {
    Geolocation,
    Camera,
    Microphone,
    Notifications,
    ClipboardRead,
    ClipboardWrite,
    IdleDetection,
}

/// Resolution of a web permission check or interactive prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionStatus {
    Granted,
    Denied,
    Prompt,
}

/// Callback checking (and when `prompt` is true, optionally asking the user for) a web permission
/// for `(kind, origin, prompt)`.
pub type PermissionHandler =
    Arc<dyn Fn(PermissionKind, &str, bool) -> PermissionStatus + Send + Sync>;

/// Remote client geolocation reading supplied by the embedder (never host OS location).
#[derive(Clone, Copy, Debug)]
pub struct GeolocationFix {
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy: f64,
    pub altitude: Option<f64>,
    pub altitude_accuracy: Option<f64>,
    pub heading: Option<f64>,
    pub speed: Option<f64>,
    pub timestamp_ms: f64,
}

/// Process-private clipboard bridge for `navigator.clipboard.readText` / `writeText`.
pub trait ClipboardBridge: Send + Sync {
    fn read_text(&self) -> Option<String>;
    fn write_text(&self, text: &str);
}

pub type FullscreenHandler = Arc<dyn Fn(bool) + Send + Sync>;
pub type PrintHandler = Arc<dyn Fn() + Send + Sync>;

/// Handle returned when a page opens a remote camera/microphone stream via `getUserMedia`.
#[derive(Clone, Debug)]
pub struct MediaStreamGrant {
    pub stream_id: u64,
    pub video: bool,
    pub audio: bool,
    pub video_label: String,
    pub audio_label: String,
}

/// Bridge backing `navigator.mediaDevices.getUserMedia` and `enumerateDevices`.
pub trait MediaDeviceBridge: Send + Sync {
    fn open_stream(
        &self,
        origin: &str,
        video: bool,
        audio: bool,
    ) -> Result<MediaStreamGrant, String>;
    fn stop_stream(&self, stream_id: u64);
    /// `(kind, device_id, label)` triples (`"videoinput"` / `"audioinput"`).
    fn enumerate_devices(&self) -> Vec<(String, String, String)>;
}

/// Events sent to the shell by the current page. IDs are scoped to one notification.
#[derive(Debug, Clone)]
pub enum PageEvent {
    Notification {
        id: u64,
        origin: String,
        title: String,
        body: String,
        tag: String,
        icon: String,
        silent: bool,
        require_interaction: bool,
    },
    CloseNotification(u64),
    MediaSession {
        state: String,
        title: String,
        artist: String,
        album: String,
        artwork_url: String,
        actions: Vec<&'static str>,
    },
}

pub type PageBridgeHandler = Arc<dyn Fn(PageEvent) + Send + Sync>;

struct HostData {
    page_bridge_handler: Option<PageBridgeHandler>,
    media_device_bridge: Option<Arc<dyn MediaDeviceBridge>>,
    passkey_provider: Option<Arc<dyn crate::passkeys::SessionProvider>>,

    dialog_handler: Option<DialogHandler>,
    permission_handler: Option<PermissionHandler>,
    geolocation: Option<GeolocationFix>,
    clipboard_bridge: Option<Arc<dyn ClipboardBridge>>,
    fullscreen_handler: Option<FullscreenHandler>,
    print_handler: Option<PrintHandler>,
    languages: Vec<String>,
    timezone: Option<String>,
    idle_state: Option<(bool, bool)>,

    script_prompt: Option<crate::ScriptPrompt>,
    font_loader: Option<FontLoader>,
    execution: crate::ExecutionControl,
    spare: Option<crate::session::Spare>,
    classics: std::collections::VecDeque<(Box<str>, Arc<lumen::embed::PreparedScript>)>,
    shutdown: bool,
    defer_startup_tasks: bool,
    metrics: (u32, u32, f32),
    window_position: Arc<Mutex<(i32, i32)>>,
    dark: bool,
    reduced_motion: bool,
    contrast: style::ContrastPreference,
    forced_colors: bool,
    isolated: bool,
    response_size: u32,
    selection: Option<(usize, u32, usize, u32)>,
    highlights: Vec<(usize, String)>,
    manual_scroll_restoration: bool,
    scroll_x: Option<f32>,
    scroll: Option<f32>,
    history_position: (usize, usize),
    history_changes: Option<Vec<(String, bool)>>,
    navigation: Option<(String, bool, Option<String>)>,
    blank_link: Option<String>,
    new_tab: Option<String>,
    pointer_focus: bool,
    interaction: (Option<usize>, Option<usize>),
    revision: u64,
    font: Option<Arc<fontdue::Font>>,
    canvas_font: Option<Arc<dyn paint::GlyphRasterizer + Send + Sync>>,
    page_measurer: Option<Arc<dyn layout::TextMeasurer + Send + Sync>>,
}

impl Default for HostContext {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(HostData {
            script_prompt: None,
            page_bridge_handler: Default::default(),
            media_device_bridge: Default::default(),
            passkey_provider: Default::default(),

            dialog_handler: Default::default(),
            permission_handler: Default::default(),
            geolocation: Default::default(),
            clipboard_bridge: Default::default(),
            fullscreen_handler: Default::default(),
            print_handler: Default::default(),
            languages: Default::default(),
            timezone: Default::default(),
            idle_state: Default::default(),

            execution: crate::ExecutionControl::default(),
            spare: None,
            classics: Default::default(),
            shutdown: false,
            defer_startup_tasks: false,
            metrics: (1200, 780, 2.0),
            window_position: Arc::default(),
            dark: false,
            reduced_motion: false,
            contrast: style::ContrastPreference::NoPreference,
            forced_colors: false,
            isolated: false,
            response_size: 0,
            selection: None,
            highlights: Vec::new(),
            manual_scroll_restoration: false,
            scroll_x: None,
            scroll: None,
            navigation: None,
            blank_link: None,
            new_tab: None,
            history_position: (0, 1),
            history_changes: None,
            pointer_focus: false,
            interaction: (None, None),
            revision: 0,
            font: None,
            canvas_font: None,
            page_measurer: None,
            font_loader: None,
        })))
    }
}

thread_local! {
    static CURRENT: RefCell<HostContext> = RefCell::new(HostContext::default());
}

/// Restores the caller's context on this thread, including on unwind.
#[must_use]
pub struct HostContextGuard {
    previous: HostContext,
    _thread_bound: PhantomData<Rc<()>>,
}

impl HostContext {
    pub fn set_page_bridge_handler(&self, handler: Option<PageBridgeHandler>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .page_bridge_handler = handler;
    }

    pub fn set_media_device_bridge(&self, bridge: Option<Arc<dyn MediaDeviceBridge>>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .media_device_bridge = bridge;
    }

    pub fn set_passkey_provider(
        &self,
        provider: Option<Arc<dyn crate::passkeys::SessionProvider>>,
    ) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .passkey_provider = provider;
    }

    pub fn set_dialog_handler(&self, handler: Option<DialogHandler>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .dialog_handler = handler;
    }

    pub fn set_permission_handler(&self, handler: Option<PermissionHandler>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .permission_handler = handler;
    }

    pub fn set_geolocation(&self, fix: Option<GeolocationFix>) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).geolocation = fix;
    }

    pub fn set_clipboard_bridge(&self, bridge: Option<Arc<dyn ClipboardBridge>>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clipboard_bridge = bridge;
    }

    pub fn set_fullscreen_handler(&self, handler: Option<FullscreenHandler>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fullscreen_handler = handler;
    }

    pub fn set_print_handler(&self, handler: Option<PrintHandler>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .print_handler = handler;
    }

    pub fn set_languages(&self, languages: Vec<String>) {
        if languages.is_empty() {
            return;
        }
        self.0.lock().unwrap_or_else(|e| e.into_inner()).languages = languages;
    }

    pub fn set_timezone(&self, timezone: Option<String>) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).timezone = timezone;
    }

    pub fn set_idle_state(&self, user_active: bool, screen_unlocked: bool) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).idle_state =
            Some((user_active, screen_unlocked));
    }

    pub fn has_pending_navigation(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .navigation
            .is_some()
    }

    pub fn set_script_prompt(&self, prompt: crate::ScriptPrompt) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .script_prompt = Some(prompt);
    }
    pub(crate) fn script_prompt(&self) -> Option<crate::ScriptPrompt> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .script_prompt
            .clone()
    }

    /// The owner schedules live turns and wants the initial snapshot before queued tasks run.
    pub fn defer_startup_tasks(&self) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .defer_startup_tasks = true;
    }

    pub(crate) fn startup_tasks_deferred(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .defer_startup_tasks
    }

    /// Subscribe to synchronous history edits. Hosts that do not consume them never queue any.
    pub fn track_history(&self, index: usize, length: usize) {
        let mut data = self.0.lock().unwrap_or_else(|e| e.into_inner());
        data.history_position = (index, length);
        data.history_changes = Some(Vec::new());
    }
    pub fn take_history_changes(&self) -> Vec<(String, bool)> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .history_changes
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    pub fn set_font_loader(&self, loader: FontLoader) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).font_loader = Some(loader);
    }

    /// Canvas snapshots can be requested before the next engine paint.
    pub fn set_canvas_font(&self, font: Arc<dyn paint::GlyphRasterizer + Send + Sync>) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).canvas_font = Some(font);
    }

    /// Use this document's font selection for synchronous layout. Child
    /// documents have their own font sets and do not inherit this snapshot.
    pub fn set_page_measurer(&self, measurer: Option<Arc<dyn layout::TextMeasurer + Send + Sync>>) {
        let mut data = self.0.lock().unwrap_or_else(|e| e.into_inner());
        data.page_measurer = measurer;
        data.revision += 1;
    }

    /// Share the current document's measurements with the host layout pass.
    pub fn page_measurer(&self) -> Option<Arc<dyn layout::TextMeasurer + Send + Sync>> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .page_measurer
            .clone()
    }

    /// A child document shares browser settings and cancellation, but owns its viewport and outputs.
    pub(crate) fn child_viewport(&self, width: u32, height: u32) -> Self {
        let child = Self::default();
        {
            let parent = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let mut data = child.0.lock().unwrap_or_else(|e| e.into_inner());
            data.execution = parent.execution.clone();
            data.shutdown = parent.shutdown;
            data.metrics = (width.max(1), height.max(1), parent.metrics.2);
            data.window_position = parent.window_position.clone();
            data.dark = parent.dark;
            data.reduced_motion = parent.reduced_motion;
            data.contrast = parent.contrast;
            data.forced_colors = parent.forced_colors;
            data.isolated = parent.isolated;
            data.font = parent.font.clone();
            data.canvas_font = parent.canvas_font.clone();
            data.page_measurer = parent.page_measurer.clone();
        }
        child
    }

    /// Remember the last input modality across script-driven focus transfers.
    pub fn set_pointer_focus(&self, pointer: bool) {
        let mut data = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if data.pointer_focus != pointer {
            data.pointer_focus = pointer;
            data.revision += 1;
        }
    }

    pub fn pointer_focus(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pointer_focus
    }

    /// Current focus shared with this document's script worker.
    pub fn focus_id(&self) -> Option<usize> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .interaction
            .1
    }

    /// Pre-initialize a single-use session without granting it access to the current document.
    pub fn prepare_navigation(&self) {
        let mut data = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !data.shutdown
            && data
                .spare
                .as_ref()
                .is_none_or(|spare| spare.handle.is_finished())
        {
            data.spare = crate::session::Spare::prepare();
        }
    }
    pub(crate) fn take_spare(&self) -> Option<crate::session::Spare> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .spare
            .take()
    }
    pub fn cancel_execution(&self) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .execution
            .cancel();
    }
    /// Permanently stop this browser owner, including sessions created by an in-flight navigation.
    pub fn shutdown_execution(&self) {
        let mut data = self.0.lock().unwrap_or_else(|e| e.into_inner());
        data.shutdown = true;
        data.spare.take();
        data.execution.cancel();
    }
    pub(crate) fn new_execution(&self) -> crate::ExecutionControl {
        let control = crate::ExecutionControl::default();
        let mut data = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if data.shutdown {
            control.cancel();
        }
        data.execution = control.clone();
        control
    }
    pub(crate) fn current() -> Self {
        CURRENT.with(|c| c.borrow().clone())
    }

    pub fn enter(&self) -> HostContextGuard {
        // Non-scripted pages also resolve font-relative CSS dimensions.
        // The callback always consults the currently entered page.
        style::set_font_unit_resolver(|cs, unit| {
            let metrics = page_measurer()?;
            let family = cs.font_family.as_deref();
            Some(match unit {
                "ch" => metrics.text_width("0", cs.font_size, cs.font_weight, family),
                "ex" => metrics.x_height(cs.font_size, cs.font_weight, family),
                _ => return None,
            })
        });
        let previous = CURRENT.with(|c| c.replace(self.clone()));
        HostContextGuard {
            previous,
            _thread_bound: PhantomData,
        }
    }
}

impl Drop for HostContextGuard {
    fn drop(&mut self) {
        CURRENT.with(|c| {
            c.replace(self.previous.clone());
        });
    }
}

fn with_data<R>(f: impl FnOnce(&mut HostData) -> R) -> R {
    let context = HostContext::current();
    let mut data = context.0.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut data)
}

/// Only parser output is shared across navigations of this browser. The
/// loader still fetches the resource and supplies the exact decoded source.
/// Prepare outside the host lock so cancellation can still reach the worker.
pub(crate) fn prepared_classic(source: &str) -> Option<Arc<lumen::embed::PreparedScript>> {
    const BUDGET: usize = 8 * 1024 * 1024;
    if !(64 * 1024..BUDGET).contains(&source.len()) {
        return None;
    }
    if let Some(hit) = with_data(|d| {
        let i = d
            .classics
            .iter()
            .position(|(text, _)| text.as_ref() == source)?;
        let entry = d.classics.remove(i)?;
        let script = entry.1.clone();
        d.classics.push_front(entry);
        Some(script)
    }) {
        return Some(hit);
    }
    let script =
        Arc::new(lumen::embed::PreparedScript::prepare(source, BUDGET - source.len()).ok()??);
    with_data(|d| {
        let size = |(text, parsed): &(Box<str>, Arc<lumen::embed::PreparedScript>)| {
            text.len() + parsed.encoded_len()
        };
        let mut used =
            source.len() + script.encoded_len() + d.classics.iter().map(size).sum::<usize>();
        while used > BUDGET {
            let Some(old) = d.classics.pop_back() else {
                break;
            };
            used -= size(&old);
        }
        d.classics.push_front((source.into(), script.clone()));
    });
    Some(script)
}

pub fn set_response_body_size(bytes: usize) {
    with_data(|d| d.response_size = bytes.min(u32::MAX as usize) as u32);
}
pub(crate) fn response_body_size() -> u32 {
    with_data(|d| d.response_size)
}
pub fn set_cross_origin_isolated(isolated: bool) {
    with_data(|d| d.isolated = isolated);
}
pub(crate) fn cross_origin_isolated() -> bool {
    with_data(|d| d.isolated)
}
pub fn set_active_selection(selection: Option<(usize, u32, usize, u32)>) {
    with_data(|d| d.selection = selection);
}
pub fn active_selection() -> Option<(usize, u32, usize, u32)> {
    with_data(|d| d.selection)
}
pub fn clear_active_highlights() {
    with_data(|d| d.highlights.clear());
}
pub(crate) fn add_active_highlight(node: usize, name: String) {
    with_data(|d| d.highlights.push((node, name)));
}
pub fn active_highlights() -> Vec<(usize, String)> {
    with_data(|d| d.highlights.clone())
}
pub(crate) fn pending_scroll() -> Option<f32> {
    with_data(|d| d.scroll)
}
pub fn manual_scroll_restoration() -> bool {
    with_data(|d| d.manual_scroll_restoration)
}
pub fn set_manual_scroll_restoration(manual: bool) {
    with_data(|d| d.manual_scroll_restoration = manual);
}
pub fn take_pending_scroll_x() -> Option<f32> {
    with_data(|d| d.scroll_x.take())
}
pub(crate) fn set_pending_scroll_x(x: f32) {
    with_data(|d| d.scroll_x = Some(x));
}
pub fn take_pending_scroll() -> Option<f32> {
    with_data(|d| d.scroll.take())
}
pub fn set_pending_scroll(y: f32) {
    with_data(|d| d.scroll = Some(y));
}
/// Limit new tabs to the link under a host-dispatched pointer click.
pub fn set_blank_link(url: Option<String>) {
    with_data(|d| d.blank_link = url);
}
pub(crate) fn activate_blank_link(href: &str) -> bool {
    with_data(|d| {
        if d.blank_link.as_deref() != Some(href) || d.shutdown {
            return false;
        }
        d.new_tab = d.blank_link.take();
        true
    })
}
pub fn take_new_tab_request() -> Option<String> {
    with_data(|d| d.new_tab.take())
}
/// Take a top-level page navigation request: destination and whether to replace history.
pub fn take_pending_navigation() -> Option<(String, bool)> {
    take_navigation_with_body().map(|(url, replace, _)| (url, replace))
}
/// A form body travels with the request, never in session history.
pub fn take_navigation_with_body() -> Option<(String, bool, Option<String>)> {
    with_data(|d| d.navigation.take())
}
pub(crate) fn submit_post(url: String, body: String) {
    with_data(|d| d.navigation = Some((url, false, Some(body))));
}
/// Do not overwrite an outstanding navigation or start another during shutdown.
pub fn queue_stopped_link(url: String) -> bool {
    with_data(|d| {
        if d.shutdown || d.navigation.is_some() || !d.execution.is_cancelled() {
            return false;
        }
        d.navigation = Some((url, false, None));
        true
    })
}
/// Let a navigation already requested by a load handler take precedence.
pub fn queue_document_refresh(url: String) {
    with_data(|d| {
        d.navigation.get_or_insert((url, true, None));
    });
}
pub(crate) fn initial_history_position() -> (usize, usize) {
    with_data(|d| d.history_position)
}
pub(crate) fn record_history_change(url: String, replace: bool) {
    with_data(|d| {
        if let Some(changes) = &mut d.history_changes {
            changes.push((url, replace));
        }
    });
}
pub(crate) fn set_pending_navigation(url: String, replace: bool) {
    with_data(|d| d.navigation = Some((url, replace, None)));
}
// Frames have separate viewports but move with their top-level window.
pub fn set_window_position(x: i32, y: i32) {
    with_data(|d| *d.window_position.lock().unwrap_or_else(|e| e.into_inner()) = (x, y));
}
pub(crate) fn window_position() -> (i32, i32) {
    with_data(|d| *d.window_position.lock().unwrap_or_else(|e| e.into_inner()))
}
pub fn set_device_metrics(width: u32, height: u32, ratio: f32) {
    with_data(|d| {
        let metrics = (width.max(1), height.max(1), ratio.max(0.1));
        if d.metrics != metrics {
            d.metrics = metrics;
            d.revision += 1;
        }
    });
}
pub(crate) fn device_metrics() -> (f64, f64, f64) {
    with_data(|d| (d.metrics.0 as f64, d.metrics.1 as f64, d.metrics.2 as f64))
}
pub fn set_color_scheme_dark(dark: bool) {
    with_data(|d| {
        if d.dark != dark {
            d.dark = dark;
            d.revision += 1;
        }
    });
}
pub(crate) fn color_scheme_dark() -> bool {
    with_data(|d| d.dark)
}
pub fn set_prefers_reduced_motion(reduced: bool) {
    with_data(|d| {
        if d.reduced_motion != reduced {
            d.reduced_motion = reduced;
            d.revision += 1;
        }
    });
}
pub(crate) fn prefers_reduced_motion() -> bool {
    with_data(|d| d.reduced_motion)
}
pub fn set_prefers_contrast(contrast: style::ContrastPreference) {
    with_data(|d| {
        if d.contrast != contrast {
            d.contrast = contrast;
            d.revision += 1;
        }
    });
}
pub(crate) fn prefers_contrast_explicit() -> style::ContrastPreference {
    with_data(|d| d.contrast)
}
pub(crate) fn prefers_contrast() -> style::ContrastPreference {
    with_data(|d| {
        style::effective_prefers_contrast(
            d.contrast,
            d.forced_colors || style::forced_colors_env_active(),
        )
    })
}
pub fn set_forced_colors(active: bool) {
    with_data(|d| {
        if d.forced_colors != active {
            d.forced_colors = active;
            d.revision += 1;
        }
    });
}
pub(crate) fn forced_colors_explicit() -> bool {
    with_data(|d| d.forced_colors)
}
pub(crate) fn forced_colors() -> bool {
    with_data(|d| d.forced_colors) || style::forced_colors_env_active()
}
pub(crate) fn dialog_handler() -> Option<DialogHandler> {
    with_data(|d| d.dialog_handler.clone())
}
pub(crate) fn permission_handler() -> Option<PermissionHandler> {
    with_data(|d| d.permission_handler.clone())
}
pub(crate) fn geolocation_fix() -> Option<GeolocationFix> {
    with_data(|d| d.geolocation)
}
pub(crate) fn clipboard_bridge() -> Option<Arc<dyn ClipboardBridge>> {
    with_data(|d| d.clipboard_bridge.clone())
}
pub(crate) fn fullscreen_handler() -> Option<FullscreenHandler> {
    with_data(|d| d.fullscreen_handler.clone())
}
pub(crate) fn print_handler() -> Option<PrintHandler> {
    with_data(|d| d.print_handler.clone())
}
pub(crate) fn configured_languages() -> Vec<String> {
    with_data(|d| d.languages.clone())
}
pub(crate) fn configured_timezone() -> Option<String> {
    with_data(|d| d.timezone.clone())
}
pub(crate) fn idle_state() -> Option<(bool, bool)> {
    with_data(|d| d.idle_state)
}
pub(crate) fn page_bridge_handler() -> Option<PageBridgeHandler> {
    with_data(|d| d.page_bridge_handler.clone())
}
pub(crate) fn media_device_bridge() -> Option<Arc<dyn MediaDeviceBridge>> {
    with_data(|d| d.media_device_bridge.clone())
}

pub(crate) fn passkey_provider() -> Option<Arc<dyn crate::passkeys::SessionProvider>> {
    with_data(|d| d.passkey_provider.clone())
}
pub fn set_interaction_state(hover: Option<usize>, focus: Option<usize>) {
    with_data(|d| {
        if d.interaction != (hover, focus) {
            d.interaction = (hover, focus);
            d.revision += 1;
        }
    });
}
pub(crate) fn set_script_focus(id: Option<usize>) {
    let hover = with_data(|d| d.interaction.0);
    set_interaction_state(hover, id);
    // Selector queries can run before the next layout synchronizes styles.
    sync_interaction_state();
}

/// Pointer input can change focus on the engine thread between commands.
/// Selector matching on the runtime thread need not trigger a style pass.
pub(crate) fn sync_interaction_state() {
    let ((hover, focus), pointer) = with_data(|d| (d.interaction, d.pointer_focus));
    style::set_interaction_modality(hover, focus, pointer);
}

pub(crate) fn focused_node() -> Option<usize> {
    with_data(|d| d.interaction.1)
}
pub(crate) fn page_measurer() -> Option<Arc<dyn layout::TextMeasurer + Send + Sync>> {
    with_data(|d| d.page_measurer.clone())
}

/// Install decoded font bytes used by the host painter for synchronous JS geometry queries.
pub fn set_font_data(bytes: Vec<u8>) -> bool {
    let Ok(font) = fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()) else {
        return false;
    };
    set_parsed_font(Arc::new(font));
    true
}

pub(crate) fn canvas_font() -> Option<Arc<dyn paint::GlyphRasterizer + Send + Sync>> {
    with_data(|d| d.canvas_font.clone())
}

/// Share the painter's immutable font for synchronous geometry queries.
pub fn set_parsed_font(font: Arc<fontdue::Font>) {
    with_data(|d| {
        d.font = Some(font);
        d.revision += 1;
    });
}
pub(crate) fn font() -> Option<Arc<fontdue::Font>> {
    with_data(|d| d.font.clone())
}

pub(crate) fn style_context_current(state: &crate::HostState) -> bool {
    with_data(|d| d.revision == state.style_context_revision.get())
}

/// Install session settings on the JS thread before computing styles or geometry. A settings
/// change invalidates caches even when the DOM itself has not changed.
pub(crate) fn sync_style_context(state: &crate::HostState) {
    let (metrics, dark, reduced_motion, contrast, forced_colors, interaction, revision) =
        with_data(|d| {
            (
                d.metrics,
                d.dark,
                d.reduced_motion,
                d.contrast,
                d.forced_colors,
                (d.interaction, d.pointer_focus),
                d.revision,
            )
        });
    // Synchronous cross-realm style reads can precede the next frame
    // render. Resolve definite dimensions in the embedding document.
    let mut size = (metrics.0 as f32, metrics.1 as f32);
    if let Some((parent, id)) = state.frame_owner.get() {
        if let Some(parent) = parent.upgrade() {
            size = crate::style_query::with_computed_style(&parent, *id, |cs| {
                cs.map_or(size, |s| {
                    (s.width.unwrap_or(size.0), s.height.unwrap_or(size.1))
                })
            });
        }
    }
    style::set_viewport_metrics(size.0, size.1, metrics.2);
    style::set_color_scheme_dark(dark);
    style::set_prefers_reduced_motion(reduced_motion);
    style::set_prefers_contrast(contrast);
    style::set_forced_colors(forced_colors);
    let ((hover, focus), pointer) = interaction;
    style::set_interaction_modality(hover, focus, pointer);
    style::set_supports_declaration(crate::environment::cssom::supports_declaration);
    style::set_document_base_url(Some(&state.page_url.borrow()));
    let resized =
        state.frame_owner.get().is_some() && state.frame_viewport.replace(Some(size)) != Some(size);
    if state.style_context_revision.replace(revision) != revision || resized {
        *state.computed_cache.borrow_mut() = None;
        state.previous_class_style.borrow_mut().take();
        state.rects_dom_version.set(u64::MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_cancels_sessions_created_after_an_in_flight_navigation() {
        let host = HostContext::default();
        let initial = host.new_execution();
        host.cancel_execution();
        assert!(initial.is_cancelled());
        let next = host.new_execution();
        assert!(!next.is_cancelled(), "normal cancellation permits reload");

        let navigation_host = host.clone();
        let (resume, delayed) = std::sync::mpsc::channel();
        let navigation = std::thread::spawn(move || {
            delayed.recv().unwrap();
            navigation_host.new_execution()
        });
        host.shutdown_execution();
        assert!(next.is_cancelled());
        resume.send(()).unwrap();
        assert!(navigation.join().unwrap().is_cancelled());
        assert!(
            host.new_execution().is_cancelled(),
            "shutdown stays permanent"
        );
    }
}
