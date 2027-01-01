//! Rune desktop chrome. Page pixels and input cross only the toolkit-independent worker boundary.
use std::cell::Cell;
use std::time::Duration;

use rune::tok::{self, type_};
use rune::{
    col, el, row, text, text_input, AppSpec, Cx, El, Key, KeyEvent, Phase, Pixels, TextEdit, Tx,
    Waker,
};

use crate::worker::{Command, Event, Snapshot, Worker};

mod chrome;
mod compositor;
mod immersive;
mod network;
mod pip;
mod workspace;
use workspace::{Panel, Section, Workspace};

struct Tab {
    section: Section,
    id: u64,
    starts_here: bool,
    search: TextEdit,
    worker: Option<Worker>,
    script_prompt: Option<std::sync::mpsc::Sender<engine::ScriptDecision>>,
    snapshot: Snapshot,
    pixels: Pixels,
    favicon: Option<Pixels>,
    pip: Option<pip::Presentation>,
    last_frame: u64,
    network: network::Panel,
    console: Vec<String>,
    console_input: TextEdit,
    console_document_id: u64,
}

impl Tab {
    // Only the first history entry of a shell-created tab hosts the start page.
    fn is_start(&self, snapshot: &Snapshot) -> bool {
        self.starts_here
            && !snapshot.can_back
            && matches!(snapshot.url.as_str(), "" | "about:blank")
    }

    fn display_url<'a>(&self, snapshot: &'a Snapshot) -> &'a str {
        if self.is_start(snapshot) {
            ""
        } else {
            &snapshot.url
        }
    }

    fn begin_console_document(&mut self, document_id: u64) {
        if document_id > self.console_document_id {
            self.network.clear();
            self.console.clear();
            self.console_document_id = document_id;
        }
    }

    fn record_console(&mut self, document_id: u64, line: String) {
        self.begin_console_document(document_id);
        if document_id == self.console_document_id {
            self.console.push(line);
            if self.console.len() > 200 {
                self.console.remove(0);
            }
        }
    }
}

pub struct Browser {
    workspace: Workspace,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    address: TextEdit,
    sidebar_open: bool,
    immersive: Option<immersive::Edges>,
    // Saved only while narrow, so manual toggles survive resizing within that range.
    wide_sidebar_open: Option<bool>,
    console_open: bool,
    show_network: bool,
    select: Option<engine::SelectHit>,
    waker: Option<Waker>,
    viewport: (u32, u32),
    environment: Cell<(f32, bool)>,
    applied_environment: (f32, bool),
    wait_for_page: bool,
    initial_url: String,
    status: Option<String>,
}

impl Browser {
    pub fn new(url: String, wait_for_page: bool) -> Self {
        Self {
            workspace: Workspace::default(),
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            address: TextEdit::new(&url),
            sidebar_open: true,
            immersive: None,
            wide_sidebar_open: None,
            console_open: false,
            show_network: false,
            select: None,
            waker: None,
            viewport: (1100, 680),
            environment: Cell::new((1.0, false)),
            applied_environment: (1.0, false),
            wait_for_page,
            initial_url: url,
            status: None,
        }
    }

