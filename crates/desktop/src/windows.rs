//! Rune owns native handles on the event thread. Route worker requests to
//! the owning window without sharing browser or document state across threads.
use super::*;
use serde_json::{json, Value};
use std::{cell::RefCell, collections::HashMap, sync::mpsc};

struct Transfer {
    tab: Tab,
    source: u64,
    index: usize,
    request: engine::TabRequest,
}
enum Message {
    Attach(Box<Transfer>),
    Request(engine::TabRequest),
    Enable(engine::Extension),
}
struct Endpoint {
    sender: mpsc::Sender<Message>,
    wake: Waker,
    handle: Option<rune::WindowHandle>,
}
thread_local! {
    static WINDOWS:RefCell<HashMap<u64,Endpoint>>=RefCell::default();
    static NEXT:Cell<u64>=const{Cell::new(2)};
}
pub(super) struct Window {
    pub id: u64,
    focused: bool,
    pub extra_urls: Vec<String>,
    info: Value,
    receiver: Option<mpsc::Receiver<Message>>,
    creation: Option<engine::TabRequest>,
    source: Option<(u64, usize)>,
    startup_loaded: bool,
    minimize: bool,
}
impl Default for Window {
    fn default() -> Self {
        Self {
            id: 1,
            focused: true,
            extra_urls: vec![],
            info: json!({"id":1,"focused":true,"state":"normal","type":"normal","incognito":false,"width":1120,"height":800}),
            receiver: None,
            creation: None,
            source: None,
            startup_loaded: false,
            minimize: false,
        }
    }
}
impl Window {
    pub fn register(&mut self, wake: Waker) {
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        WINDOWS.with_borrow_mut(|windows| {
            windows.insert(
                self.id,
                Endpoint {
                    sender,
                    wake,
                    handle: None,
                },
            )
        });
    }
    pub(super) fn handle(&self) -> Option<rune::WindowHandle> {
        WINDOWS.with_borrow(|windows| windows.get(&self.id)?.handle.clone())
    }
}
pub(super) fn ready(id: u64, handle: &rune::WindowHandle) {
    WINDOWS.with_borrow_mut(|windows| {
        if let Some(w) = windows.get_mut(&id) {
            w.handle = Some(handle.clone());
            (w.wake)()
        }
    });
}
pub(super) fn focus(s: &mut Browser, focused: bool, _: &mut Tx) {
    s.window.focused = focused;
    s.window.info["focused"] = json!(focused);
    s.publish_window(None)
}
pub(super) fn close(s: &mut Browser, _: &mut Tx) {
    WINDOWS.with_borrow_mut(|windows| windows.remove(&s.window.id));
    for extension in s.extensions() {
        extension.publish_groups(s.window.id, &Default::default(), &[], None);
        extension.window_closed(s.window.id)
    }
}
pub(super) fn route(request: engine::TabRequest) {
    WINDOWS.with_borrow(|windows| {
        if let Some(target) = windows.get(&request.window_id) {
            if target.sender.send(Message::Request(request)).is_ok() {
                (target.wake)()
            }
        } else {
            request.complete(Err("Window closed".into()))
        }
    })
}
impl Browser {
    pub(super) fn extensions(&self) -> impl Iterator<Item = &engine::Extension> {
        self.installed
            .iter()
            .chain(crate::platform::loaded_extensions())
    }
    fn install(&mut self, extension: engine::Extension) -> bool {
        let mut ready = true;
        for worker in self.tabs.iter().filter_map(|t| t.worker.as_ref()) {
            ready &= worker.send(Command::Enable(extension.clone()));
        }
        self.installed.push(extension);
        self.sync_groups(None);
        self.publish_window(None);
        ready
    }
    pub(super) fn install_everywhere(&mut self, extension: engine::Extension) -> bool {
        WINDOWS.with_borrow(|windows| {
            for (&id, w) in windows {
                if id != self.window.id && w.sender.send(Message::Enable(extension.clone())).is_ok()
                {
                    (w.wake)()
                }
            }
        });
        self.install(extension)
    }
    pub(super) fn publish_presentation(&self, index: usize) {
        let tab = &self.tabs[index];
        for extension in self.extensions() {
            extension.tab_presentation(tab.id, tab.pinned, tab.zoom, &tab.snapshot.title)
        }
    }
    pub(super) fn publish_window(&self, moved: Option<(u64, usize)>) {
        let Some(tab) = self.tab() else { return };
        let order = self.tabs.iter().map(|t| t.id).collect::<Vec<_>>();
        for extension in self.extensions() {
            extension.publish_window(
                self.window.id,
                self.window.info.clone(),
                &order,
                tab.id,
                moved,
            )
        }
    }
    pub(super) fn window_created(&mut self) {
        if let Some((source, index)) = self.window.source.take() {
            self.sync_groups(None);
            for extension in self.extensions() {
                extension.tab_transferred(self.tabs[0].id, source, index)
            }
        }
        if let Some(request) = self.window.creation.take() {
            let mut info = self.window.info.clone();
            info["tabs"]=Value::Array(self.tabs.iter().enumerate().map(|(i,t)|json!({"id":t.id,"windowId":self.window.id,"active":i==self.active,"index":i})).collect());
            request.respond(info)
        }
    }
    pub(super) fn poll_window(
        &mut self,
        requests: &mut Vec<engine::TabRequest>,
        tx: &mut Tx,
    ) -> bool {
        let mut changed = false;
        if self.window.minimize {
            tx.minimize();
            self.window.minimize = false
        }
        while let Some(msg) = self
            .window
            .receiver
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
        {
            match msg {
                Message::Attach(transfer) => self.attach(*transfer),
                Message::Request(request) => requests.push(request),
                Message::Enable(extension) => {
                    self.install(extension);
                }
            }
            changed = true
        }
        let mut info = self.window.info.clone();
        if let Some(p) = self.window.handle().and_then(|h| h.placement()) {
            info["width"] = json!((p.content_size.0 as f64 / p.scale).round() as u32);
            info["height"] = json!((p.content_size.1 as f64 / p.scale).round() as u32);
            info["left"] = json!(p.position.0);
            info["top"] = json!(p.position.1);
            info["state"] = json!(if p.full_screen {
                "fullscreen"
            } else if p.minimized {
                "minimized"
            } else if p.maximized {
                "maximized"
            } else {
                "normal"
            });
        }
        let loaded = !crate::platform::loaded_extensions().is_empty();
        if info != self.window.info || loaded != self.window.startup_loaded {
            self.window.info = info;
            self.window.startup_loaded = loaded;
            self.publish_window(None);
            changed = true;
        }
        changed
    }
    pub(super) fn transfer(&mut self, request: engine::TabRequest) {
        let engine::TabOperation::Transfer(id, destination, _) = request.operation else {
            unreachable!()
        };
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            request.complete(Err("Tab closed".into()));
            return;
        };
        let Some((sender, wake)) = WINDOWS.with_borrow(|windows| {
            windows
                .get(&destination)
                .map(|target| (target.sender.clone(), target.wake.clone()))
        }) else {
            request.complete(Err("Window closed".into()));
            return;
        };
        let mut tab = self.tabs.remove(index);
        let old_group = tab.group.take();
        let message = Message::Attach(Box::new(Transfer {
            tab,
            source: self.window.id,
            index,
            request,
        }));
        if let Err(mpsc::SendError(Message::Attach(transfer))) = sender.send(message) {
            self.tabs.insert(index, transfer.tab);
            self.tabs[index].group = old_group;
            transfer.request.complete(Err("Window closed".into()));
            return;
        }
        self.after_detach(index);
        wake()
    }
    fn after_detach(&mut self, index: usize) {
        self.sync_groups(None);
        if self.tabs.is_empty() {
            self.add_tab("about:blank".into())
        } else {
            let active = if index < self.active {
                self.active - 1
            } else {
                self.active.min(self.tabs.len() - 1)
            };
            self.activate(active)
        }
    }
    fn attach(&mut self, transfer: Transfer) {
        let Transfer {
            tab,
            source,
            index,
            mut request,
        } = transfer;
        let engine::TabOperation::Transfer(id, _, to) = request.operation else {
            unreachable!()
        };
        let position = if to < 0 {
            self.tabs.len()
        } else {
            (to as usize).min(self.tabs.len())
        };
        if let (Some(worker), Some(wake)) = (&tab.worker, &self.waker) {
            worker.set_repaint(wake.clone())
        }
        let position = self.insertion_index(tab.pinned, position);
        self.tabs.insert(position, tab);
        self.activate(position);
        self.sync_groups(None);
        for ext in self.extensions() {
            ext.tab_transferred(id, source, index)
        }
        request.window_id = self.window.id;
        request.complete(Ok(Some((id, true))));
    }
    pub(super) fn window_operation(&mut self, request: engine::TabRequest, tx: &mut Tx) {
        let engine::TabOperation::Window { method, details } = &request.operation else {
            unreachable!()
        };
        if method == "windowRemove" {
            tx.close_window();
            request.complete(Ok(None));
            return;
        }
        if method == "windowCreate" {
            if rune::is_headless() || cfg!(test) {
                request.complete(Err("Native windows unavailable in headless mode".into()));
                return;
            }
            if WINDOWS.with_borrow(|w| w.len() >= 32) {
                request.complete(Err("Window limit reached".into()));
                return;
            }
            let id = NEXT.with(|n| {
                let id = n.get();
                n.set(id + 1);
                id
            });
            let mut urls = details["urls"]
                .as_array()
                .unwrap()
                .iter()
                .map(|u| u.as_str().unwrap().to_owned());
            let mut browser = Browser::new(urls.next().unwrap(), false);
            browser.installed = self.installed.clone();
            if let Some(tab_id) = details["tabId"].as_u64() {
                let Some(index) = self.tabs.iter().position(|t| t.id == tab_id) else {
                    request.complete(Err("Tab closed".into()));
                    return;
                };
                let mut tab = self.tabs.remove(index);
                tab.group = None;
                browser.tabs.push(tab);
                browser.window.source = Some((self.window.id, index));
                self.after_detach(index);
            }
            let window = &mut browser.window;
            window.id = id;
            window.extra_urls = urls.collect();
            window.focused = details["focused"] != false;
            window.info["id"] = json!(id);
            window.info["focused"] = json!(window.focused);
            for key in ["type", "width", "height", "state", "left", "top"] {
                if let Some(value) = details.get(key) {
                    window.info[key] = value.clone()
                }
            }
            let info = &window.info;
            let size = (
                info["width"].as_u64().unwrap().max(640) as f32,
                info["height"].as_u64().unwrap().max(400) as f32,
            );
            let mut spec =
                rune::WindowSpec::from_app(format!("browser-{id}"), window_app(id, size))
                    .maximized(info["state"] == "maximized")
                    .full_screen(info["state"] == "fullscreen");
            if !window.focused {
                spec = spec.inactive()
            }
            window.minimize = info["state"] == "minimized";
            let position = position(details, info);
            window.creation = Some(request);
            let handle = rune::open_window(spec.state(browser));
            if let Some(pos) = position {
                handle.set_position(pos)
            }
            return;
        }
        let Some(handle) = self.window.handle() else {
            request.complete(Err("Window is not ready".into()));
            return;
        };
        if details["focused"] == false {
            let other = WINDOWS.with_borrow(|windows| {
                windows.iter().find_map(|(&id, w)| {
                    if id == self.window.id {
                        None
                    } else {
                        w.handle.clone()
                    }
                })
            });
            if let Some(other) = other {
                other.focus()
            } else {
                request.complete(Err("No other window to focus".into()));
                return;
            }
        }
        let mut info = self.window.info.clone();
        if details["focused"] == true {
            handle.focus();
            info["focused"] = json!(true)
        }
        if let Some(pos) = position(details, &info) {
            handle.set_position(pos);
            info["left"] = json!(pos.0);
            info["top"] = json!(pos.1)
        }
        if details.get("width").is_some() || details.get("height").is_some() {
            let width = details["width"]
                .as_u64()
                .or(info["width"].as_u64())
                .unwrap_or(1120)
                .max(640);
            let height = details["height"]
                .as_u64()
                .or(info["height"].as_u64())
                .unwrap_or(800)
                .max(400);
            handle.resize((width as f32, height as f32));
            info["width"] = json!(width);
            info["height"] = json!(height);
        }
        if let Some(state) = details["state"].as_str().filter(|s| info["state"] != **s) {
            match state {
                "minimized" => tx.minimize(),
                "maximized" => tx.toggle_maximized(),
                "fullscreen" => tx.toggle_full_screen(),
                _ if info["state"] == "fullscreen" => tx.toggle_full_screen(),
                _ if info["state"] == "maximized" => tx.toggle_maximized(),
                _ => handle.focus(),
            }
            info["state"] = json!(state);
        }
        self.window.info = info.clone();
        self.publish_window(None);
        request.respond(info)
    }
}
fn position(details: &Value, info: &Value) -> Option<(i32, i32)> {
    let coord = |key: &str| {
        details[key]
            .as_i64()
            .or(info[key].as_i64())
            .unwrap_or_default() as i32
    };
    (details.get("left").is_some() || details.get("top").is_some())
        .then(|| (coord("left"), coord("top")))
}
