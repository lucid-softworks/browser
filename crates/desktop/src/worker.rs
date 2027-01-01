//! Toolkit-independent desktop bridge. The engine and its JavaScript session stay on a tab's
//! worker thread. Only owned pixels and plain data cross into the window event loop.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub enum Command {
    Navigate(String),
    Back,
    Forward,
    Reload,
    Viewport {
        width: u32,
        height: u32,
        scale: f32,
        dark: bool,
    },
    Active(bool),
    Click {
        modifiers: engine::KeyInput,
        x: f32,
        y: f32,
    },
    Mouse {
        kind: String,
        x: f32,
        y: f32,
    },
    Move {
        x: f32,
        y: f32,
    },
    Wheel {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
    },
    Scroll(f32),
    Key {
        modifiers: engine::KeyInput,
        key: String,
        code: String,
    },
    Tab {
        backward: bool,
    },
    Text(String),
    SelectionStart {
        x: f32,
        y: f32,
    },
    SelectionExtend {
        x: f32,
        y: f32,
    },
    ClearSelection,
    CopySelection,
    Select {
        node_id: usize,
        index: usize,
    },
    PictureInPicture {
        document_id: u64,
        sequence: u64,
        size: Option<(u32, u32)>,
    },
    Eval(String),
    Close,
}

fn software_compositor() -> bool {
    std::env::var_os("BROWSER_SOFTWARE_COMPOSITOR").is_some()
}

pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// Tightly packed, straight-alpha RGBA8 pixels.
    pub rgba: Vec<u8>,
    pub layers: Option<engine::PageLayers>,
    pub sequence: u64,
}

pub const REQUEST_LIMIT: usize = 256;

pub struct Request {
    pub start_ms: u64,
    pub data: engine::NetworkRequest,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    /// Monotonic navigation identity, including reloads of the same URL.
    pub document_id: u64,
    // A fresh queue for each navigation isolates late completions from old JS sessions.
    pub requests: Arc<Mutex<VecDeque<Request>>>,
    pub frame: Option<Arc<Frame>>,
    video: Option<engine::VideoLayer>,
    pub pip: Option<engine::PictureInPictureFrame>,
    pub url: String,
    pub gateway: Option<engine::GatewayAddress>,
    pub verified_ipfs: bool,
    pub title: String,
    pub favicon: Option<Arc<engine::Favicon>>,
    pub loading: bool,
    pub error: Option<String>,
    pub can_back: bool,
    pub can_forward: bool,
    pub hover_link: Option<String>,
    pub text_focus: bool,
    pub list_box_focus: bool,
}

pub enum Event {
    ScriptPrompt(Option<mpsc::Sender<engine::ScriptDecision>>),
    OpenMail(String),
    OpenTab(String),
    LeavePage,
    Clipboard(String),
    Select(engine::SelectHit),
    Console { document_id: u64, line: String },
}

#[derive(Default)]
struct Mailbox {
    snapshot: Option<Snapshot>,
    events: VecDeque<Event>,
    // Coalesce prompt updates separately so console bursts cannot evict a dismissal.
    prompt: Option<Event>,
}

fn next_sequence() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub struct Worker {
    // Window-side state, independent of the busy page worker.
    presenting: Mutex<Option<Snapshot>>,
    interrupt: Arc<Mutex<Option<engine::InterruptHandle>>>,
    commands: Arc<Commands>,
    mailbox: Arc<Mutex<Mailbox>>,
    shutdown: Arc<AtomicBool>,
}

enum Message {
    Command(Command),
    Barrier(mpsc::Sender<()>),
}

// A resize updates the last queued viewport in place. Reserve one extra
// slot so even a full input queue can accept the final size of a drag.
const INPUT_LIMIT: usize = 256;

#[derive(Default)]
struct Commands {
    pending: Mutex<VecDeque<Message>>,
    ready: Condvar,
}

impl Commands {
    fn push(&self, message: Message) -> bool {
        let mut queue = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(
            (queue.back(), &message),
            (
                Some(Message::Command(Command::Viewport { .. })),
                Message::Command(Command::Viewport { .. })
            ) | (
                Some(Message::Command(Command::Move { .. })),
                Message::Command(Command::Move { .. })
            )
        ) {
            queue.pop_back();
        } else if queue.len() >= INPUT_LIMIT
            && !matches!(message, Message::Command(Command::Viewport { .. }))
        {
            return false;
        }
        queue.push_back(message);
        self.ready.notify_one();
        true
    }

    fn receive(&self, timeout: Duration) -> Option<Message> {
        let queue = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let (mut queue, _) = self
            .ready
            .wait_timeout_while(queue, timeout, |q| q.is_empty())
            .unwrap_or_else(|e| e.into_inner());
        queue.pop_front()
    }
}