    fn tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }
    fn answer_script(&mut self, decision: engine::ScriptDecision, tx: &mut Tx) {
        if let Some(reply) = self
            .tabs
            .get_mut(self.active)
            .and_then(|tab| tab.script_prompt.take())
        {
            let _ = reply.send(decision);
            tx.focus("page", false);
        }
    }

    fn send(&mut self, command: Command) {
        if matches!(
            command,
            Command::Navigate(_) | Command::Reload | Command::Back | Command::Forward
        ) {
            if let Some(reply) = self
                .tabs
                .get_mut(self.active)
                .and_then(|tab| tab.script_prompt.take())
            {
                let _ = reply.send(engine::ScriptDecision::Stop);
            }
        }
        if let Some(worker) = self.tab().and_then(|tab| tab.worker.as_ref()) {
            if !worker.send(command) {
                self.status = Some("The page is busy. Try again, or open a new tab.".into());
            }
        }
    }
    fn reveal_tab(&self, tx: &mut Tx) {
        if let Some(tab) = self.tab().filter(|_| self.sidebar_visible()) {
            tx.scroll_into_view(format!("tab-{}", tab.id));
        }
    }
    fn new_tab(&mut self, tx: &mut Tx) {
        self.add_tab(String::new());
        self.focus_address(tx);
        self.reveal_tab(tx);
    }
    fn add_tab(&mut self, url: String) {
        let worker = self.waker.clone().and_then(|wake| {
            match Worker::spawn(wake, !rune::is_headless(), !self.wait_for_page) {
                Ok(worker) => Some(worker),
                Err(error) => {
                    self.status = Some(format!("Could not open tab: {error}"));
                    None
                }
            }
        });
        let id = self.next_id;
        self.next_id += 1;
        self.tabs.push(Tab {
            section: Section::Loose,
            id,
            starts_here: url.is_empty(),
            search: TextEdit::default(),
            worker,
            script_prompt: None,
            snapshot: Snapshot::default(),
            pixels: Pixels::default(),
            favicon: None,
            pip: None,
            last_frame: 0,
            network: Default::default(),
            console: Vec::new(),
            console_input: TextEdit::default(),
            console_document_id: 0,
        });
        self.activate(self.tabs.len() - 1);
        self.configure_active();
        self.send(Command::Navigate(if url.is_empty() {
            "about:blank".into()
        } else {
            url.clone()
        }));
        self.address.replace_text(url);
    }
    fn activate(&mut self, index: usize) {
        self.workspace.expand(&self.tabs[index].section);
        self.workspace.panel = None;
        self.active = index;
        self.select = None;
        for (i, tab) in self.tabs.iter().enumerate() {
            if let Some(worker) = &tab.worker {
                worker.send(Command::Active(i == index));
            }
        }
        if let Some(tab) = self.tab() {
            self.address
                .replace_text(tab.display_url(&tab.snapshot).to_owned());
        }
        self.configure_active();
    }
    fn close_tab(&mut self, id: u64) {
        if let Some(index) = self.tabs.iter().position(|tab| tab.id == id) {
            let tab = self.tabs.remove(index);
            self.workspace.remember(&tab, index);
            if let Section::Group(name) = &tab.section {
                if !self.tabs.iter().any(|t| t.section == tab.section) {
                    self.workspace.folded.remove(name);
                }
            }
            if self.tabs.is_empty() {
                self.add_tab(String::new());
            } else {
                let active = if index < self.active {
                    self.active - 1
                } else {
                    self.active.min(self.tabs.len() - 1)
                };
                self.activate(active);
            }
        }
    }
    fn configure_active(&mut self) {
        let (scale, dark) = self.environment.get();
        self.send(Command::Viewport {
            width: self.viewport.0,
            height: self.viewport.1,
            scale,
            dark,
        });
        self.applied_environment = (scale, dark);
    }
    fn navigate(&mut self, tx: &mut Tx) {
        let url = self.address.text.trim().to_string();
        self.open(url, tx);
    }
    fn open(&mut self, url: String, tx: &mut Tx) {
        if !url.is_empty() {
            self.select = None;
            self.status = None;
            self.send(Command::Navigate(url));
            tx.focus("page", false);
        }
    }
    fn focus_address(&mut self, tx: &mut Tx) {
        if self.immersive.is_some() {
            self.address.focused = true;
        }
        self.address.anchor = 0;
        self.address.focus = self.address.text.len();
        tx.focus("address", true);
    }
}

fn init() -> Browser {
    let args = rune::extra_args();
    let url = args
        .windows(2)
        .find(|a| a[0] == "--url")
        .map(|a| a[1].clone())
        .unwrap_or_default();
    Browser::new(url, args.iter().any(|a| a == "--wait-for-page"))
}

fn setup(state: &mut Browser, waker: Waker) {
    state.waker = Some(waker);
    state.add_tab(state.initial_url.clone());
    if state.wait_for_page {
        if let Some(worker) = state.tab().and_then(|tab| tab.worker.as_ref()) {
            if !worker.synchronize(Duration::from_secs(30)) {
                state.status = Some("Timed out waiting for the page.".into());
            }
        }
    }
}

