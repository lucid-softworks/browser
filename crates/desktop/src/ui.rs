//! Rune desktop chrome. Page pixels and input cross only the toolkit-independent worker boundary.
use std::cell::Cell;
use std::time::Duration;

use rune::tok::{self, type_};
use rune::{
    col, el, row, text, text_input, AppSpec, Cx, El, Key, KeyEvent, Phase, Pixels, TextEdit, Tx,
    Waker,
};

use crate::platform::{Review, StoreEvent};
use crate::worker::{Command, Event, Snapshot, Worker};

mod chrome;

struct Tab {
    group: Option<u64>,
    pinned: bool,
    zoom: f32,
    id: u64,
    worker: Option<Worker>,
    snapshot: Snapshot,
    pixels: Pixels,
    popup: Pixels,
    last_frame: u64,
    console: Vec<String>,
    console_input: TextEdit,
    console_document_id: u64,
}

impl Tab {
    fn begin_console_document(&mut self, document_id: u64) {
        if document_id > self.console_document_id {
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

#[path = "groups.rs"]
mod groups;
#[path = "omnibox.rs"]
mod omnibox;
#[path = "windows.rs"]
mod windows;

pub struct Browser {
    window: windows::Window,
    groups: std::collections::BTreeMap<u64, serde_json::Value>,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    address: TextEdit,
    sidebar_open: bool,
    keyword: omnibox::Input,
    console_open: bool,
    select: Option<engine::SelectHit>,
    waker: Option<Waker>,
    viewport: (u32, u32),
    environment: Cell<(f32, bool)>,
    applied_environment: (f32, bool),
    wait_for_page: bool,
    initial_url: String,
    status: Option<String>,
    store: Option<std::sync::mpsc::Receiver<StoreEvent>>,
    review: Option<Review>,
    installed: Vec<engine::Extension>,
}

impl Browser {
    pub fn new(url: String, wait_for_page: bool) -> Self {
        Self {
            window: windows::Window::default(),
            groups: Default::default(),
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            address: TextEdit::new(&url),
            sidebar_open: true,
            keyword: Default::default(),
            console_open: false,
            select: None,
            waker: None,
            viewport: (1100, 680),
            environment: Cell::new((1.0, false)),
            applied_environment: (1.0, false),
            wait_for_page,
            initial_url: url,
            status: None,
            store: None,
            review: None,
            installed: vec![],
        }
    }

    fn tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }
    fn send(&mut self, command: Command) {
        if let Some(worker) = self.tab().and_then(|tab| tab.worker.as_ref()) {
            if !worker.send(command) {
                self.status = Some("The page is busy. Try again, or open a new tab.".into());
            }
        }
    }
    fn reveal_tab(&self, tx: &mut Tx) {
        if let Some(tab) = self.tab().filter(|_| self.sidebar_open) {
            tx.scroll_into_view(format!("tab-{}", tab.id));
        }
    }
    fn new_tab(&mut self, tx: &mut Tx) {
        self.add_tab("about:blank".into());
        self.focus_address(tx);
        self.reveal_tab(tx);
    }
    fn add_tab(&mut self, url: String) {
        let worker = self
            .waker
            .clone()
            .and_then(|wake| match Worker::spawn(wake) {
                Ok(worker) => Some(worker),
                Err(error) => {
                    self.status = Some(format!("Could not open tab: {error}"));
                    None
                }
            });
        let id = (self.window.id - 1) * 1_000_000 + self.next_id;
        self.next_id += 1;
        self.tabs.push(Tab {
            group: None,
            pinned: false,
            zoom: 1.,
            id,
            worker,
            snapshot: Snapshot::default(),
            pixels: Pixels::default(),
            popup: Pixels::default(),
            last_frame: 0,
            console: Vec::new(),
            console_input: TextEdit::default(),
            console_document_id: 0,
        });
        let _ = self.send_to_tab(id, Command::BindTab(id));
        self.activate(self.tabs.len() - 1);
        self.configure_active();
        for extension in self.installed.clone() {
            self.send(Command::Enable(extension));
        }
        self.send(Command::Navigate(url.clone()));
        self.address.replace_text(url);
    }
    fn activate(&mut self, index: usize) {
        self.active = index;
        self.publish_window(None);
        self.select = None;
        for (i, tab) in self.tabs.iter().enumerate() {
            if let Some(worker) = &tab.worker {
                worker.send(Command::Active(i == index));
                if self.console_open {
                    worker.send(Command::Console(i == index));
                }
            }
        }
        if let Some(tab) = self.tab() {
            self.address.replace_text(tab.snapshot.url.clone());
        }
        self.configure_active();
    }
    fn send_to_tab(&self, id: u64, command: Command) -> Result<(), String> {
        if self
            .tabs
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| t.worker.as_ref())
            .is_some_and(|worker| worker.send(command))
        {
            Ok(())
        } else {
            Err("Tab is busy or closed".into())
        }
    }
    fn tab_operation(&mut self, op: &engine::TabOperation) -> Result<Option<(u64, bool)>, String> {
        use engine::TabOperation::*;
        let index = |id: &u64| {
            self.tabs
                .iter()
                .position(|t| t.id == *id)
                .ok_or("Tab closed")
        };
        match op {
            Permission(_) | Group { .. } | Transfer(..) | Window { .. } => unreachable!(),
            Create {
                url,
                active,
                pinned,
                index: desired,
            } => {
                let previous = self.tabs[self.active].id;
                self.add_tab(url.clone());
                let new = self.tab().ok_or("Could not create tab")?;
                let id = new.id;
                if new.worker.is_none() {
                    return Err("Could not start tab".into());
                }
                self.position_tab(self.active, *pinned, desired.unwrap_or(usize::MAX));
                if !active {
                    self.activate(self.tabs.iter().position(|t| t.id == previous).unwrap())
                }
                Ok(Some((id, *active)))
            }
            Zoom(id, zoom) => {
                let i = index(id)?;
                self.send_to_tab(*id, self.viewport_command(*zoom))?;
                self.tabs[i].zoom = *zoom;
                self.publish_presentation(i);
                Ok(None)
            }
            Update {
                id,
                url,
                activate,
                pinned,
                ..
            } => {
                let mut i = index(id)?;
                if let Some(url) = url {
                    self.send_to_tab(*id, Command::Navigate(url.clone()))?;
                }
                if let Some(pinned) = pinned.filter(|v| *v != self.tabs[i].pinned) {
                    i = self.position_tab(i, pinned, if pinned { usize::MAX } else { 0 });
                }
                if *activate {
                    self.activate(i)
                }
                Ok(Some((*id, self.active == i)))
            }
            History(id, back) => {
                let snapshot = &self.tabs[index(id)?].snapshot;
                if !if *back {
                    snapshot.can_back
                } else {
                    snapshot.can_forward
                } {
                    return Err("No history entry".into());
                }
                self.send_to_tab(
                    *id,
                    if *back {
                        Command::Back
                    } else {
                        Command::Forward
                    },
                )?;
                Ok(None)
            }
            Move(id, to) => {
                let from = index(id)?;
                let to = self.position_tab(
                    from,
                    self.tabs[from].pinned,
                    usize::try_from(*to).unwrap_or(usize::MAX),
                );
                Ok(Some((*id, self.active == to)))
            }
            Duplicate(id) => {
                let url = &self.tabs[index(id)?].snapshot.url;
                if url != "about:blank"
                    && !url.starts_with("https://")
                    && !url.starts_with("http://")
                {
                    return Err("This tab cannot be duplicated".into());
                }
                self.add_tab(url.clone());
                let tab = self
                    .tab()
                    .filter(|t| t.worker.is_some())
                    .ok_or("Could not duplicate tab")?;
                Ok(Some((tab.id, true)))
            }
            Reload(id) => {
                self.send_to_tab(*id, Command::Reload)?;
                Ok(None)
            }
            Remove(ids) => {
                for id in ids {
                    index(id)?;
                }
                for id in ids {
                    self.close_tab(*id);
                }
                Ok(None)
            }
        }
    }
    fn position_tab(&mut self, from: usize, pinned: bool, want: usize) -> usize {
        let active = self.tabs[self.active].id;
        let mut tab = self.tabs.remove(from);
        tab.pinned = pinned;
        tab.group = None;
        let id = tab.id;
        let to = self.insertion_index(pinned, want);
        self.tabs.insert(to, tab);
        self.active = self.tabs.iter().position(|t| t.id == active).unwrap();
        self.publish_window((from != to).then_some((id, from)));
        self.sync_groups(None);
        self.publish_presentation(to);
        to
    }
    fn insertion_index(&self, pinned: bool, want: usize) -> usize {
        let boundary = self.tabs.partition_point(|t| t.pinned);
        if pinned {
            want.min(boundary)
        } else {
            let mut to = want.clamp(boundary, self.tabs.len());
            while to > 0
                && to < self.tabs.len()
                && self.tabs[to].group.is_some()
                && self.tabs[to].group == self.tabs[to - 1].group
            {
                to += 1
            }
            to
        }
    }
    fn close_tab(&mut self, id: u64) {
        if let Some(index) = self.tabs.iter().position(|tab| tab.id == id) {
            self.tabs.remove(index);
            self.sync_groups(None);
            if self.tabs.is_empty() {
                self.add_tab("about:blank".into());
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
    fn viewport_command(&self, zoom: f32) -> Command {
        Command::Viewport {
            width: (self.viewport.0 as f32 / zoom).round().max(1.) as u32,
            height: (self.viewport.1 as f32 / zoom).round().max(1.) as u32,
            scale: self.environment.get().0 * zoom,
        }
    }
    fn configure_active(&mut self) {
        let (scale, dark) = self.environment.get();
        self.send(self.viewport_command(self.tab().map_or(1., |tab| tab.zoom)));
        self.send(Command::Appearance(dark));
        self.applied_environment = (scale, dark);
    }
    fn navigate(&mut self, tx: &mut Tx) {
        self.update_keyword(true);
        if self.accept_keyword(self.keyword.selected, tx) {
            return;
        }
        let url = self.address.text.trim().to_string();
        if !url.is_empty() {
            self.select = None;
            self.status = None;
            self.send(Command::Navigate(url));
            tx.focus("page", false);
        }
    }
    fn focus_address(&mut self, tx: &mut Tx) {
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
        .unwrap_or_else(|| "about:blank".into());
    Browser::new(url, args.iter().any(|a| a == "--wait-for-page"))
}

fn setup(state: &mut Browser, waker: Waker) {
    if state.window.id == 1 {
        state.store = Some(crate::platform::store_events(waker.clone()));
    }
    state.window.register(waker.clone());
    state.waker = Some(waker.clone());
    if state.tabs.is_empty() {
        state.add_tab(state.initial_url.clone());
    } else {
        if let Some(worker) = &state.tabs[0].worker {
            worker.set_repaint(waker)
        }
        state.activate(0);
    }
    for url in std::mem::take(&mut state.window.extra_urls) {
        state.add_tab(url);
    }
    if state.tabs.len() > 1 {
        state.activate(0)
    }
    state.window_created();
    if state.wait_for_page {
        if let Some(worker) = state.tab().and_then(|tab| tab.worker.as_ref()) {
            if !worker.synchronize(Duration::from_secs(30)) {
                state.status = Some("Timed out waiting for the page.".into());
            }
        }
    }
}

fn poll(state: &mut Browser, _time: f64, tx: &mut Tx) -> bool {
    let mut requests = vec![];
    let mut changed = state.poll_window(&mut requests, tx);
    if state
        .review
        .as_ref()
        .and_then(|r| r.cancelled.as_ref())
        .is_some_and(|test| test())
    {
        state.review.take().unwrap().respond(false);
        changed = true;
    }
    while let Some(event) = state.store.as_ref().and_then(|rx| rx.try_recv().ok()) {
        changed = true;
        match event {
            StoreEvent::Review(review) => {
                if let Some(old) = state.review.replace(review) {
                    old.respond(false)
                }
            }
            StoreEvent::Uninstalled(url) => state.add_tab(url),
            StoreEvent::Status(status) => state.status = Some(status),
            StoreEvent::Enabled(extension) => {
                let ready = state.install_everywhere(extension);
                state.status = Some(
                    if ready {
                        "Extension installed. Reload open pages to apply it."
                    } else {
                        "Extension installed. Reopen busy tabs to apply it."
                    }
                    .into(),
                );
            }
        }
    }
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
    let mut titles = vec![];
    for (index, tab) in state.tabs.iter_mut().enumerate() {
        let Some(worker) = &tab.worker else { continue };
        let snapshot = worker.take_snapshot();
        let events = worker.drain_events();
        if let Some(snapshot) = snapshot {
            tab.begin_console_document(snapshot.document_id);
            if let Some(popup) = &snapshot.popup {
                tab.popup.set(popup.width, popup.height, popup.rgba.clone());
            }
            if let Some(frame) = &snapshot.frame {
                if frame.sequence != tab.last_frame {
                    tab.pixels
                        .set(frame.width, frame.height, frame.rgba.clone());
                    tab.last_frame = frame.sequence;
                }
            }
            if index == state.active {
                if snapshot.url != tab.snapshot.url && !state.address.focused {
                    state.address.replace_text(&snapshot.url);
                }
                tx.set_title(if snapshot.title.is_empty() {
                    "Browser".into()
                } else {
                    format!("{} — Browser", snapshot.title)
                });
            }
            if tab.snapshot.title != snapshot.title {
                titles.push(index)
            }
            tab.snapshot = snapshot;
            changed = true;
        }
        for event in events {
            match event {
                Event::TabRequest(request) => requests.push(request),
                Event::Clipboard(value) => tx.copy(value),
                Event::Select(hit) if index == state.active => state.select = Some(hit),
                Event::Console { document_id, line } => tab.record_console(document_id, line),
                _ => {}
            }
            changed = true;
        }
    }
    for i in titles {
        state.publish_presentation(i)
    }
    for request in requests {
        if request.window_id != state.window.id {
            windows::route(request);
            continue;
        }
        if matches!(request.operation, engine::TabOperation::Group { .. }) {
            state.group_request(request);
            continue;
        }
        if matches!(request.operation, engine::TabOperation::Transfer(..)) {
            state.transfer(request);
            continue;
        }
        if matches!(request.operation, engine::TabOperation::Window { .. }) {
            state.window_operation(request, tx);
            continue;
        }
        if matches!(request.operation, engine::TabOperation::Permission(_)) {
            if state.review.is_none() {
                state.review = Some(Review::access(request));
            } else {
                request.decide(false);
            }
            continue;
        }
        let result = state.tab_operation(&request.operation);
        // Resolve only once the tab has published its mute state to every extension.
        if let (Ok(Some((id, active))), engine::TabOperation::Update { mute: Some(_), .. }) =
            (&result, &request.operation)
        {
            let _ = state.send_to_tab(*id, Command::Mute(Box::new(request), *active));
        } else {
            request.complete(result);
        }
    }
    changed | state.update_keyword(state.address.focused)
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

fn view(state: &Browser, cx: &mut Cx<Browser>) -> El {
    let env = cx.env();
    state.environment.set((env.scale, env.system_dark));
    let dark = env.system_dark;
    let theme = tok::theme(dark);
    let snapshot = state.tab().map(|tab| &tab.snapshot);
    let chrome = chrome::Chrome::new(dark);
    let mut toolbar = chrome.toolbar(state);
    if let Some(tab) = state.tab() {
        if tab.snapshot.recording {
            toolbar = toolbar.child(
                button("stop-recording", "Stop sharing", true, dark, |s, _| {
                    s.send(Command::StopRecording)
                })
                .fill(rune::oklch(if dark { 0.35 } else { 0.86 }, 0.12, 25.)),
            );
        }
        for (index, label, style) in &tab.snapshot.actions {
            let index = *index;
            let mut action = row()
                .key(format!("extension-{index}"))
                .role("button")
                .label(label)
                .focusable(true)
                .h(30.)
                .min_w(32.)
                .px(6.)
                .gap(4.)
                .center()
                .radius(6.)
                .fill(chrome.surface)
                .hover(theme.control_off)
                .on_press_tx(move |s: &mut Browser, _| s.send(Command::ExtensionAction(index)));
            if let Some(icon) = &style.icon {
                let pixels = Pixels::default();
                pixels.set(32, 32, icon.to_vec());
                action = action.child(el().w(20.).h(20.).pixels(&pixels));
            } else {
                let title = label
                    .strip_suffix(&format!(" ({})", style.badge))
                    .unwrap_or(label);
                action = action.child(
                    text(title.chars().take(24).collect::<String>())
                        .font(type_::LABEL)
                        .color(theme.text),
                );
            }
            if !style.badge.is_empty() {
                let color = |[r, g, b, a]: [u8; 4]| {
                    rune::color::hex(&format!("#{r:02x}{g:02x}{b:02x}"))
                        .unwrap()
                        .alpha(a as f32 / 255.)
                };
                action = action.child(
                    el().px(4.)
                        .h(18.)
                        .center()
                        .radius(4.)
                        .fill(color(style.background))
                        .child(
                            text(style.badge.chars().take(6).collect::<String>())
                                .font(type_::LABEL)
                                .color(color(style.foreground)),
                        ),
                );
            }
            toolbar = toolbar.child(action);
        }
    }
    let mut page = el()
        .key("page")
        .role("document")
        .label("Web page")
        .focusable(true)
        .min_h(1.0)
        .fill(rune::Color::WHITE)
        .clip_rounded(11.0)
        .ime_cursor()
        .on_layout_tx(move |s: &mut Browser, rect, tx| {
            let size = (
                rect[2].round().max(1.0) as u32,
                rect[3].round().max(1.0) as u32,
            );
            if size != s.viewport || s.environment.get() != s.applied_environment {
                s.viewport = size;
                s.configure_active();
            }
            tx.live_only();
        })
        .on_drag(|s: &mut Browser, drag, tx| {
            let scale = s.environment.get().0;
            let (x, y) = (drag.x * scale, drag.y * scale);
            match drag.phase {
                Phase::Down => {
                    if s.tab()
                        .is_some_and(|t| t.snapshot.popup.is_some() && !t.snapshot.side)
                    {
                        s.send(Command::ClosePopup);
                    }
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
                        s.send(Command::Click { x, y });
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
            s.send(Command::Scroll(-event.dy * s.environment.get().0));
            tx.live_only();
            true
        })
        .on_key(page_key);
    if let Some(tab) = state.tab() {
        page = page.pixels(&tab.pixels);
    }
    if let Some(tab) = state.tab().filter(|tab| tab.snapshot.popup.is_some()) {
        let popup = el()
            .key("extension-popup")
            .role("document")
            .label("Extension popup")
            .focusable(true)
            .w(320.)
            .h(360.)
            .fill(rune::Color::WHITE)
            .pixels(&tab.popup)
            .on_drag(|s: &mut Browser, drag, tx| {
                if matches!(drag.phase, Phase::Down) {
                    tx.focus("extension-popup", false);
                }
                if matches!(drag.phase, Phase::Up)
                    && !drag.cancelled()
                    && drag.dx.hypot(drag.dy) < 4.
                {
                    s.send(Command::PopupClick(drag.x, drag.y));
                }
            })
            .on_wheel(|s: &mut Browser, event, _| {
                s.send(Command::PopupScroll(-event.dy));
                true
            })
            .on_key(|s: &mut Browser, event, tx| {
                let key = match &event.key {
                    Key::Escape => {
                        s.send(Command::ClosePopup);
                        tx.focus("page", false);
                        return true;
                    }
                    Key::Text(v) => v.clone(),
                    Key::Enter => "Enter".into(),
                    Key::Backspace => "Backspace".into(),
                    _ => return false,
                };
                s.send(Command::PopupKey(key));
                true
            });
        let panel = chrome.extension_panel(popup, tab.snapshot.side);
        page = row()
            .grow(1.)
            .min_h(1.)
            .child(page.min_w(1.).grow(1.).h_full())
            .child(panel);
    }
    let status = state
        .status
        .as_deref()
        .or_else(|| snapshot.and_then(|s| s.error.as_deref()))
        .or_else(|| snapshot.and_then(|s| s.hover_link.as_deref()))
        .unwrap_or(if snapshot.is_some_and(|s| s.loading) {
            "Loading…"
        } else {
            "Ready"
        });
    let mut content = row().w_full().min_h(0.0).grow(1.0).gap(10.0);
    if state.sidebar_open {
        content = content.child(chrome.sidebar(state, dark));
    }
    let mut root = col()
        .key("browser")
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
        .gradient(chrome.top, chrome.bottom)
        .px(8.0)
        .child(toolbar);
    if state.review.is_none() && state.keyword.session.is_some() {
        root = root.child(state.keyword.view(dark));
    }
    if let Some(review) = &state.review {
        let start = review.page * 5;
        let more = start + 5 < review.lines.len();
        let mut panel = col()
            .key("extension-review")
            .w_full()
            .padding(10.)
            .gap(4.)
            .fill(theme.card)
            .child(
                text("Review extension access")
                    .font(type_::BODY)
                    .color(theme.text),
            );
        for line in review.lines.iter().skip(start).take(5) {
            panel = panel.child(text(line.clone()).font(type_::LABEL).color(theme.text));
        }
        let mut controls =
            row()
                .gap(8.)
                .child(button("deny-extension", "Cancel", true, dark, |s, _| {
                    if let Some(r) = s.review.take() {
                        r.respond(false)
                    }
                }));
        if review.page > 0 {
            controls = controls.child(button(
                "previous-permissions",
                "Previous",
                true,
                dark,
                |s, _| {
                    if let Some(r) = &mut s.review {
                        r.page -= 1;
                    }
                },
            ));
        }
        if more {
            controls = controls.child(button("next-permissions", "Next", true, dark, |s, _| {
                if let Some(r) = &mut s.review {
                    r.page += 1;
                }
            }));
        } else if review.cancelled.is_some() {
            let mut available = false;
            for &kind in &review.choices {
                if kind != "tab" && !crate::display::available(state.window.handle()) {
                    continue;
                }
                available = true;
                let label = match kind {
                    "screen" => "Share entire screen",
                    "window" => "Share browser window",
                    _ => "Share tab",
                };
                controls = controls.child(button(
                    format!("share-{kind}"),
                    label,
                    true,
                    dark,
                    move |s, _| {
                        if let Some(review) = s.review.take() {
                            if kind == "tab" {
                                review.respond(true)
                            } else {
                                review.share(crate::display::open(kind, s.window.handle()))
                            }
                        }
                    },
                ));
            }
            if !available {
                panel = panel.child(
                    text("Requested display source unavailable")
                        .font(type_::LABEL)
                        .color(theme.text),
                );
            }
        } else {
            controls = controls.child(button(
                "approve-extension",
                if review.install {
                    "Allow and install"
                } else {
                    "Allow access"
                },
                true,
                dark,
                |s, _| {
                    if let Some(r) = s.review.take() {
                        r.respond(true)
                    }
                },
            ));
        }
        root = root.child(panel.child(controls));
    }
    if let Some(notice) = snapshot
        .and_then(|t| t.notice.as_ref())
        .filter(|_| state.review.is_none())
    {
        let heading = format!("{} · {}", notice.source, notice.title);
        let mut message = notice.message.clone();
        for item in &notice.items {
            message.push_str(&format!("\n• {item}"))
        }
        if let Some(progress) = notice.progress {
            message.push_str(&format!("  {progress}%"))
        }
        if !notice.context.is_empty() {
            message.push_str(&format!("\n{}", notice.context))
        }
        let mut controls = row().gap(6.);
        for (i, title) in notice.buttons.iter().enumerate() {
            let n = notice.clone();
            controls = controls.child(button(
                format!("notification-button-{i}"),
                title,
                true,
                dark,
                move |s, _| s.send(Command::Notice(Box::new(n.clone()), Some(i), false)),
            ));
        }
        let n = notice.clone();
        controls = controls.child(button(
            "notification-dismiss",
            "Dismiss",
            true,
            dark,
            move |s, _| s.send(Command::Notice(Box::new(n.clone()), None, true)),
        ));
        let n = notice.clone();
        root = root.child(
            col()
                .key("extension-notification")
                .fill(theme.card)
                .w_full()
                .gap(4.)
                .padding(8.)
                .child(button(
                    "notification-open",
                    &heading,
                    true,
                    dark,
                    move |s, _| s.send(Command::Notice(Box::new(n.clone()), None, false)),
                ))
                .child(text(message).font(type_::LABEL).color(theme.text))
                .child(controls),
        );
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
    if let Some(tab) = state.tab().filter(|tab| !tab.snapshot.menu.is_empty()) {
        let mut menu = col()
            .key("extension-menu")
            .w_full()
            .padding(6.)
            .gap(3.)
            .fill(theme.card);
        for (index, label) in tab.snapshot.menu.iter().enumerate() {
            if label.ends_with("────────") {
                menu = menu.child(text(label.clone()).font(type_::LABEL).color(theme.text));
                continue;
            }
            menu = menu.child(button(
                format!("extension-menu-{index}"),
                label,
                true,
                dark,
                move |s, _| s.send(Command::ChooseMenu(index)),
            ));
        }
        root = root.child(menu.child(button(
            "extension-menu-dismiss",
            "Dismiss",
            true,
            dark,
            |s, _| s.send(Command::ChooseMenu(usize::MAX)),
        )));
    }
    if let Some(tab) = state.tab().filter(|_| state.console_open) {
        if !tab.snapshot.panels.is_empty() {
            let mut panels = row()
                .key("devtools-panels")
                .gap(4.)
                .padding(4.)
                .fill(theme.card);
            for (i, n, title) in &tab.snapshot.panels {
                let (i, n) = (*i, *n);
                panels = panels.child(button(
                    format!("devtools-panel-{i}-{n}"),
                    title,
                    true,
                    dark,
                    move |s, _| s.send(Command::Panel(i, n)),
                ));
            }
            root = root.child(panels);
        }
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
    root.child(
        text(status)
            .key("status")
            .font(type_::LABEL)
            .color(theme.text_secondary)
            .w_full()
            .h(24.0)
            .px(8.0),
    )
}

fn shortcuts(state: &mut Browser, event: &KeyEvent, tx: &mut Tx) -> bool {
    if state.keyword_key(event, tx) {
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
        state.send(Command::Console(state.console_open));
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
    if event.mods.cmd && !event.mods.alt {
        if let Some((index, name, _)) = state.tab().and_then(|t| {
            t.snapshot.shortcuts.iter().find(|(_, _, key)| {
                let (modifier, letter) = key.rsplit_once('+').unwrap_or_default();
                let prefix = if event.mods.shift {
                    "Ctrl+Shift"
                } else {
                    "Ctrl"
                };
                let mac = if event.mods.shift {
                    "Command+Shift"
                } else {
                    "Command"
                };
                (modifier == prefix || (cfg!(target_os = "macos") && modifier == mac))
                    && letter.len() == 1
                    && letter.bytes().all(|b| b.is_ascii_alphanumeric())
                    && event.is_command(letter.to_ascii_lowercase().chars().next().unwrap())
            })
        }) {
            let command = if matches!(name.as_str(), "_execute_action" | "_execute_browser_action")
            {
                Command::ExtensionAction(*index)
            } else {
                Command::ExtensionShortcut(*index, name.clone())
            };
            state.send(command);
            return true;
        }
    }
    false
}

fn page_key(state: &mut Browser, event: &KeyEvent, tx: &mut Tx) -> bool {
    if shortcuts(state, event, tx) {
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
    if !state.tab().is_some_and(|t| t.snapshot.text_focus) {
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
    window_app(1, (1120., 800.))
}
fn window_app(id: u64, size: (f32, f32)) -> rune::App<Browser> {
    rune::App::new(AppSpec {
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(shortcuts),
        min_size: Some((640.0, 400.0)),
        ..AppSpec::new("Browser", size, init, view)
    })
    .chrome(rune::Chrome {
        full_size_content: false,
        ..rune::Chrome::default()
    })
    .on_ime(on_ime)
    .on_ready(move |handle| windows::ready(id, handle))
    .on_focus(windows::focus)
    .on_close(windows::close)
}

#[cfg(test)]
#[path = "ui_tests.rs"]
mod ui_tests;