impl Worker {
    pub fn spawn(
        repaint: Arc<dyn Fn() + Send + Sync>,
        windowed: bool,
        interactive: bool,
    ) -> std::io::Result<Self> {
        let interrupt = Arc::new(Mutex::new(None));
        let thread_interrupt = interrupt.clone();
        let commands = Arc::new(Commands::default());
        let receiver = commands.clone();
        let mailbox = Arc::new(Mutex::new(Mailbox::default()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let worker_mailbox = mailbox.clone();
        let worker_shutdown = shutdown.clone();
        std::thread::Builder::new()
            .name("browser-tab".into())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let tab = Tab::new(worker_mailbox.clone(), repaint.clone(), windowed);
                    if interactive {
                        let repaint = repaint.clone();
                        let prompts = worker_mailbox.clone();
                        tab.engine.set_script_prompt(Arc::new(move |reply| {
                            prompts.lock().unwrap_or_else(|e| e.into_inner()).prompt =
                                Some(Event::ScriptPrompt(reply));
                            repaint();
                        }));
                    }
                    *thread_interrupt.lock().unwrap_or_else(|e| e.into_inner()) = Some(tab.engine.interrupt_handle());
                    tab.run(receiver, &worker_shutdown);
                }));
                worker_shutdown.store(true, Ordering::Relaxed);
                if result.is_err() {
                    let mut mailbox = worker_mailbox.lock().unwrap_or_else(|e| e.into_inner());
                    let mut snapshot = mailbox.snapshot.take().unwrap_or_default();
                    snapshot.loading = false;
                    snapshot.error = Some("The page's engine stopped unexpectedly. Close this tab and open a new one.".into());
                    mailbox.snapshot = Some(snapshot);
                    drop(mailbox);
                    repaint();
                }
            })?;
        Ok(Self {
            presenting: Mutex::default(),
            interrupt,
            commands,
            mailbox,
            shutdown,
        })
    }

    /// False means the tab has closed or its input queue is full; the UI must not block waiting.
    pub fn send(&self, command: Command) -> bool {
        !self.shutdown.load(Ordering::Relaxed) && self.commands.push(Message::Command(command))
    }

    /// Wait for earlier commands and their rendered frame to reach the mailbox. This is only
    /// for explicitly requested deterministic headless captures; normal window input uses send.
    /// Returns false on a busy/full queue, closed tab, or timeout without discarding queued input.
    pub fn synchronize(&self, timeout: Duration) -> bool {
        let (reply, received) = mpsc::channel();
        !self.shutdown.load(Ordering::Relaxed)
            && self.commands.push(Message::Barrier(reply))
            && received.recv_timeout(timeout).is_ok()
    }

    pub fn take_snapshot(&self) -> Option<Snapshot> {
        let pending = self
            .mailbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot
            .take();
        let mut presenting = self.presenting.lock().unwrap_or_else(|e| e.into_inner());
        let changed = pending.is_some();
        if let Some(snapshot) = pending {
            if snapshot.video.is_none() || snapshot.loading || snapshot.error.is_some() {
                *presenting = None;
                return Some(snapshot);
            }
            *presenting = Some(snapshot);
        }
        let snapshot = presenting.as_mut()?;
        let frame = snapshot.frame.as_ref()?;
        if let Some(rgba) = snapshot.video.as_mut()?.refresh(&frame.rgba) {
            snapshot.frame = Some(Arc::new(Frame {
                width: frame.width,
                height: frame.height,
                rgba,
                layers: None,
                sequence: next_sequence(),
            }));
        } else if !changed {
            return None;
        }
        Some(snapshot.clone())
    }

    pub fn drain_events(&self) -> Vec<Event> {
        let mut mailbox = self.mailbox.lock().unwrap_or_else(|e| e.into_inner());
        let prompt = mailbox.prompt.take();
        mailbox.events.drain(..).chain(prompt).collect()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(handle) = self
            .interrupt
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            handle.shutdown();
        }
        self.commands.push(Message::Command(Command::Close));
        // The sticky interpreter interrupt stops author loops. Never block the window waiting
        // for a host network operation to return; the tab thread owns its final teardown.
    }
}

#[derive(Default)]
struct History {
    entries: Vec<engine::HistoryEntry>,
    index: Option<usize>,
}
impl History {
    fn push(&mut self, url: String) {
        if self.current() == Some(url.as_str()) {
            return;
        }
        self.entries.truncate(self.index.map_or(0, |i| i + 1));
        self.entries.push(engine::HistoryEntry::new(url));
        self.index = Some(self.entries.len() - 1);
    }
    fn current(&self) -> Option<&str> {
        self.index.map(|i| self.entries[i].url.as_str())
    }
    fn remember_scroll(&mut self, engine: &engine::Engine) {
        if let Some(i) = self.index {
            self.entries[i].scroll = engine.history_scroll();
        }
    }
    fn back(&mut self) -> Option<String> {
        let i = self.index?.checked_sub(1)?;
        self.index = Some(i);
        Some(self.entries[i].url.clone())
    }
    fn forward(&mut self) -> Option<String> {
        let i = self.index? + 1;
        if i >= self.entries.len() {
            return None;
        }
        self.index = Some(i);
        Some(self.entries[i].url.clone())
    }
    fn replace(&mut self, url: String) {
        if let Some(i) = self.index {
            self.entries[i].url = url;
        } else {
            self.push(url);
        }
    }
    fn can_back(&self) -> bool {
        self.index.is_some_and(|i| i > 0)
    }
    fn can_forward(&self) -> bool {
        self.index.is_some_and(|i| i + 1 < self.entries.len())
    }
}