fn poll(state: &mut Browser, _time: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if state.environment.get() != state.applied_environment {
        state.configure_active();
    }
    if state.wait_for_page {
        if let Some(worker) = state.tab().and_then(|tab| tab.worker.as_ref()) {
            if !worker.synchronize(Duration::from_secs(30)) {
                state.status = Some("Timed out waiting for the page.".into());
            }
        }
    }
    let mut new_tabs = Vec::new();
    for (index, tab) in state.tabs.iter_mut().enumerate() {
        let Some(worker) = &tab.worker else { continue };
        let snapshot = worker.take_snapshot();
        let events = worker.drain_events();
        if let Some(snapshot) = snapshot {
            tab.begin_console_document(snapshot.document_id);
            if let Some(frame) = &snapshot.frame {
                if frame.sequence != tab.last_frame {
                    if frame.layers.is_none() {
                        tab.pixels
                            .set(frame.width, frame.height, frame.rgba.clone());
                    }
                    tab.last_frame = frame.sequence;
                }
            }
            if index == state.active {
                if tab.display_url(&snapshot) != tab.display_url(&tab.snapshot)
                    && !state.address.focused
                {
                    state.address.replace_text(tab.display_url(&snapshot));
                }
                tx.set_title(if snapshot.title.is_empty() {
                    browser_identity::NAME.into()
                } else {
                    format!("{} — {}", snapshot.title, browser_identity::NAME)
                });
            }
            if snapshot.favicon.as_ref().map(std::sync::Arc::as_ptr)
                != tab.snapshot.favicon.as_ref().map(std::sync::Arc::as_ptr)
            {
                tab.favicon = snapshot.favicon.as_ref().map(|icon| {
                    let pixels = Pixels::new();
                    pixels.set(icon.width, icon.height, icon.rgba.clone());
                    pixels
                });
            }
            tab.snapshot = snapshot;
            changed = true;
        }
        pip::sync(tab, state.waker.as_ref());
        changed |= tab.network.drain(&tab.snapshot);
        for event in events {
            match event {
                Event::ScriptPrompt(reply) => {
                    tab.script_prompt = reply;
                    if index == state.active {
                        if tab.script_prompt.is_some() {
                            state.select = None;
                            tx.focus("script-wait", false);
                        } else if matches!(tx.focused(), Some("script-wait" | "script-stop")) {
                            tx.focus("page", false);
                        }
                    }
                }
                Event::LeavePage if index == state.active && tx.focused() == Some("page") => {
                    if state.immersive.is_some() {
                        state.address.focused = true;
                    }
                    tx.focus("address", true);
                }
                Event::Clipboard(value) => tx.copy(value),
                Event::OpenTab(url) if index == state.active => new_tabs.push(url),
                Event::OpenMail(url) if index == state.active => {
                    if let Err(error) = tx.open_url(&url) {
                        tab.record_console(tab.snapshot.document_id, error.to_string());
                    }
                }
                Event::Select(hit) if index == state.active => state.select = Some(hit),
                Event::Console { document_id, line } => tab.record_console(document_id, line),
                _ => {}
            }
            changed = true;
        }
    }
    for url in new_tabs {
        state.add_tab(url);
        state.reveal_tab(tx);
        tx.focus("page", false);
    }
    changed
}

fn button(
    key: impl Into<String>,
    label: &str,
    enabled: bool,
    dark: bool,
    action: impl Fn(&mut Browser, &mut Tx) + 'static,
) -> El {
    let theme = tok::theme(dark);
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .disabled(!enabled)
        .h(30.0)
        .min_w(32.0)
        .px(9.0)
        .center()
        .radius(6.0)
        .fill(theme.card)
        .hover(theme.control_off)
        .child(text(label).font(type_::LABEL).color(if enabled {
            theme.text
        } else {
            theme.text_secondary
        }))
        .on_press_tx(action)
}

fn script_dialog(dark: bool) -> El {
    let theme = tok::theme(dark);
    let actions = row()
        .w_full()
        .justify_end()
        .gap(8.0)
        .child(
            button("script-stop", "Stop", true, dark, |s, tx| {
                s.answer_script(engine::ScriptDecision::Stop, tx)
            })
            .border(1.0, theme.card_border),
        )
        .child(
            button("script-wait", "Wait", true, dark, |s, tx| {
                s.answer_script(engine::ScriptDecision::Wait, tx)
            })
            .fill(theme.control_off),
        );
    el().key("page")
        .center()
        .fill(theme.bg)
        .radius(11.0)
        .padding(12.0)
        .child(
            col()
                .key("script-dialog")
                .role("dialog")
                .label("Page unresponsive")
                .w_full()
                .max_w(352.0)
                .padding(20.0)
                .gap(12.0)
                .radius(12.0)
                .fill(theme.card)
                .border(1.0, theme.card_border)
                .child(
                    text("Page unresponsive")
                        .font(tok::TextStyle::new(17.0, 600.0))
                        .color(theme.text),
                )
                .child(
                    text("You can wait for this page to respond or stop its scripts.")
                        .font(type_::BODY)
                        .color(theme.text_secondary)
                        .wrap(),
                )
                .child(actions),
        )
}