struct Tab {
    engine: engine::Engine,
    history: History,
    snapshot: Snapshot,
    mailbox: Arc<Mutex<Mailbox>>,
    repaint: Arc<dyn Fn() + Send + Sync>,
    active: bool,
    console_count: usize,
    network_scope: Option<engine::NetworkScope>,
    pending_icon: Option<mpsc::Receiver<Arc<engine::Favicon>>>,
}

impl Tab {
    fn new(
        mailbox: Arc<Mutex<Mailbox>>,
        repaint: Arc<dyn Fn() + Send + Sync>,
        windowed: bool,
    ) -> Self {
        static FONT: std::sync::OnceLock<engine::SystemFont> = std::sync::OnceLock::new();
        let font = FONT.get_or_init(|| {
            engine::SystemFont::from_bytes(crate::platform::bundled_font().to_vec())
                .expect("bundled desktop font must parse")
        });
        let mut engine = engine::Engine::with_default_font(font.clone());
        engine.set_audio_output(crate::audio::open);
        engine.enable_background_media();
        engine.set_video_waker(repaint.clone());
        if windowed {
            engine.set_gpu_paint(std::env::var_os("BROWSER_SOFTWARE_PAINT").is_none());
            engine.enable_picture_in_picture();
        }
        engine.defer_startup_tasks();
        engine.prepare_navigation();
        Self {
            engine,
            history: History::default(),
            snapshot: Snapshot::default(),
            mailbox,
            repaint,
            active: true,
            console_count: 0,
            network_scope: None,
            pending_icon: None,
        }
    }

    fn paint(&mut self, pixels: Vec<u8>) {
        let (frame, layers) = if software_compositor() {
            (self.engine.render_reusing(pixels), None)
        } else {
            let (frame, layers) = self.engine.render_layers(pixels);
            let supported = frame.width.max(frame.height) <= 8192;
            (frame, supported.then_some(layers))
        };
        Self::store_frame(frame, layers, &mut self.snapshot);
        self.snapshot.video = self.engine.take_video_layer();
    }

    fn store_frame(
        frame: engine::Framebuffer,
        layers: Option<engine::PageLayers>,
        snapshot: &mut Snapshot,
    ) {
        let row_bytes = frame.width as usize * 4;
        let rgba = if frame.stride as usize == row_bytes {
            frame.pixels
        } else {
            frame
                .pixels
                .chunks_exact(frame.stride as usize)
                .flat_map(|row| row[..row_bytes].iter().copied())
                .collect()
        };
        snapshot.video = None;
        snapshot.frame = Some(Arc::new(Frame {
            width: frame.width,
            height: frame.height,
            rgba,
            layers,
            sequence: next_sequence(),
        }));
    }

    fn publish(&mut self, render: bool) {
        if render {
            self.paint(Vec::new());
        }
        self.snapshot.pip = if self.snapshot.loading {
            None
        } else {
            self.engine.picture_in_picture_frame()
        };
        self.snapshot.can_back = self.history.can_back();
        self.snapshot.can_forward = self.history.can_forward();
        self.snapshot.text_focus = self.engine.has_text_focus();
        self.snapshot.list_box_focus = self.engine.has_list_box_focus();
        if !self.snapshot.loading {
            if self.engine.script_execution_stopped() {
                self.snapshot.error =
                    Some("Scripts stopped. Reload the page to run them again.".into());
            }
            self.snapshot.title = self.engine.title().unwrap_or_else(|| "New Tab".into());
        }
        let logs = self.engine.console_lines();
        for line in logs.iter().skip(self.console_count).rev().take(128).rev() {
            self.event(Event::Console {
                document_id: self.snapshot.document_id,
                line: line.clone(),
            });
        }
        self.console_count = logs.len();
        self.mailbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot = Some(self.snapshot.clone());
        (self.repaint)();
    }

    fn event(&self, event: Event) {
        let mut mailbox = self.mailbox.lock().unwrap_or_else(|e| e.into_inner());
        if mailbox.events.len() == 256 {
            mailbox.events.pop_front();
        }
        mailbox.events.push_back(event);
        drop(mailbox);
        (self.repaint)();
    }