fn view(state: &Browser, cx: &mut Cx<Browser>) -> El {
    let env = cx.env();
    let dark = state.workspace.dark.unwrap_or(env.system_dark);
    state.environment.set((env.scale, dark));
    let theme = tok::theme(dark);
    let snapshot = state.tab().map(|tab| &tab.snapshot);
    let chrome = chrome::Chrome::new(dark);
    cx.caption_color(chrome.ink);
    let immersive = state.immersive.is_some();
    let mut page = el()
        .key("page")
        .role("document")
        .label("Web page")
        .focusable(true)
        .min_h(1.0)
        .fill(rune::Color::WHITE)
        .ime_cursor()
        .on_drag(|s: &mut Browser, drag, tx| {
            let scale = s.environment.get().0;
            let (x, y) = (drag.x * scale, drag.y * scale);
            match drag.phase {
                Phase::Down => {
                    tx.focus("page", false);
                    s.select = None;
                    s.send(Command::ClearSelection);
                    s.send(Command::Mouse {
                        kind: "mousedown".into(),
                        x,
                        y,
                    });
                    s.send(Command::SelectionStart { x, y });
                }
                Phase::Move => {
                    s.send(Command::SelectionExtend { x, y });
                }
                Phase::Up => {
                    s.send(Command::Mouse {
                        kind: "mouseup".into(),
                        x,
                        y,
                    });
                    if !drag.cancelled() && drag.dx.hypot(drag.dy) < 4.0 {
                        s.send(Command::Click {
                            x,
                            y,
                            modifiers: page_modifiers(tx.mods()),
                        });
                        if drag.clicks == 2 {
                            s.send(Command::Mouse {
                                kind: "dblclick".into(),
                                x,
                                y,
                            });
                        }
                    }
                }
            }
            tx.live_only();
        })
        .on_pointer_move_local(|s: &mut Browser, event, tx| {
            let scale = s.environment.get().0;
            s.send(Command::Move {
                x: event.x * scale,
                y: event.y * scale,
            });
            tx.live_only();
        })
        .on_secondary_press_local(|s: &mut Browser, event, _| {
            let scale = s.environment.get().0;
            s.send(Command::Mouse {
                kind: "contextmenu".into(),
                x: event.x * scale,
                y: event.y * scale,
            });
        })
        .on_wheel(|s: &mut Browser, event, tx| {
            let scale = s.environment.get().0;
            s.send(Command::Wheel {
                x: event.x * scale,
                y: event.y * scale,
                dx: -event.dx * scale,
                dy: -event.dy * scale,
            });
            tx.live_only();
            true
        })
        .on_key(page_key);
    if let Some(tab) = state.tab() {
        page = if tab.script_prompt.is_some() {
            script_dialog(dark)
        } else if tab.is_start(&tab.snapshot) {
            chrome.start_page(tab)
        } else {
            if tab
                .snapshot
                .frame
                .as_ref()
                .is_some_and(|f| f.layers.is_some())
            {
                page.effect(compositor::PAGE)
            } else {
                page.pixels(&tab.pixels)
            }
        };
    }
    if !immersive {
        page = page.clip_rounded(14.0);
    }
    page = page.on_layout_tx(move |s: &mut Browser, rect, tx| {
        let size = (
            rect[2].round().max(1.0) as u32,
            rect[3].round().max(1.0) as u32,
        );
        if size != s.viewport || s.environment.get() != s.applied_environment {
            s.viewport = size;
            s.configure_active();
        }
        tx.live_only();
    });
    let gateway_status = snapshot
        .and_then(|s| s.gateway.as_ref())
        .map(|g| format!("Via {} · Content not independently verified", g.provider));
    let status = state
        .status
        .as_deref()
        .or_else(|| snapshot.and_then(|s| s.error.as_deref()))
        .or_else(|| snapshot.and_then(|s| s.hover_link.as_deref()))
        .unwrap_or(if snapshot.is_some_and(|s| s.loading) {
            "Loading…"
        } else if snapshot.is_some_and(|s| s.verified_ipfs) {
            "Document verified against its IPFS content identifier"
        } else {
            gateway_status.as_deref().unwrap_or("")
        });
    let mut content = row().w_full().min_h(0.0).grow(1.0).gap(10.0);
    if !immersive && state.sidebar_open {
        content = content.child(chrome.sidebar(state));
    }
    let mut root = col()
        .key("browser")
        // Measure the window, since toggling the sidebar changes the page width.
        .on_layout_tx(|s: &mut Browser, [_, _, width, _], tx| {
            const NARROW_WIDTH: f32 = 800.0;
            match (width < NARROW_WIDTH, s.wide_sidebar_open) {
                (true, None) => {
                    s.wide_sidebar_open = Some(s.sidebar_open);
                    s.sidebar_open = false;
                }
                (false, Some(open)) => {
                    s.wide_sidebar_open = None;
                    s.sidebar_open = open;
                    s.reveal_tab(tx);
                }
                _ => tx.live_only(),
            }
        })
        .w_full()
        .h_full()
        .min_h(0.0)
        // Rune routes non-editor paste to the application root, rather than
        // bubbling it through the focused element's ancestors.
        .on_paste(|s: &mut Browser, value, tx| {
            if tx.focused() == Some("page") {
                s.send(Command::Text(value.into()));
            }
        })
        .linear_gradient(
            144_f32.to_radians(),
            [
                (0.0, chrome.top),
                (0.47, chrome.middle),
                (1.0, chrome.bottom),
            ],
        );
    if !immersive {
        root = root
            .px(if state.wide_sidebar_open.is_some() {
                8.0
            } else {
                10.0
            })
            .pb(10.0)
            .child(chrome.toolbar(state, cx.chrome_insets()));
    }
    root = root.child(content.child(page.min_w(0.0).grow(1.0).h_full()));
    if let Some(select) = &state.select {
        let node_id = select.node_id;
        let mut options = row()
            .key("select-options")
            .w_full()
            .gap(4.0)
            .padding(6.0)
            .fill(theme.card);
        for (index, label) in select.options.iter().enumerate() {
            options = options.child(button(
                format!("option-{index}"),
                label,
                true,
                dark,
                move |s, tx| {
                    s.send(Command::Select { node_id, index });
                    s.select = None;
                    tx.focus("page", false);
                },
            ));
        }
        root = root.child(options);
    }
    if let Some(tab) = state.tab().filter(|_| state.console_open) {
        let tabs = row()
            .w_full()
            .center_y()
            .gap(4.0)
            .fill(theme.card)
            .child(
                button("tools-console", "Console", true, dark, |s, _| {
                    s.show_network = false
                })
                .fill(if state.show_network {
                    theme.card
                } else {
                    theme.control_off
                }),
            )
            .child(
                button("tools-network", "Network", true, dark, |s, _| {
                    s.show_network = true
                })
                .fill(if state.show_network {
                    theme.control_off
                } else {
                    theme.card
                }),
            );
        if state.show_network {
            root = root.child(tab.network.view(
                tabs,
                dark,
                state.viewport.0
                    + if !immersive && state.sidebar_open {
                        state.sidebar_width() as u32 + 10
                    } else {
                        0
                    },
            ));
        } else {
            root = root.child(tabs);
            let output = tab
                .console
                .iter()
                .rev()
                .take(6)
                .rev()
                .cloned()
                .collect::<Vec<_>>()
                .join("\n");
            root = root.child(
                col()
                    .key("console")
                    .w_full()
                    .h(160.0)
                    .padding(8.0)
                    .gap(6.0)
                    .fill(theme.card)
                    .child(
                        text(output)
                            .key("console-output")
                            .font(type_::LABEL)
                            .color(theme.text)
                            .grow(1.0),
                    )
                    .child(
                        text_input(&tab.console_input, type_::BODY)
                            .key("console-input")
                            .single_line()
                            .label("JavaScript console")
                            .h(30.0)
                            .w_full()
                            .fill(theme.bg)
                            .color(theme.text)
                            .on_edit(|s: &mut Browser| &mut s.tabs[s.active].console_input)
                            .on_input_key(shortcuts)
                            .on_submit(|s: &mut Browser, _| {
                                let code = s.tabs[s.active].console_input.text.clone();
                                s.send(Command::Eval(code));
                                s.tabs[s.active].console_input.replace_text("");
                            }),
                    ),
            );
        }
    }
    // A hovered link must not resize the document under the pointer.
    if !status.is_empty()
        && (!immersive
            || state.status.is_some()
            || snapshot.is_some_and(|s| s.error.is_some() || s.gateway.is_some()))
    {
        root = root.child(
            text(status)
                .key("status")
                .pin(Some(10.0), None, None, Some(3.0))
                .max_w(state.viewport.0 as f32)
                .truncate()
                .font(type_::LABEL)
                .color(theme.text_secondary)
                .fill(theme.card)
                .radius(6.0)
                .h(24.0)
                .px(8.0),
        );
    }
    if let Some(edges) = &state.immersive {
        root = edges.overlays(root, state, &chrome, cx.chrome_insets());
    }
    if let Some(panel) = state.workspace.panel {
        root = root.child(chrome.panel(state, panel));
    }
    root
}

fn shortcuts(state: &mut Browser, event: &KeyEvent, tx: &mut Tx) -> bool {
    if state.tab().is_some_and(|tab| tab.script_prompt.is_some())
        && matches!(event.key, Key::Escape)
    {
        state.answer_script(engine::ScriptDecision::Wait, tx);
        return true;
    }
    if state.workspace.panel.is_some() {
        return false;
    }
    if matches!(event.key, Key::Function(11)) {
        tx.toggle_full_screen();
        return true;
    }
    if event.is_command('f') && event.mods.shift {
        state.toggle_immersive(tx);
        return true;
    }
    if state.immersive.is_some() && state.address.focused && matches!(event.key, Key::Escape) {
        if let Some(tab) = state.tab() {
            state
                .address
                .replace_text(tab.display_url(&tab.snapshot).to_owned());
        }
        tx.focus("page", false);
        return true;
    }
    if event.is_command('k') {
        state.show_panel(Panel::Find, tx);
        return true;
    }
    if event.is_command('t') && event.mods.shift {
        if let Some(entry) = state.workspace.closed.first() {
            state.reopen(entry.id, tx);
        }
        return true;
    }
    if event.is_command('l') {
        state.focus_address(tx);
        return true;
    }
    if event.is_command('t') {
        state.new_tab(tx);
        return true;
    }
    if event.is_command('w') {
        if let Some(id) = state.tab().map(|t| t.id) {
            state.close_tab(id);
            state.reveal_tab(tx);
        }
        return true;
    }
    if event.is_command('r') || matches!(event.key, Key::Function(5)) {
        state.send(Command::Reload);
        return true;
    }
    if matches!(event.key, Key::Function(12)) {
        state.console_open = !state.console_open;
        return true;
    }
    if event.mods.ctrl && matches!(event.key, Key::Tab) && !state.tabs.is_empty() {
        let step = if event.mods.shift {
            state.tabs.len() - 1
        } else {
            1
        };
        state.activate((state.active + step) % state.tabs.len());
        state.reveal_tab(tx);
        return true;
    }
    // macOS Option+Arrow belongs to word editing. Browser history uses Command+brackets
    // there; Windows/Linux use bare Alt+Arrow, even while a text field is focused.
    let history_back = if cfg!(target_os = "macos") {
        if event.is_command('[') {
            Some(true)
        } else if event.is_command(']') {
            Some(false)
        } else {
            None
        }
    } else if event.mods.alt
        && !event.mods.ctrl
        && !event.mods.cmd
        && !event.mods.logo
        && !event.mods.shift
        && matches!(event.key, Key::Left | Key::Right)
    {
        Some(matches!(event.key, Key::Left))
    } else {
        None
    };
    if let Some(back) = history_back {
        if state.tab().is_some_and(|tab| {
            if back {
                tab.snapshot.can_back
            } else {
                tab.snapshot.can_forward
            }
        }) {
            state.select = None;
            state.status = None;
            state.send(if back {
                Command::Back
            } else {
                Command::Forward
            });
            // Navigation ends address editing so the arriving URL can replace its old value.
            tx.focus("page", false);
        }
        return true;
    }
    false
}