    fn navigate(&mut self, url: String, new_entry: bool) {
        self.navigate_with_body(url, new_entry, None, None)
    }
    fn navigate_with_body(
        &mut self,
        url: String,
        new_entry: bool,
        body: Option<&str>,
        scroll: Option<(f32, f32)>,
    ) {
        if new_entry {
            self.history.remember_scroll(&self.engine);
        }
        self.snapshot.document_id += 1;
        // Each navigation owns its receiver, including reloads of the same URL.
        self.pending_icon = None;
        self.snapshot.favicon = None;
        self.network_scope = None;
        self.snapshot.requests = Default::default();
        let requests = self.snapshot.requests.clone();
        let repaint = self.repaint.clone();
        let navigation = Instant::now();
        self.network_scope = Some(
            engine::NetworkObserver::new(move |data| {
                let mut queue = requests.lock().unwrap_or_else(|e| e.into_inner());
                // A request has two updates, start and completion.
                if queue.len() == 2 * REQUEST_LIMIT {
                    queue.pop_front();
                }
                let wake = queue.is_empty();
                queue.push_back(Request {
                    start_ms: data.started.duration_since(navigation).as_millis() as u64,
                    data,
                });
                drop(queue);
                if wake {
                    repaint();
                }
            })
            .enter(),
        );
        // Ignore any not-yet-published old-document logs when publishing the loading snapshot.
        self.console_count = self.engine.console_lines().len();
        self.snapshot.gateway = engine::GatewayAddress::from_input(&url);
        self.snapshot.verified_ipfs = false;
        self.snapshot.url = url.clone();
        self.snapshot.loading = true;
        self.snapshot.error = None;
        self.snapshot.hover_link = None;
        self.publish(false);
        // A preview supersedes the previous page. Reclaim its allocation only
        // if neither the UI nor the mailbox still holds the old pixels.
        let previous = self.snapshot.frame.clone();
        let status = self.engine.load_page_with_body(&url, body, |frame| {
            // Wait for the committed origin before showing redirected content
            // under a decentralized address.
            if self.snapshot.gateway.is_some() {
                return;
            }
            Self::store_frame(frame, None, &mut self.snapshot);
            self.mailbox
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .snapshot = Some(self.snapshot.clone());
            (self.repaint)();
        });
        let destination = self.engine.current_url().unwrap_or(&url);
        self.snapshot.verified_ipfs = self.engine.verified_ipfs();
        let final_url = self
            .snapshot
            .gateway
            .as_ref()
            .and_then(|g| g.display(destination))
            .unwrap_or_else(|| destination.to_owned());
        self.snapshot.gateway = engine::GatewayAddress::from_input(&final_url);
        if new_entry {
            self.history.push(final_url.clone());
        } else {
            self.history.replace(final_url.clone());
        }
        self.snapshot.url = final_url;
        self.snapshot.loading = false;
        self.snapshot.error = (status < 0).then(|| "Page could not load".to_owned());
        self.console_count = 0;
        let pixels = previous
            .and_then(Arc::into_inner)
            .map(|frame| frame.rgba)
            .unwrap_or_default();
        self.engine.restore_history_scroll(scroll);
        self.paint(pixels);
        self.publish(false);
        if status >= 0 {
            self.pending_icon = self.engine.request_favicon();
        }
        self.engine.prepare_navigation();
    }

    fn follow_page_navigation(&mut self, shutdown: &AtomicBool, activated_mail: Option<&str>) {
        // A load or tick can finish with a pending refresh after the tab closes.
        if shutdown.load(Ordering::Relaxed) {
            return;
        }
        if let Some(url) = self.engine.take_new_tab_request() {
            if self.active {
                self.event(Event::OpenTab(url));
            }
        }
        // One request per event-loop turn keeps a redirecting page from starving commands.
        if let Some((url, replace, body)) = self.engine.take_navigation_with_body() {
            if url
                .get(..7)
                .is_some_and(|s| s.eq_ignore_ascii_case("mailto:"))
            {
                if self.active && activated_mail == Some(url.as_str()) {
                    self.event(Event::OpenMail(url));
                }
                return;
            }
            let current = self
                .snapshot
                .gateway
                .as_ref()
                .map_or(self.snapshot.url.as_str(), |g| g.target.as_str());
            let fragment = body.is_none() && engine::Engine::is_fragment_navigation(current, &url);
            let url = self
                .snapshot
                .gateway
                .as_ref()
                .and_then(|g| g.display(&url))
                .unwrap_or(url);
            if fragment {
                self.snapshot.gateway = engine::GatewayAddress::from_input(&url);
                if replace {
                    self.history.replace(url.clone());
                } else {
                    self.history.push(url.clone());
                }
                self.snapshot.url = url;
                self.publish(true);
            } else {
                self.navigate_with_body(url, !replace, body.as_deref(), None);
            }
        }
    }

    fn traverse_history_url(&mut self, url: String, delta: isize) {
        let gateway = engine::GatewayAddress::from_input(&url);
        let target = gateway.as_ref().map_or(url.as_str(), |g| g.target.as_str());
        if self.engine.traverse_history_entry(target, delta) {
            self.snapshot.gateway = gateway;
            self.snapshot.url = url;
            self.publish(true);
        } else {
            let scroll = self
                .history
                .index
                .and_then(|i| self.history.entries[i].scroll);
            self.navigate_with_body(url, false, None, scroll);
        }
    }

    fn run(mut self, receiver: Arc<Commands>, shutdown: &AtomicBool) {
        let mut last_tick = Instant::now();
        while !shutdown.load(Ordering::Relaxed) {
            let delay =
                if self.active || self.snapshot.pip.is_some() || self.engine.needs_audio_ticks() {
                    Duration::from_millis(16)
                } else {
                    Duration::from_millis(250)
                };
            let message = receiver.receive(delay.saturating_sub(last_tick.elapsed()));
            // Close can be queued behind a navigation while receive is waiting.
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            match message {
                Some(Message::Command(Command::Close)) => break,
                Some(Message::Barrier(reply)) => {
                    self.engine.tick_for_presentation();
                    self.follow_page_navigation(shutdown, None);
                    self.publish(true);
                    last_tick = Instant::now();
                    let _ = reply.send(());
                }
                Some(Message::Command(command)) => {
                    // Bind the handoff to the actual link before page handlers
                    // run. Never carry activation across timers or other commands.
                    let link = match &command {
                        Command::Click { x, y, .. } => self.engine.link_at(*x, *y),
                        Command::Key { key, .. } if key == "Enter" => self.engine.focused_link(),
                        _ => None,
                    };
                    self.handle(command);
                    if let Some(mail) = link.filter(|url| url.starts_with("mailto:")) {
                        self.follow_page_navigation(shutdown, Some(&mail));
                    }
                }
                None => {}
            }
            if let Some(receiver) = &self.pending_icon {
                match receiver.try_recv() {
                    Ok(icon) => {
                        // A stale hit can be followed by a refreshed image.
                        self.snapshot.favicon = Some(icon);
                        self.publish(false);
                    }
                    Err(mpsc::TryRecvError::Disconnected) => self.pending_icon = None,
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
            // A steady stream of mouse/scroll commands must not starve page timers.
            if last_tick.elapsed() >= delay && !shutdown.load(Ordering::Relaxed) {
                // Measure from the start of the turn. A slow page must not
                // pay another whole frame interval after it finishes painting.
                last_tick = Instant::now();
                if self.engine.tick_for_presentation() {
                    self.publish(true);
                }
            }
            self.follow_page_navigation(shutdown, None);
        }
    }

    fn handle(&mut self, command: Command) {
        let dirty = match command {
            Command::Navigate(url) => {
                self.navigate(url, true);
                return;
            }
            Command::Back => {
                self.history.remember_scroll(&self.engine);
                if let Some(url) = self.history.back() {
                    self.traverse_history_url(url, -1);
                }
                return;
            }
            Command::Forward => {
                self.history.remember_scroll(&self.engine);
                if let Some(url) = self.history.forward() {
                    self.traverse_history_url(url, 1);
                }
                return;
            }
            Command::Reload => {
                if let Some(url) = self.history.current().map(str::to_owned) {
                    self.navigate(url, false);
                }
                return;
            }
            Command::Viewport {
                width,
                height,
                scale,
                dark,
            } => {
                self.engine.set_viewport(width, height, scale);
                self.engine.set_color_scheme(dark);
                self.snapshot.document_id != 0
            }
            Command::Active(active) => {
                self.active = active;
                false
            }
            Command::Click { x, y, modifiers } => {
                if let Some(hit) = self.engine.select_at(x, y) {
                    self.event(Event::Select(hit));
                    return;
                }
                self.engine.dispatch_modified_click(x, y, modifiers)
            }
            Command::Mouse { kind, x, y } => self.engine.dispatch_mouse(&kind, x, y),
            Command::Move { x, y } => {
                let link = self.engine.link_at(x, y);
                let hover_changed = link != self.snapshot.hover_link;
                self.snapshot.hover_link = link;
                let dirty = self.engine.dispatch_move(x, y);
                if hover_changed && !dirty {
                    self.publish(false);
                }
                dirty
            }
            Command::Wheel { x, y, dx, dy } => {
                self.engine.scroll_horizontal_at(x, y, dx);
                self.engine.scroll_at(x, y, dy);
                true
            }
            Command::Scroll(dy) => {
                self.engine.scroll_by(dy);
                true
            }
            Command::Key {
                key,
                code,
                modifiers,
            } => self.engine.dispatch_key_input(&key, &code, modifiers),
            Command::Tab { backward } => {
                if !self.engine.dispatch_tab(backward) {
                    self.event(Event::LeavePage);
                }
                true
            }
            Command::Text(text) => {
                let mut dirty = false;
                for ch in text.chars() {
                    dirty |= self.engine.dispatch_key(&ch.to_string(), "");
                }
                dirty
            }
            Command::SelectionStart { x, y } => {
                self.engine.selection_start(x, y);
                true
            }
            Command::SelectionExtend { x, y } => {
                self.engine.selection_extend(x, y);
                true
            }
            Command::ClearSelection => {
                self.engine.selection_clear();
                true
            }
            Command::CopySelection => {
                self.event(Event::Clipboard(self.engine.selected_text()));
                false
            }
            Command::Select { node_id, index } => self.engine.set_select_index(node_id, index),
            Command::PictureInPicture {
                document_id,
                sequence,
                size,
            } => {
                document_id == self.snapshot.document_id
                    && self.engine.update_picture_in_picture(sequence, size)
            }
            Command::Eval(code) => {
                let result = self.engine.console_eval(&code);
                self.event(Event::Console {
                    document_id: self.snapshot.document_id,
                    line: result,
                });
                true
            }
            Command::Close => false,
        };
        if dirty {
            self.publish(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_branches_and_replaces_redirects() {
        let mut history = History::default();
        assert!(history.back().is_none());
        history.push("a".into());
        history.push("b".into());
        history.push("c".into());
        assert_eq!(history.back().as_deref(), Some("b"));
        history.replace("b-redirect".into());
        assert_eq!(history.forward().as_deref(), Some("c"));
        history.back();
        history.push("d".into());
        assert!(history.forward().is_none());
        assert_eq!(history.back().as_deref(), Some("b-redirect"));
        assert_eq!(history.back().as_deref(), Some("a"));
    }

    #[test]
    fn closing_a_tab_stops_its_running_javascript_thread() {
        for script in [
            "for (;;) {}",
            "function spin(n) { var i = 0; while (i < n) i++; return i; }
             for (var k = 0; k < 100; k++) spin(k); spin(Infinity);",
        ] {
            let worker = Worker::spawn(Arc::new(|| {}), false, false).unwrap();
            assert!(worker.send(Command::Navigate("about:blank".into())));
            assert!(worker.synchronize(Duration::from_secs(15)));
            let mailbox = Arc::downgrade(&worker.mailbox);
            assert!(worker.send(Command::Eval(script.into())));
            // Let the worker enter the callback before closing it. The weak mailbox checks
            // actual thread teardown, rather than merely a nonblocking Worker::drop.
            std::thread::sleep(Duration::from_millis(100));
            drop(worker);
            let started = Instant::now();
            while mailbox.strong_count() != 0 && started.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(
                mailbox.strong_count(),
                0,
                "closed tab thread is still alive"
            );
        }
    }

    fn wait_for(worker: &Worker, predicate: impl Fn(&Snapshot) -> bool) -> Snapshot {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(15) {
            if let Some(snapshot) = worker.take_snapshot() {
                if predicate(&snapshot) {
                    return snapshot;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("worker did not publish expected state");
    }

    #[test]
    fn slow_fallback_favicon_does_not_block_navigation_or_leak_into_the_next_page() {
        use std::io::{BufRead, BufReader, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/docs/page", server.local_addr().unwrap());
        let worker = Worker::spawn(Arc::new(|| {}), false, false).unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in server.incoming() {
                let mut socket = stream.unwrap();
                let mut lines = BufReader::new(&socket).lines().map_while(Result::ok);
                let request = lines.next().unwrap();
                for line in lines {
                    if line.is_empty() {
                        break;
                    }
                }
                if request.starts_with("GET /favicon.ico ") {
                    tx.send(socket).unwrap();
                    break;
                }
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n\
                    <base href='https://assets.invalid/'><title>Ready</title>"
                )
                .unwrap();
            }
        });
        assert!(worker.send(Command::Navigate(url)));
        let first = wait_for(&worker, |s| !s.loading && s.title == "Ready");
        let mut socket = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(worker.send(Command::Navigate("about:blank".into())));
        let next = wait_for(&worker, |s| !s.loading && s.document_id > first.document_id);
        assert!(next.favicon.is_none());
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml\r\nConnection: close\r\n\r\n<svg width='16' height='16'></svg>").unwrap();
        drop(socket);
        let start = Instant::now();
        while !first
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| !r.data.pending && r.data.entry.url.ends_with("/favicon.ico"))
        {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(worker.synchronize(Duration::from_secs(10)));
        assert!(worker.take_snapshot().unwrap().favicon.is_none());
    }

    #[test]
    fn close_during_load_cancels_pending_refresh() {
        use std::io::{BufRead, BufReader, Write};

        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", server.local_addr().unwrap());
        let worker = Worker::spawn(Arc::new(|| {}), false, false).unwrap();
        let mailbox = worker.mailbox.clone();
        let commands = Arc::downgrade(&worker.commands);
        assert!(worker.send(Command::Navigate(url.clone())));
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let (socket, _) = server.accept().unwrap();
            for line in BufReader::new(&socket).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            drop(server);
            tx.send(socket).unwrap();
        });
        let mut socket = rx.recv_timeout(Duration::from_secs(15)).unwrap();
        // Close before releasing the first response. Even an unreachable
        // refresh destination would increment document_id if followed.
        drop(worker);
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n\
             <title>First</title><meta http-equiv=refresh content='0;url=/next'>"
        )
        .unwrap();
        drop(socket);
        let start = Instant::now();
        while commands.strong_count() != 0 {
            assert!(start.elapsed() < Duration::from_secs(15));
            std::thread::sleep(Duration::from_millis(10));
        }
        let mailbox = mailbox.lock().unwrap();
        let snapshot = mailbox.snapshot.as_ref().unwrap();
        assert_eq!(snapshot.url, url);
        assert_eq!(snapshot.title, "First");
        assert_eq!(snapshot.document_id, 1);
    }

    #[test]
    fn early_frame_precedes_script_and_network_includes_js_requests() {
        use std::io::{BufRead, BufReader, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", server.local_addr().unwrap());
        let worker = Worker::spawn(Arc::new(|| {}), false, false).unwrap();
        assert!(worker.send(Command::Navigate(url.clone())));
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in server.incoming() {
                let mut socket = stream.unwrap();
                let mut reader = BufReader::new(&socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                for header in reader.lines() {
                    if header.unwrap().is_empty() {
                        break;
                    }
                }
                let (mime, body) = if line.starts_with("GET / ") {
                    (
                        "text/html",
                        "<title>Early</title><link rel=icon href='data:,'><p>Visible</p><script src='/app.js'></script>",
                    )
                } else if line.starts_with("GET /app.js ") {
                    tx.send(socket).unwrap();
                    continue;
                } else {
                    ("text/plain", "ok")
                };
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nConnection: close\r\n\r\n{body}"
                )
                .unwrap();
                if line.starts_with("GET /data ") {
                    break;
                }
            }
        });
        let mut script = rx.recv_timeout(Duration::from_secs(15)).unwrap();
        let preview = wait_for(&worker, |s| s.loading && s.frame.is_some());
        assert!(preview
            .requests
            .lock()
            .unwrap()
            .back()
            .is_some_and(|r| r.data.pending && r.data.entry.url.ends_with("/app.js")));
        write!(script, "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nConnection: close\r\n\r\nfetch('/data');").unwrap();
        drop(script);
        let loaded = wait_for(&worker, |s| !s.loading && s.title == "Early");
        assert!(loaded.frame.unwrap().sequence > preview.frame.unwrap().sequence);
        // The first interactive frame can precede completion of the script's fetch.
        let start = Instant::now();
        let requests = loop {
            let requests = loaded.requests.lock().unwrap();
            if requests
                .iter()
                .any(|r| !r.data.pending && r.data.entry.url.ends_with("/data"))
            {
                break requests;
            }
            drop(requests);
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "missing completed /data request"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let paths: Vec<_> = requests
            .iter()
            .filter(|r| !r.data.pending)
            .map(|r| r.data.entry.url.trim_start_matches(&url))
            .collect();
        assert_eq!(paths, ["", "app.js", "data"]);
        assert_eq!(requests.back().unwrap().data.body, b"ok");
        assert!(requests[1]
            .data
            .response_headers
            .iter()
            .any(|(k, v)| k == "content-type" && v == "text/html"));
    }

    #[test]
    fn engine_stays_off_ui_and_produces_owned_frames() {
        let worker = Worker::spawn(Arc::new(|| {}), false, false).unwrap();
        assert!(worker.send(Command::Viewport {
            width: 320,
            height: 200,
            scale: 1.5,
            dark: false,
        }));
        assert!(worker.send(Command::Navigate("about:blank".into())));
        let snapshot = wait_for(&worker, |s| !s.loading && s.url == "about:blank");
        let frame = snapshot.frame.unwrap();
        assert_eq!((frame.width, frame.height), (480, 300));
        assert_eq!(frame.rgba.len(), 480 * 300 * 4);
        assert!(worker.send(Command::Eval(
            "document.body.textContent = 'worker test'; 'executed'".into()
        )));
        let next = wait_for(&worker, |s| {
            s.frame
                .as_ref()
                .is_some_and(|f| f.sequence > frame.sequence)
        });
        assert_eq!(next.url, "about:blank");
        assert!(worker
            .drain_events()
            .iter()
            .any(|e| matches!(e, Event::Console { line, .. } if line == "executed")));
        let start = Instant::now();
        drop(worker);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn drag_coalesces_until_input_and_retains_the_final_viewport_at_capacity() {
        let queue = Commands::default();
        let viewport = |width| {
            Message::Command(Command::Viewport {
                width,
                height: 800,
                scale: 1.0,
                dark: width == 1100,
            })
        };
        for width in (1200..=1280).rev() {
            assert!(queue.push(viewport(width)));
        }
        for _ in 1..INPUT_LIMIT {
            assert!(queue.push(Message::Command(Command::Click {
                modifiers: Default::default(),
                x: 1.,
                y: 2.
            })));
        }
        assert!(!queue.push(Message::Command(Command::Reload)));
        for width in (1100..1200).rev() {
            assert!(queue.push(viewport(width)));
        }
        let next = || queue.receive(Duration::ZERO);
        assert!(matches!(
            next(),
            Some(Message::Command(Command::Viewport {
                width: 1200,
                dark: false,
                ..
            }))
        ));
        for _ in 1..INPUT_LIMIT {
            assert!(matches!(
                next(),
                Some(Message::Command(Command::Click { .. }))
            ));
        }
        assert!(matches!(
            next(),
            Some(Message::Command(Command::Viewport {
                width: 1100,
                dark: true,
                ..
            }))
        ));
        assert!(next().is_none());
    }

    #[test]
    fn synchronization_publishes_prior_input_before_acknowledging() {
        let worker = Worker::spawn(Arc::new(|| {}), false, false).unwrap();
        assert!(worker.send(Command::Navigate("about:blank".into())));
        assert!(worker.send(Command::Viewport {
            width: 250,
            height: 150,
            scale: 1.0,
            dark: false,
        }));
        assert!(worker.send(Command::Viewport {
            width: 300,
            height: 200,
            scale: 1.0,
            dark: false,
        }));
        assert!(worker.send(Command::Eval(
            "document.body.style.backgroundColor = 'red'; 'before barrier'".into()
        )));
        assert!(worker.synchronize(Duration::from_secs(15)));
        let snapshot = worker
            .take_snapshot()
            .expect("render published before barrier reply");
        assert!(!snapshot.loading);
        assert_eq!(snapshot.url, "about:blank");
        let frame = snapshot.frame.unwrap();
        assert_eq!((frame.width, frame.height), (300, 200));
        assert_eq!(&frame.rgba[..4], &[255, 0, 0, 255]);
        assert!(worker
            .drain_events()
            .iter()
            .any(|event| matches!(event, Event::Console { line, .. } if line == "before barrier")));
    }

    #[test]
    fn mail_handoff_requires_matching_uncancelled_user_activation() {
        // Observe shell events without starting an external application.
        let path = std::env::temp_dir().join(format!("browser-mail-{}.html", std::process::id()));
        std::fs::write(&path, "<a href='mailto:test@example.test' style='display:block;width:200px;height:40px'>Email</a>").unwrap();
        let absolute = path
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let absolute = absolute.strip_prefix("//?/").unwrap_or(&absolute);
        let url = format!("file:///{}", absolute.trim_start_matches('/'));
        let worker = Worker::spawn(Arc::new(|| {}), false, false).unwrap();
        assert!(worker.send(Command::Navigate(url.clone())));
        wait_for(&worker, |s| !s.loading && s.url == url);
        let mails = |command| {
            assert!(worker.send(command));
            assert!(worker.synchronize(Duration::from_secs(15)));
            worker
                .drain_events()
                .into_iter()
                .filter_map(|event| match event {
                    Event::OpenMail(url) => Some(url),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let click = || Command::Click {
            modifiers: Default::default(),
            x: 20.,
            y: 17.,
        };
        assert!(mails(Command::Eval("document.querySelector('a').click()".into())).is_empty());
        assert!(mails(Command::Tab { backward: false }).is_empty());
        assert_eq!(
            mails(Command::Key {
                modifiers: Default::default(),
                key: "Enter".into(),
                code: "Enter".into()
            }),
            ["mailto:test@example.test"]
        );
        assert_eq!(mails(click()), ["mailto:test@example.test"]);
        mails(Command::Eval(
            "document.querySelector('a').onclick=e=>e.preventDefault()".into(),
        ));
        assert!(mails(click()).is_empty());
        mails(Command::Eval("document.querySelector('a').onclick=e=>{e.preventDefault();location.href='mailto:other@example.test'}".into()));
        assert!(mails(click()).is_empty());
        drop(worker);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn wheel_and_back_restore_both_viewport_axes() {
        let path = std::env::temp_dir().join(format!("worker-wide-{}.html", std::process::id()));
        std::fs::write(
            &path,
            r#"<!doctype html><body style="margin:0;width:4800px;height:3200px">catalog</body>"#,
        )
        .unwrap();
        let absolute = path
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let absolute = absolute.strip_prefix("//?/").unwrap_or(&absolute);
        let url = format!("file:///{}", absolute.trim_start_matches('/'));
        let worker = Worker::spawn(Arc::new(|| {}), false, false).unwrap();
        assert!(worker.send(Command::Navigate(url.clone())));
        wait_for(&worker, |s| !s.loading && s.url == url);
        assert!(worker.send(Command::Wheel {
            x: 10.,
            y: 10.,
            dx: 950.,
            dy: 600.
        }));
        let offsets = || Command::Eval("[scrollX,scrollY].join()".into());
        assert!(worker.send(offsets()));
        wait_for_console(&worker, "950,600");
        assert!(worker.send(Command::Navigate("about:blank".into())));
        wait_for(&worker, |s| !s.loading && s.url == "about:blank");
        assert!(worker.send(Command::Back));
        wait_for(&worker, |s| !s.loading && s.url == url);
        assert!(worker.send(offsets()));
        wait_for_console(&worker, "950,600");
        drop(worker);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn loaded_page_receives_clicks_and_text() {
        let path = std::env::temp_dir().join(format!("browser-worker-{}.html", std::process::id()));
        std::fs::write(&path, r#"<!doctype html><body>
            <button id="button" style="position:absolute;left:10px;top:10px;width:100px;height:40px">before</button>
            <input id="entry" style="position:absolute;left:10px;top:70px;width:180px;height:30px">
            <script>document.getElementById('button').onclick=function(){this.textContent='clicked'};</script>
        "#).unwrap();
        let absolute = path
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let absolute = absolute.strip_prefix("//?/").unwrap_or(&absolute);
        let url = format!("file:///{}", absolute.trim_start_matches('/'));
        let worker = Worker::spawn(Arc::new(|| {}), false, false).unwrap();
        assert!(worker.send(Command::Navigate(url.clone())));
        wait_for(&worker, |s| !s.loading && s.url == url);
        assert!(worker.send(Command::Click {
            modifiers: Default::default(),
            x: 30.0,
            y: 25.0
        }));
        assert!(worker.send(Command::Eval(
            "document.getElementById('button').textContent".into()
        )));
        wait_for_console(&worker, "clicked");
        assert!(worker.send(Command::Click {
            modifiers: Default::default(),
            x: 30.0,
            y: 85.0
        }));
        wait_for(&worker, |s| s.text_focus);
        assert!(worker.send(Command::Text("hello".into())));
        assert!(worker.send(Command::Eval(
            "document.getElementById('entry').value".into()
        )));
        wait_for_console(&worker, "hello");
        drop(worker);
        let _ = std::fs::remove_file(path);
    }

    fn wait_for_console(worker: &Worker, expected: &str) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(15) {
            if worker
                .drain_events()
                .iter()
                .any(|event| matches!(event, Event::Console { line, .. } if line == expected))
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("worker did not return {expected:?}");
    }
}

#[cfg(test)]
mod gateway_tests;