fn page_modifiers(mods: rune::Mods) -> engine::KeyInput {
    engine::KeyInput {
        shift: mods.shift,
        ctrl: mods.ctrl,
        alt: mods.alt,
        meta: mods.logo,
        ..Default::default()
    }
}

fn page_key(state: &mut Browser, event: &KeyEvent, tx: &mut Tx) -> bool {
    if shortcuts(state, event, tx) {
        return true;
    }
    if matches!(event.key, Key::Tab) && !event.mods.ctrl && !event.mods.cmd && !event.mods.alt {
        state.send(Command::Tab {
            backward: event.mods.shift,
        });
        return true;
    }
    if event.is_command('c') {
        state.send(Command::CopySelection);
        return true;
    }
    if matches!(event.key, Key::Escape) {
        state.select = None;
        state.send(Command::ClearSelection);
        return true;
    }
    if let Key::Text(value) = &event.key {
        if !event.mods.cmd || (event.mods.ctrl && event.mods.alt) {
            state.send(Command::Text(value.clone()));
            return true;
        }
    }
    let key = match event.key {
        Key::Enter => "Enter",
        Key::Backspace => "Backspace",
        Key::Delete => "Delete",
        Key::Left => "ArrowLeft",
        Key::Right => "ArrowRight",
        Key::Up => "ArrowUp",
        Key::Down => "ArrowDown",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        _ => return false,
    };
    // Enter also activates a focused button. The engine ignores it without a target.
    if !matches!(event.key, Key::Enter)
        && !state
            .tab()
            .is_some_and(|t| t.snapshot.text_focus || t.snapshot.list_box_focus)
    {
        let dy = match event.key {
            Key::Down => 40.0,
            Key::Up => -40.0,
            Key::PageDown => state.viewport.1 as f32 * 0.9,
            Key::PageUp => -(state.viewport.1 as f32) * 0.9,
            Key::Home => -1e7,
            Key::End => 1e7,
            _ => return false,
        };
        state.send(Command::Scroll(dy * state.environment.get().0));
    } else {
        state.send(Command::Key {
            modifiers: page_modifiers(event.mods),
            key: key.into(),
            code: key.into(),
        });
    }
    true
}

fn on_ime(state: &mut Browser, event: &rune::Ime, tx: &mut Tx) -> bool {
    if tx.focused() != Some("page") {
        return false;
    }
    if let rune::Ime::Commit(text) = event {
        state.send(Command::Text(text.clone()));
    }
    true
}

pub fn app() -> rune::App<Browser> {
    rune::App::new(AppSpec {
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(shortcuts),
        min_size: Some((640.0, 400.0)),
        ..AppSpec::new(browser_identity::NAME, (1120.0, 800.0), init, view)
    })
    .compositor(compositor::PageCompositor::default())
    .chrome(rune::Chrome {
        full_size_content: false,
        ..rune::Chrome::default()
    })
    .titlebar(rune::Titlebar::new(chrome::TOOLBAR_HEIGHT).traffic_lights(15.0, 25.0))
    .on_ime(on_ime)
}

#[cfg(test)]
#[path = "ui_tests.rs"]
mod ui_tests;
