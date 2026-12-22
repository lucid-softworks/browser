//! One broker per installed extension. Only host-created endpoints can select
//! their role. Queued messages contain JSON, never cross-realm JS references.
mod action;
pub use action::Appearance;
mod bookmarks;
mod browsing_data;
mod capture;
mod content_settings;
mod cookies;
mod devtools;
mod downloads;
mod external;
mod feedback;
mod fetch;
mod history;
mod menus;
mod reading_list;
mod rtc;
pub use menus::MenuItem;
mod native;
mod offscreen;
mod omnibox;
pub use omnibox::KeywordInput;
mod permissions;
pub(super) mod privacy;
pub(super) mod proxy;
mod recording;
mod requests;
mod scripts;
mod shell;
mod system;
pub use system::{register_system_metrics, SystemMetric};
mod video;
pub use video::{CaptureFrame, DesktopSource};
mod windows;
mod worker;
use super::{network, package::Package, Pattern};
pub use native::{register_native_host, NativePort};
use serde_json::{json, Map, Value};
pub use shell::Notice;
use std::{collections::BTreeSet, sync::RwLock};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, Weak,
    },
    time::{Duration, Instant},
};

pub(super) fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    Background,
    Offscreen,
    Devtools(u64),
    Panel(u64),
    Side(u64),
    Popup(u64),
    Content(u64, u64),
    User(u64, u64, usize),
}

#[derive(Default)]
struct Queue(Mutex<VecDeque<String>>);
impl Queue {
    fn push(&self, event: Value) -> Result<(), String> {
        let text = event.to_string();
        let mut queue = self.0.lock().unwrap();
        if queue.len() >= 256 || text.len() > 16 * 1024 * 1024 {
            return Err("Extension event queue limit reached".into());
        }
        queue.push_back(text);
        Ok(())
    }
}

struct Client {
    peers: rtc::Peers,
    last_active: Instant,
    sleeping: bool,
    context_id: u64,
    idle_listener: bool,
    display_listener: bool,
    storage_listener: bool,
    cookies: Option<net::CookieChanges>,
    parent_frame: u64,
    frame_url: Option<String>,
    tools: devtools::Tools,
    external: HashMap<u64, external::Port>,
    requests: HashMap<u64, requests::Listener>,
    panels: Vec<(String, String)>,
    native: HashMap<u64, native::Connection>,
    role: Role,
    queue: Weak<Queue>,
}
struct EndpointGuard(Arc<Broker>, u64);
impl Drop for EndpointGuard {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.state.lock() {
            state.close_consumer(self.1);
            state.clients.remove(&self.1);
            state.pending.retain(|_, pending| {
                if pending.to != self.1 {
                    return true;
                }
                if let Some(sender) = pending.reply.upgrade() {
                    pending.cancel(&sender)
                }
                false
            });
        }
    }
}
struct Pending {
    reply: Weak<Queue>,
    to: u64,
    token: Value,
    deadline: Instant,
}
#[derive(Default)]
struct Tab {
    language: &'static str,
    document: u64,
    style: action::Style,
    disabled: Option<bool>,
    popup: Option<String>,
    url: String,
    granted: bool,
    host: bool,
    badge: Option<String>,
    title: Option<String>,
}
#[derive(Default)]
struct TabAudio {
    audible: bool,
    mute: Option<(bool, String)>,
}
#[derive(Default)]
struct State {
    audio: HashMap<u64, TabAudio>,
    watch: system::Watch,
    omnibox: omnibox::Suggestions,
    style: action::Style,
    privacy: HashMap<String, Arc<Value>>,
    proxy: Option<Arc<proxy::Settings>>,
    capture: Option<capture::Job>,
    video: Option<video::Stream>,
    chooser: Option<Arc<video::Chooser>>,
    video_grant: Option<(u64, Instant)>,
    last_capture: Option<Instant>,
    controls: shell::Controls,
    open_popup: Option<(u64, String)>,
    menus: Vec<Value>,
    hidden: Option<offscreen::Hidden>,
    clients: HashMap<u64, Client>,
    pending: HashMap<u64, Pending>,
    decisions: HashMap<u64, (u64, std::sync::mpsc::Sender<Value>)>,
    ports: HashMap<u64, (u64, u64)>,
    tabs: HashMap<u64, Tab>,
    presentation: HashMap<u64, windows::Presentation>,
    windows: windows::Windows,
    groups: std::collections::BTreeMap<u64, Value>,
    membership: HashMap<u64, u64>,
    closed: VecDeque<(String, String, u64, u64)>,
    requests: VecDeque<TabRequest>,
    jobs: downloads::Jobs,
    fetches: usize,
    sockets: usize,
    active: u64,
    disabled: bool,
    popup: Option<String>,
    gesture: Option<Instant>,
    data: Value,
    session: Value,
    trusted_only: HashMap<String, bool>,
    session_rules: Value,
    scripts: Vec<Value>,
    compiled: Arc<[super::Rule]>,
    users: Arc<[super::Rule]>,
    alarms: std::collections::BTreeMap<String, Value>,
    pub title: String,
    pub badge: String,
}

/// Requests are delivered once to the native shell, which owns tab lifetimes.
pub enum TabOperation {
    Group {
        method: String,
        details: Value,
    },
    Window {
        method: String,
        details: Value,
    },
    Permission(Vec<String>),
    Create {
        url: String,
        active: bool,
        pinned: bool,
        index: Option<usize>,
    },
    Zoom(u64, f32),
    Update {
        id: u64,
        url: Option<String>,
        activate: bool,
        pinned: Option<bool>,
        mute: Option<(bool, String)>,
    },
    Move(u64, i64),
    Transfer(u64, u64, i64),
    Duplicate(u64),
    Reload(u64),
    History(u64, bool),
    Remove(Vec<u64>),
}

enum Grant {
    Optional(BTreeSet<String>),
    Share(Arc<video::Chooser>),
}
pub struct TabRequest {
    pub window_id: u64,
    grant: Option<(Weak<Broker>, Grant)>,
    pub operation: TabOperation,
    reply: Weak<Queue>,
    token: Value,
}
fn mute_info(mute: Option<&(bool, String)>) -> Value {
    match mute {
        Some((muted, extension)) => {
            json!({"muted":muted,"reason":"extension","extensionId":extension})
        }
        None => json!({"muted":false}),
    }
}
impl TabRequest {
    pub fn respond(mut self, value: Value) {
        if let Some(q) = self.reply.upgrade() {
            let _ = q.push(json!({"type":"response","token":self.token,"value":value}));
        }
        self.reply = Weak::new();
    }
    pub fn complete(mut self, result: Result<Option<(u64, bool)>, String>) {
        if let Some(q) = self.reply.upgrade() {
            let (value, error) = match result {
                Ok(Some((id, active))) => (
                    {
                        let mut tab = json!({"id":id,"windowId":self.window_id,"active":active});
                        if let TabOperation::Update {
                            mute: Some(change), ..
                        } = &self.operation
                        {
                            tab["mutedInfo"] = mute_info(Some(change));
                        }
                        tab
                    },
                    Value::Null,
                ),
                Ok(None) => (Value::Null, Value::Null),
                Err(message) => (Value::Null, json!(message)),
            };
            let _ =
                q.push(json!({"type":"response","token":self.token,"value":value,"error":error}));
        }
        self.reply = Weak::new();
    }
}
impl Drop for TabRequest {
    fn drop(&mut self) {
        if let Some(q) = self.reply.upgrade() {
            let _ = q.push(
                json!({"type":"response","token":self.token,"error":"Tab request cancelled"}),
            );
        }
    }
}

pub(super) fn tab_url(value: &Value) -> Result<String, String> {
    let url = wurl::Url::parse(value.as_str().ok_or("Missing tab URL")?)
        .map_err(|_| "Invalid tab URL")?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || !url.password().is_empty()
    {
        return Err("Expected an HTTP(S) URL without credentials".into());
    }
    Ok(url.href())
}

pub(super) struct Broker {
    feedback: Mutex<feedback::Feedback>,
    world_ids: Mutex<HashMap<String, usize>>,
    reading_list: Option<Arc<Mutex<reading_list::List>>>,
    pub history: Option<Arc<Mutex<history::History>>>,
    pub privacy: Arc<privacy::Profile>,
    pub proxy: Arc<proxy::Profile>,
    peer_addresses: rtc::Addresses,
    content_settings: RwLock<content_settings::Settings>,
    pub package: Package,
    owner: Weak<()>,
    manifest: Value,
    messages: Value,
    managed: Value,
    storage: Option<PathBuf>,
    bookmarks: Arc<Mutex<bookmarks::Library>>,
    hosts: Vec<Pattern>,
    grants: RwLock<BTreeSet<String>>,
    state: Mutex<State>,
    pub changes: network::Shared,
}

impl Broker {
    pub fn new(
        package: Package,
        manifest: Value,
        profile: Option<&Path>,
        owner: Weak<()>,
    ) -> Result<Arc<Self>, String> {
        let bookmarks = bookmarks::open(profile.filter(|_| {
            manifest["permissions"]
                .as_array()
                .is_some_and(|a| a.iter().any(|p| p == "bookmarks"))
        }))?;
        let storage = profile.map(|p| p.join(format!("{}.json", package.id)));
        let data = match storage.as_ref().map(fs::read) {
            Some(Ok(bytes)) => serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
            Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => json!({}),
        };
        if !data.is_object() {
            return Err("Invalid extension storage file".into());
        }
        let managed = if let Some(profile) = profile.filter(|_| {
            manifest["permissions"]
                .as_array()
                .is_some_and(|v| v.iter().any(|p| p == "storage"))
        }) {
            let path = profile.join("managed").join(format!("{}.json", package.id));
            match fs::File::open(path) {
                Ok(file) => {
                    use std::io::Read;
                    let mut bytes = vec![];
                    file.take(1048577)
                        .read_to_end(&mut bytes)
                        .map_err(|e| e.to_string())?;
                    if bytes.len() > 1048576 {
                        return Err("Managed storage exceeds 1 MiB".into());
                    }
                    let value: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
                    if !value.is_object() {
                        return Err("Expected a managed storage object".into());
                    }
                    value
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
                Err(e) => return Err(e.to_string()),
            }
        } else {
            json!({})
        };
        let mut messages = json!({});
        if let Some(locale) = manifest["default_locale"].as_str() {
            messages = package.messages(locale)?;
        }
        let mut hosts = Vec::new();
        for pattern in manifest["host_permissions"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(manifest["permissions"].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
        {
            if pattern.contains("://") || pattern == "<all_urls>" {
                hosts.push(Pattern::parse(pattern)?)
            }
        }
        let title = manifest["action"]["default_title"]
            .as_str()
            .or(manifest["browser_action"]["default_title"].as_str())
            .or(manifest["name"].as_str())
            .unwrap_or_default()
            .to_owned();
        let title = title
            .strip_prefix("__MSG_")
            .and_then(|t| t.strip_suffix("__"))
            .and_then(|key| messages[key.to_ascii_lowercase()]["message"].as_str())
            .unwrap_or(&title)
            .to_owned();
        let changes = network::Shared::default();
        if manifest["permissions"].as_array().is_some_and(|a| {
            a.iter()
                .any(|v| v == "declarativeNetRequest" || v == "declarativeNetRequestWithHostAccess")
        }) {
            changes
                .write()
                .unwrap()
                .replace(false, network::Changes::parse(&data["dynamicRules"])?);
        }
        let scripts = if manifest["permissions"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "scripting"))
        {
            data["registeredScripts"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        } else {
            vec![]
        };
        let compiled = scripts::compile(&package, &scripts)?;
        let users = if manifest["permissions"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "userScripts"))
        {
            scripts::compile_users(
                &package,
                data["userScripts"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
            )?
        } else {
            Arc::default()
        };
        let alarms = if manifest["permissions"]
            .as_array()
            .is_some_and(|a| a.iter().any(|p| p == "alarms"))
        {
            data["alarms"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, alarm)| alarm["scheduledTime"].is_number())
                .take(500)
                .map(|(key, alarm)| (key.clone(), alarm.clone()))
                .collect()
        } else {
            Default::default()
        };
        let grants = RwLock::new(permissions::restore(&manifest, &data));
        let reading_list = manifest["permissions"]
            .as_array()
            .is_some_and(|list| list.iter().any(|v| v == "readingList"))
            .then(|| reading_list::List::open(profile))
            .transpose()?;
        let history = manifest["permissions"]
            .as_array()
            .is_some_and(|list| list.iter().any(|v| v == "history" || v == "topSites"))
            .then(|| history::History::open(profile))
            .transpose()?;
        let broker = Arc::new(Self {
            peer_addresses: Default::default(),
            content_settings: RwLock::new(content_settings::Settings::load(&data)?),
            feedback: Mutex::default(),
            world_ids: Mutex::default(),
            history,
            reading_list,
            privacy: privacy::Profile::open(profile),
            proxy: proxy::Profile::open(profile),
            grants,
            owner,
            changes,
            bookmarks,
            package,
            manifest,
            messages,
            managed,
            storage,
            hosts,
            state: Mutex::new(State {
                scripts,
                compiled,
                users,
                alarms,
                data,
                session: json!({}),
                title,
                ..State::default()
            }),
        });
        broker.default_icon();
        broker.restore_proxy()?;
        broker.restore_privacy();
        Ok(broker)
    }

    #[cfg(test)]
    pub(super) fn active_peers(&self) -> usize {
        self.peer_addresses.lock().unwrap().len()
    }
    pub fn has_network_rules(&self) -> bool {
        self.has("declarativeNetRequest") || self.has("declarativeNetRequestWithHostAccess")
    }
    fn disabled_rules(&self, s: &State) -> Value {
        if self.manifest["version"] == s.data["rulesVersion"] {
            s.data["disabledRules"].clone()
        } else {
            Value::Null
        }
    }
    pub fn enabled_rules(
        &self,
        sets: &network::Rulesets,
    ) -> Result<(BTreeSet<String>, Value), String> {
        let s = self.state.lock().unwrap();
        Ok((
            sets.enabled(self.saved_rules(&s), &Value::Null)?,
            self.disabled_rules(&s),
        ))
    }
    fn saved_rules<'a>(&self, s: &'a State) -> &'a Value {
        if self.manifest["version"] == s.data["rulesVersion"] {
            &s.data["enabledRulesets"]
        } else {
            &Value::Null
        }
    }

    pub fn drain_requests(&self) -> Vec<TabRequest> {
        self.state.lock().unwrap().requests.drain(..).collect()
    }

    pub fn service_worker(&self) -> bool {
        self.manifest["background"]["service_worker"].is_string()
    }
    pub fn has(&self, permission: &str) -> bool {
        self.grants.read().unwrap().contains(permission)
            || self.manifest["permissions"]
                .as_array()
                .is_some_and(|p| p.iter().any(|v| v == permission))
    }

    fn save_alarms(&self, s: &mut State) -> Result<(), String> {
        let mut data = s.data.clone();
        data["alarms"] = Value::Object(
            s.alarms
                .iter()
                .filter(|(_, v)| v["persistAcrossSessions"] != false)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        );
        self.save(&data)?;
        s.data = data;
        Ok(())
    }

    fn save(&self, data: &Value) -> Result<(), String> {
        let bytes = data.to_string();
        let exempt = if self.has("unlimitedStorage") {
            data.get("local").map_or(0, |v| v.to_string().len())
        } else {
            0
        };
        if bytes.len().saturating_sub(exempt) > 10 * 1024 * 1024 {
            return Err("Extension storage quota exceeded".into());
        }
        if let Some(path) = &self.storage {
            fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
            let temp = path.with_extension(format!("{}.tmp", std::process::id()));
            fs::write(&temp, bytes)
                .and_then(|_| fs::rename(temp, path))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn startup(&self) -> Result<(), String> {
        let mut s = self.state.lock().unwrap();
        let previous = s.data["version"].clone();
        let current = &self.manifest["version"];
        if &previous != current {
            s.data["version"] = current.clone();
            self.save(&s.data)?;
            let details = if previous.is_null() {
                json!({"reason":"install"})
            } else {
                json!({"reason":"update","previousVersion":previous})
            };
            s.broadcast(
                Role::Background,
                json!({"type":"installed","details":details}),
            );
        }
        s.broadcast(Role::Background, json!({"type":"startup"}));
        Ok(())
    }

    pub fn action(&self, tab_id: u64, popup: bool) {
        let mut s = self.state.lock().unwrap();
        s.active = tab_id;
        s.gesture = Some(Instant::now());
        s.video_grant = Some((tab_id, Instant::now()));
        if let Some(tab) = s.tabs.get_mut(&tab_id) {
            tab.granted = self.has("activeTab")
        }
        if !popup {
            let tab = self.tab(&s, tab_id);
            s.broadcast(Role::Background, json!({"type":"action","tab":tab}));
        }
    }

    pub fn enabled(&self, id: u64) -> bool {
        let s = self.state.lock().unwrap();
        !s.tabs
            .get(&id)
            .and_then(|t| t.disabled)
            .unwrap_or(s.disabled)
    }
    pub fn take_popup(&self, tab: u64) -> Option<String> {
        let mut s = self.state.lock().unwrap();
        if s.open_popup.as_ref()?.0 == tab {
            s.open_popup.take().map(|(_, path)| path)
        } else {
            None
        }
    }
    fn options_page(&self) -> Option<&str> {
        self.manifest["options_ui"]["page"]
            .as_str()
            .or_else(|| self.manifest["options_page"].as_str())
    }
    fn popup_path(&self, s: &State, id: u64) -> String {
        s.tabs
            .get(&id)
            .and_then(|t| t.popup.clone())
            .or_else(|| s.popup.clone())
            .or_else(|| {
                self.manifest["action"]["default_popup"]
                    .as_str()
                    .or(self.manifest["browser_action"]["default_popup"].as_str())
                    .or_else(|| {
                        if self.manifest["action"].is_null()
                            && self.manifest["browser_action"].is_null()
                        {
                            self.options_page()
                        } else {
                            None
                        }
                    })
                    .map(str::to_owned)
            })
            .unwrap_or_default()
    }
    pub fn read_popup(&self, path: &str) -> Result<super::Popup, String> {
        let mut budget = 32 * 1024 * 1024;
        super::Popup::load(path, &mut |file| {
            self.package
                .text(file.strip_prefix('/').unwrap_or(file), &mut budget)
        })
    }
    pub fn popup(&self, id: u64) -> String {
        self.popup_path(&self.state.lock().unwrap(), id)
    }

    pub fn commands(&self) -> Vec<(String, String, String)> {
        let platform = match std::env::consts::OS {
            "macos" => "mac",
            other => other,
        };
        self.manifest["commands"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, entry)| {
                let key = &entry["suggested_key"];
                let shortcut = key[platform]
                    .as_str()
                    .or(key["default"].as_str())
                    .unwrap_or_default();
                (
                    name.clone(),
                    shortcut.to_owned(),
                    entry["description"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect()
    }
    pub fn command(&self, id: u64, name: &str) {
        if self.manifest["commands"].get(name).is_none() {
            return;
        }
        let mut s = self.state.lock().unwrap();
        s.gesture = Some(Instant::now());
        s.video_grant = Some((id, Instant::now()));
        if let Some(tab) = s.tabs.get_mut(&id) {
            tab.granted = self.has("activeTab");
        }
        let tab = self.tab(&s, id);
        s.broadcast(
            Role::Background,
            json!({"type":"command","name":name,"tab":tab}),
        );
    }
    pub fn same_document(&self, id: u64, url: &wurl::Url, fragment: bool) {
        let address = url.href();
        {
            let mut s = self.state.lock().unwrap();
            let Some(tab) = s.tabs.get_mut(&id) else {
                return;
            };
            tab.url = address.clone();
            tab.host = self.permits(url);
            for client in s
                .clients
                .values_mut()
                .filter(|c| c.role == Role::Content(id, 0))
            {
                client.frame_url = Some(address.clone());
            }
            let tab = self.tab(&s, id);
            if tab["url"].is_string() {
                s.broadcast(
                    Role::Background,
                    json!({"type":"updated","tab":tab,"changes":{"url":address}}),
                );
            }
        }
        self.navigation(
            id,
            &address,
            if fragment {
                "onReferenceFragmentUpdated"
            } else {
                "onHistoryStateUpdated"
            },
            None,
        )
    }
    pub fn frame_navigation(&self, tab: u64, frame: u64, parent: u64, url: &str, event: &str) {
        if !self.has("webNavigation")
            || !(url.starts_with("https://") || url.starts_with("http://"))
        {
            return;
        }
        let mut details = json!({"tabId":tab,"frameId":frame,"parentFrameId":parent,"url":url,"timeStamp":now_ms()});
        if event == "onErrorOccurred" {
            details["error"] = json!("Frame load failed");
        }
        let s = self.state.lock().unwrap();
        if event != "onBeforeNavigate" && event != "onErrorOccurred" {
            details["documentId"] = json!(s.document_id(tab, frame));
            details["parentDocumentId"] = json!(s.document_id(tab, parent));
        }
        s.broadcast(
            Role::Background,
            json!({"type":"navigation","event":event,"details":details}),
        );
    }
    pub fn navigation(&self, id: u64, url: &str, event: &str, error: Option<&str>) {
        if self.tools_page().is_some() || self.has("debugger") {
            self.tools_navigation(id, url, event);
        }
        if !self.has("webNavigation")
            || !(url.starts_with("https://") || url.starts_with("http://"))
        {
            return;
        }
        let s = self.state.lock().unwrap();
        let mut details =
            json!({"tabId":id,"frameId":0,"parentFrameId":-1,"url":url,"timeStamp":now_ms()});
        if event != "onBeforeNavigate" && error.is_none() {
            details["documentId"] = json!(s.document_id(id, 0));
        }
        if let Some(error) = error {
            details["error"] = json!(error)
        }
        s.broadcast(
            Role::Background,
            json!({"type":"navigation","event":event,"details":details}),
        );
    }

    pub fn label(&self) -> String {
        self.label_for(None)
    }
    pub fn label_for(&self, id: Option<u64>) -> String {
        let s = self.state.lock().unwrap();
        let tab = s.tabs.get(&id.unwrap_or(s.active));
        let title = tab.and_then(|t| t.title.as_ref()).unwrap_or(&s.title);
        let badge = tab.and_then(|t| t.badge.as_ref()).unwrap_or(&s.badge);
        if badge.is_empty() {
            title.clone()
        } else {
            format!("{title} ({badge})")
        }
    }

    pub fn activate(&self, id: u64) {
        let mut s = self.state.lock().unwrap();
        if s.windows.index(id).is_some() {
            return;
        }
        if s.active != id {
            s.active = id;
            s.broadcast(Role::Background, json!({"type":"activated","tabId":id}));
        }
    }

    pub fn begin_navigation(&self, id: u64) {
        let mut state = self.state.lock().unwrap();
        state
            .clients
            .retain(|_, c| !matches!(c.role, Role::Content(t,_) | Role::User(t,_,_) | Role::Popup(t) if t==id));
        state.stop_video(id);
        if state.capture.as_ref().is_some_and(|job| job.tab == id) {
            state.capture = None
        }
        if state
            .tabs
            .insert(
                id,
                Tab {
                    document: next_id(),
                    ..Tab::default()
                },
            )
            .is_none()
        {
            let tab = self.tab(&state, id);
            state.broadcast(Role::Background, json!({"type":"created","tab":tab}));
        }
    }

    pub fn forget(&self, id: u64) {
        let mut state = self.state.lock().unwrap();
        devtools::forget(&mut state, id);
        state.controls.options.remove(&id);
        state.controls.views.remove(&id);
        state.stop_video(id);
        if state.capture.as_ref().is_some_and(|job| job.tab == id) {
            state.capture = None
        }
        let (window, closing) = state.windows.removed(id);
        state.membership.remove(&id);
        state.audio.remove(&id);
        state.presentation.remove(&id);
        if let Some(closed) = state.tabs.remove(&id) {
            if self.has("sessions") {
                if let Ok(url) = tab_url(&json!(closed.url)) {
                    state.closed.push_front((
                        next_id().to_string(),
                        url,
                        (now_ms() / 1000.) as u64,
                        window,
                    ));
                    state.closed.truncate(25);
                    state.broadcast(Role::Background, json!({"type":"sessionChanged"}));
                }
            }
            state.broadcast(
                Role::Background,
                json!({"type":"removed","tabId":id,"windowId":window,"closing":closing}),
            );
        }
        state
            .clients
            .retain(|_, c| !matches!(c.role, Role::Content(t,_) | Role::User(t,_,_) | Role::Popup(t) if t==id));
    }

    pub fn initiator_host(&self, tab: u64) -> Option<String> {
        let state = self.state.lock().unwrap();
        wurl::Url::parse(&state.tabs.get(&tab)?.url)
            .ok()
            .map(|u| u.hostname())
    }
    #[cfg(test)]
    pub fn navigate(&self, id: u64, url: &wurl::Url) -> bool {
        self.navigate_with_language(id, url, "und")
    }
    pub(super) fn navigate_with_language(
        &self,
        id: u64,
        url: &wurl::Url,
        language: &'static str,
    ) -> bool {
        let mut s = self.state.lock().unwrap();
        let host = self.permits(url);
        if s.active == 0 {
            s.active = id
        }
        let document = s
            .tabs
            .get(&id)
            .filter(|t| t.url.is_empty() && t.document != 0)
            .map_or_else(next_id, |t| t.document);
        s.tabs.insert(
            id,
            Tab {
                language,
                document,
                url: url.href(),
                granted: false,
                host,
                popup: None,
                disabled: None,
                style: Default::default(),
                badge: None,
                title: None,
            },
        );
        let tab = self.tab(&s, id);
        s.broadcast(Role::Background, json!({"type":"updated","tab":tab}));
        (self.has("scripting") && (host || self.has("activeTab")))
            || (self.has("userScripts") && host)
    }

    fn tab(&self, s: &State, id: u64) -> Value {
        let window = s.windows.owner(id);
        let index = s
            .windows
            .index(id)
            .unwrap_or_else(|| s.tabs.keys().filter(|&&other| other < id).count());
        let mut obj = json!({"groupId":s.membership.get(&id).map_or(-1,|i|*i as i64),"id":id,"index":index,"active":s.windows.active(window,s.active)==id,"windowId":window,"status":"complete","incognito":false,"pinned":false});
        obj["audible"] = json!(s.audio.get(&id).is_some_and(|a| a.audible));
        obj["mutedInfo"] = mute_info(s.audio.get(&id).and_then(|a| a.mute.as_ref()));
        if let Some(p) = s.presentation.get(&id) {
            obj["pinned"] = json!(p.pinned)
        }
        if let Some(tab) = s.tabs.get(&id) {
            if tab.url.is_empty() {
                obj["status"] = json!("loading");
            } else if self.has("tabs") || tab.granted || tab.host {
                obj["url"] = json!(tab.url);
                if let Some(p) = s.presentation.get(&id) {
                    obj["title"] = json!(p.title)
                }
            }
        }
        obj
    }

    #[cfg(test)]
    pub fn endpoint(self: &Arc<Self>, role: Role) -> js::ExtensionBridge {
        self.bind_endpoint(role, 0, None)
    }
    pub fn frame_endpoint(
        self: &Arc<Self>,
        tab: u64,
        frame: u64,
        parent: u64,
        url: &str,
    ) -> js::ExtensionBridge {
        self.bind_endpoint(Role::Content(tab, frame), parent, Some(url.to_owned()))
    }
    pub(super) fn bind_endpoint(
        self: &Arc<Self>,
        role: Role,
        parent_frame: u64,
        frame_url: Option<String>,
    ) -> js::ExtensionBridge {
        let id = next_id();
        let queue = Arc::new(Queue::default());
        let broker = self.clone();
        {
            let mut s = self.state.lock().unwrap();
            s.clients
                .retain(|_, c| c.role != role && c.queue.strong_count() > 0);
            s.clients.insert(
                id,
                Client {
                    last_active: Instant::now(),
                    sleeping: false,
                    context_id: id,
                    idle_listener: false,
                    display_listener: false,
                    storage_listener: false,
                    cookies: broker.cookie_listener(role),
                    parent_frame,
                    frame_url,
                    peers: Default::default(),
                    tools: Default::default(),
                    external: HashMap::new(),
                    requests: HashMap::new(),
                    panels: vec![],
                    native: HashMap::new(),
                    role,
                    queue: Arc::downgrade(&queue),
                },
            );
        }
        if self.has("bookmarks") && matches!(role, Role::Background | Role::Popup(_)) {
            self.bookmarks.lock().unwrap().listen(&queue);
        }
        if self.has("proxy") && matches!(role, Role::Background | Role::Popup(_) | Role::Side(_)) {
            self.proxy.listen(&self.package.id, &queue);
        }
        if !matches!(role, Role::Content(..) | Role::User(..) | Role::Offscreen) {
            if self.has("privacy") {
                self.privacy.listen(&self.package.id, &queue);
            }
            if let Some(list) = &self.reading_list {
                list.lock().unwrap().listen(&queue);
            }
            if let Some(history) = self.history.as_ref().filter(|_| self.has("history")) {
                history.lock().unwrap().listen(&queue);
            }
        }
        let guard = EndpointGuard(self.clone(), id);
        let metrics = !matches!(role, Role::Content(..) | Role::User(..) | Role::Offscreen)
            && (self.has("idle") || self.has("system.display") || self.has("system.storage"));
        Arc::new(move |input| {
            let _guard = &guard;
            if input.is_empty() {
                if metrics {
                    broker.sample_metrics();
                }
                let mut s = broker.state.lock().unwrap();
                if matches!(role, Role::User(..)) && !s.clients.contains_key(&id) {
                    return String::new();
                }
                broker.poll_client(&mut s, id, &queue);
                if matches!(role, Role::User(..)) {
                    let mut events = queue.0.lock().unwrap();
                    while let Some(event) = events.pop_front() {
                        if let Ok(value) = serde_json::from_str::<Value>(&event) {
                            if matches!(
                                value["type"].as_str(),
                                Some("response" | "post" | "disconnect")
                            ) {
                                return event;
                            }
                        }
                    }
                    return String::new();
                }
                if let Some(client) = s.clients.get_mut(&id) {
                    if !queue.0.lock().unwrap().is_empty() {
                        client.last_active = Instant::now();
                    }
                }
                return queue.0.lock().unwrap().pop_front().unwrap_or_default();
            }
            match serde_json::from_str(input)
                .map_err(|e| e.to_string())
                .and_then(|msg| broker.call(id, role, msg))
            {
                Ok(value) => json!({"value":value}),
                Err(error) => json!({"error":error}),
            }
            .to_string()
        })
    }

    fn call(self: &Arc<Self>, id: u64, role: Role, input: Value) -> Result<Value, String> {
        let privileged = !matches!(role, Role::Content(..) | Role::User(..) | Role::Offscreen);
        let op = input["op"].as_str().unwrap_or_default();
        let mut args = input["args"].clone();
        let mut s = self.state.lock().unwrap();
        s.clients
            .get_mut(&id)
            .ok_or("Extension context invalidated")?
            .last_active = Instant::now();
        if let Role::User(tab, frame, world) = role {
            if op == "config" {
                return Ok(json!({"userMessaging":true,"id":self.package.id}));
            }
            if !matches!(op, "message" | "connect" | "post" | "disconnect")
                || !self.has("userScripts")
                || !self.can_inject(&s, tab, frame)
                || (frame == 0 && !s.tabs.get(&tab).is_some_and(|t| t.host))
            {
                return Err("Unavailable in user script worlds".into());
            }
            let worlds = self.world_ids.lock().unwrap();
            let name = worlds
                .iter()
                .find_map(|(name, &id)| (world == id).then_some(name))
                .ok_or("Unknown user world")?;
            if s.data["userWorlds"][name]["messaging"] != true {
                return Err("User script messaging disabled".into());
            }
        }
        let rtc = matches!(
            role,
            Role::Devtools(_) | Role::Panel(_) | Role::Side(_) | Role::Popup(_) | Role::Offscreen
        );
        if rtc && op == "rtc" {
            return rtc::call(s.clients.get_mut(&id).unwrap(), self, args);
        }
        if privileged && op == "systemMetric" {
            drop(s);
            return self.metric(id, &args);
        }
        let capture = (privileged || role == Role::Offscreen)
            && (self.has("tabCapture") || self.has("desktopCapture"));
        if privileged && self.has("desktopCapture") && op == "chooseMedia" {
            return self.choose_media(&mut s, id, &args);
        }
        if op == "encodeVideo" && capture {
            drop(s);
            return recording::encode(&args);
        }
        if op == "video" && capture {
            return s.video_call(id, privileged && self.has("tabCapture"), &args);
        }
        if role == Role::Offscreen
            && !matches!(
                op,
                "config" | "resource" | "message" | "respond" | "connect" | "post" | "disconnect"
            )
        {
            return Err("Unavailable in offscreen documents".into());
        }
        let current_window = match role {
            Role::Popup(tab) | Role::Side(tab) | Role::Devtools(tab) | Role::Panel(tab)
                if s.windows.index(tab).is_some() =>
            {
                s.windows.owner(tab)
            }
            _ => s.windows.current(),
        };
        if op == "windowRead" && args["id"] == -2 && args["lastFocused"] != true {
            args["id"] = json!(current_window);
        }
        if matches!(op, "tabCreate" | "openPopup" | "capture")
            && (args["windowId"].is_null() || args["windowId"] == -2)
            && args.is_object()
        {
            args["windowId"] = json!(current_window);
        }
        if op == "management" && privileged {
            drop(s);
            return self.management(&args);
        }
        if matches!(op, "external" | "externalConnect") && privileged {
            let reply = s.clients[&id].queue.clone();
            drop(s);
            return self.external(id, reply, &args, op == "externalConnect");
        }
        if op == "detectLanguage" {
            drop(s);
            return Ok(super::language::detect(
                args["text"].as_str().ok_or("Expected text")?,
            ));
        }
        if privileged && op == "tabLanguage" {
            let id = args
                .get("tabId")
                .map(|v| v.as_u64().ok_or("Invalid tab ID"))
                .transpose()?
                .unwrap_or(s.active);
            let tab = s.tabs.get(&id).ok_or("Unknown tab")?;
            if !tab.host && !tab.granted && !self.has("tabs") {
                return Err("Missing tab permission".into());
            }
            return Ok(json!(if tab.language.is_empty() {
                "und"
            } else {
                tab.language
            }));
        }
        if privileged && op == "packageDirectory" {
            drop(s);
            return Ok(json!(self
                .package
                .directory(args["path"].as_str().ok_or("Missing path")?)?));
        }
        if op == "resource" {
            drop(s);
            let path = args["path"].as_str().ok_or("Missing resource")?;
            if matches!(role, Role::Content(..)) && !self.web_accessible(path, role) {
                return Err("Resource is not web accessible".into());
            }
            let mut remaining = 16 * 1024 * 1024;
            if args["binary"] == true {
                return fetch::resource(&self.package, path, &mut remaining);
            }
            return self.package.text(path, &mut remaining).map(Value::String);
        }
        if matches!(
            op,
            "tabConnect"
                | "tabMessage"
                | "executeScript"
                | "insertCSS"
                | "removeCSS"
                | "executeUserScript"
                | "frames"
        ) && args.get("documentId").is_some()
            && privileged
        {
            let document = s.document(&args["documentId"]).filter(|&(tab, frame)| {
                (args.get("tabId").is_none() && op == "frames" || args["tabId"] == tab)
                    && args.get("frameId").is_none_or(|v| v == frame)
            });
            match document {
                Some((tab, frame)) => {
                    args["frameId"] = json!(frame);
                    args["tabId"] = json!(tab);
                }
                None if op == "frames" => return Ok(json!([])),
                None => return Err("Unknown or stale target document".into()),
            }
        }
        let target = args["tabId"].as_u64().unwrap_or(0);
        match op {
            "pageCapture" if privileged && self.has("pageCapture") => {
                return self.capture(&mut s, id, &args, true)
            }
            "capture" if privileged => return self.capture(&mut s, id, &args, false),
            "debugger" if privileged && self.has("debugger") => {
                return devtools::debugger(&mut s, id, &args)
            }
            "inspect" | "resourceTree" | "resourceContent" | "har" | "content" => {
                return devtools::call(&mut s, id, op, &args)
            }
            "setUninstallURL" if privileged => {
                let mut data = s.data.clone();
                let value = &args["url"];
                data["uninstallURL"] = if value == "" {
                    Value::Null
                } else {
                    let url = tab_url(value)?;
                    if url.len() > 1023 {
                        return Err("Uninstall URL too long".into());
                    }
                    Value::String(url)
                };
                self.save(&data)?;
                s.data = data;
                return Ok(Value::Null);
            }
            "openOptionsPage" | "openPopup" if privileged => {
                let window = s.windows.resolve(&args["windowId"])?;
                let tab = s.windows.active(window, s.active);
                if tab == 0 {
                    return Err("No active browser window".into());
                }
                let path = if op == "openOptionsPage" {
                    self.options_page().ok_or("No options page")?.into()
                } else {
                    if s.tabs
                        .get(&tab)
                        .and_then(|t| t.disabled)
                        .unwrap_or(s.disabled)
                    {
                        return Err("Action disabled".into());
                    }
                    self.popup_path(&s, tab)
                };
                self.read_popup(&path)?;
                s.open_popup = Some((tab, path));
            }
            "contexts" if privileged => return Ok(self.contexts(&s, &args)),
            "offscreen" if privileged && self.has("offscreen") => {
                return self.offscreen(&mut s, id, &args)
            }
            "menus" if privileged && self.has("contextMenus") => {
                return menus::edit(&mut s.menus, &args)
            }
            "createPanel" if matches!(role, Role::Devtools(_)) => {
                let path = args["path"].as_str().ok_or("Missing panel path")?;
                self.read_popup(path)?;
                let title = args["title"].as_str().ok_or("Missing panel title")?;
                let client = s.clients.get_mut(&id).unwrap();
                if client.panels.len() >= 8 {
                    return Err("Too many panels".into());
                }
                let index = client.panels.len();
                client.panels.push((title.into(), path.into()));
                return Ok(json!(index));
            }
            "bookmarks" if privileged && self.has("bookmarks") => {
                drop(s);
                return self.bookmarks.lock().unwrap().call(
                    self.storage.as_deref().and_then(Path::parent),
                    args["method"].as_str().unwrap_or_default(),
                    &args,
                );
            }
            "cookies" if privileged && self.has("cookies") => return self.cookies(&mut s, &args),
            "downloads" if privileged && self.has("downloads") => {
                return self.download(&mut s, &args)
            }
            "decideRequest" if role == Role::Background => {
                let token = args["token"].as_u64().ok_or("Missing decision ID")?;
                if let Some((client, tx)) = s.decisions.get(&token) {
                    if *client == id {
                        let _ = tx.send(args.clone());
                    }
                }
            }
            "requestListener" if privileged && self.has("webRequest") => {
                return self.listener(&mut s, id, &args)
            }
            "noticePermission" if privileged => {
                return Ok(json!(if self.has("notifications") {
                    "granted"
                } else {
                    "denied"
                }))
            }
            "notification" if privileged && self.has("notifications") => {
                return self.notification(&mut s, &args)
            }
            "side" if privileged && self.has("sidePanel") => return self.side(&mut s, &args),
            "contentSetting" if privileged && self.has("contentSettings") => {
                return self.content_setting(&mut s, &args)
            }
            "privacy" if privileged && self.has("privacy") => {
                return self.privacy_call(&mut s, &args)
            }
            "proxy" if privileged && self.has("proxy") => return self.proxy_call(&mut s, &args),
            "browsingData" if privileged && self.has("browsingData") => {
                drop(s);
                return self.clear_data(&args);
            }
            "readingList" if privileged && self.has("readingList") => {
                drop(s);
                return self
                    .reading_list
                    .as_ref()
                    .ok_or("Reading list unavailable")?
                    .lock()
                    .unwrap()
                    .call(
                        args["method"].as_str().unwrap_or_default(),
                        &args["details"],
                    );
            }
            "topSites" if privileged && self.has("topSites") => {
                drop(s);
                return Ok(self
                    .history
                    .as_ref()
                    .ok_or("History unavailable")?
                    .lock()
                    .unwrap()
                    .top_sites());
            }
            "history" if privileged && self.has("history") => {
                drop(s);
                return self
                    .history
                    .as_ref()
                    .ok_or("Missing history permission")?
                    .lock()
                    .unwrap()
                    .call(
                        args["method"].as_str().unwrap_or_default(),
                        &args["details"],
                    );
            }
            "fetch" if privileged => return self.start_fetch(&mut s, id, args),
            "config" => {
                let areas = ["local", "sync", "session", "managed"]
                    .into_iter()
                    .filter(|area| privileged || !s.trusted(area))
                    .collect::<Vec<_>>();
                let os = match std::env::consts::OS {
                    "macos" => "mac",
                    "windows" => "win",
                    other => other,
                };
                let arch = match std::env::consts::ARCH {
                    "x86" => "x86-32",
                    "x86_64" => "x86-64",
                    "aarch64" => "arm64",
                    other => other,
                };
                return Ok(json!({
                    "id":self.package.id, "manifest":self.manifest,"native":self.has("nativeMessaging"),
                    "rtc":rtc,"platform":{"os":os,"arch":arch},"metrics":self.metrics(),
                    "inspectedTab":match role{Role::Devtools(tab)|Role::Panel(tab)=>Some(tab),_=>None},
                    "messages":self.messages, "privileged":privileged,"video":capture,"tabCapture":privileged && self.has("tabCapture"),"desktopCapture":privileged && self.has("desktopCapture"),
                    "navigation":self.has("webNavigation"),
                    "dnr":self.has_network_rules(),
                    "unpacked":self.package.unpacked(),
                    "dnrFeedback":self.has("declarativeNetRequestFeedback"),
                    "alarms":self.has("alarms"),
                    "storage":role!=Role::Offscreen && self.has("storage"),
                    "scripting":self.has("scripting"), "userScripts":self.has("userScripts"), "areas":areas
                }));
            }
            "access" | "bytes" | "keys" | "get" | "set" | "remove" | "clear"
                if self.has("storage") =>
            {
                return self.storage(&mut s, op, &args, privileged)
            }
            "userScripts.configureWorld"
            | "userScripts.getWorldConfigurations"
            | "userScripts.resetWorldConfiguration"
                if privileged && self.has("userScripts") =>
            {
                return self.world_settings(&mut s, op, &args)
            }
            "userScripts.register"
            | "userScripts.update"
            | "userScripts.unregister"
            | "userScripts.getScripts"
                if privileged && self.has("userScripts") =>
            {
                return self.script_call(&mut s, op, &args)
            }
            "registerContentScripts"
            | "unregisterContentScripts"
            | "getRegisteredContentScripts"
            | "updateContentScripts"
                if privileged && self.has("scripting") =>
            {
                return self.script_call(&mut s, op, &args)
            }
            "getMatchedRules" | "testMatchOutcome" | "watchMatchedRules"
                if privileged && self.has_network_rules() =>
            {
                return self.rule_feedback(&s, id, op, &args);
            }
            "isRegexSupported" if privileged && self.has_network_rules() => {
                let pattern = args["regex"].as_str().ok_or("Missing regex")?;
                let condition = json!({"regexFilter":pattern,"isUrlFilterCaseSensitive":args["isCaseSensitive"]==true});
                let rule = json!({"id":1,"action":{"type":"allow"},"condition":condition});
                let supported = network::Changes::parse(&Value::Array(vec![rule])).is_ok();
                return Ok(json!({"isSupported":supported}));
            }
            "getEnabledRulesets"
            | "updateEnabledRulesets"
            | "getDisabledRuleIds"
            | "updateStaticRules"
                if privileged && self.has_network_rules() =>
            {
                let sets: network::Rulesets = serde_json::from_value(
                    self.manifest
                        .get("declarative_net_request")
                        .cloned()
                        .unwrap_or_else(|| json!({"rule_resources":[]})),
                )
                .map_err(|e| e.to_string())?;
                let enabled = sets.enabled(
                    self.saved_rules(&s),
                    if op == "updateEnabledRulesets" {
                        &args
                    } else {
                        &Value::Null
                    },
                )?;
                if op == "getEnabledRulesets" {
                    return Ok(json!(enabled));
                }
                let mut budget = 32 * 1024 * 1024;
                let mut disabled = self.disabled_rules(&s);
                if matches!(op, "getDisabledRuleIds" | "updateStaticRules") {
                    let mut limit = 32 * 1024 * 1024;
                    let result = sets.static_rules(
                        &mut disabled,
                        &args,
                        op == "updateStaticRules",
                        &mut |path| self.package.text(path, &mut limit),
                    )?;
                    if op == "getDisabledRuleIds" {
                        return Ok(result);
                    }
                }
                let rules = sets.load(&enabled, &disabled, &mut |path| {
                    self.package.text(path, &mut budget)
                })?;
                let mut data = s.data.clone();
                data["enabledRulesets"] = json!(enabled);
                data["disabledRules"] = disabled;
                data["rulesVersion"] = self.manifest["version"].clone();
                self.save(&data)?;
                s.data = data;
                self.changes.write().unwrap().packaged = Some(rules);
            }
            "getDynamicRules" | "getSessionRules" | "updateDynamicRules" | "updateSessionRules"
                if privileged && self.has_network_rules() =>
            {
                let session = op.ends_with("SessionRules");
                let current = if session {
                    &s.session_rules
                } else {
                    &s.data["dynamicRules"]
                };
                let update = op.starts_with("update");
                let value = network::edit(current, &args, update)?;
                if !update {
                    return Ok(value);
                }
                let rules = network::Changes::parse(&value)?;
                if session {
                    s.session_rules = value
                } else {
                    let mut next = s.data.clone();
                    next["dynamicRules"] = value;
                    self.save(&next)?;
                    s.data = next;
                }
                self.changes.write().unwrap().replace(session, rules);
            }
            "alarm" if privileged && self.has("alarms") => {
                if matches!(args["method"].as_str(), Some("get" | "getAll")) {
                    return s.alarm(&args, now_ms());
                }
                let previous = s.alarms.clone();
                let result = s.alarm(&args, now_ms())?;
                if let Err(error) = self.save_alarms(&mut s) {
                    s.alarms = previous;
                    return Err(error);
                }
                return Ok(result);
            }
            "containsPermissions" | "requestPermissions" | "removePermissions" if privileged => {
                return self.permission_call(&mut s, id, op, &args)
            }
            "permissions" if privileged => {
                let grants = self.grants.read().unwrap();
                let mut permissions = vec![];
                let mut origins = vec![];
                for name in ["permissions", "host_permissions"]
                    .iter()
                    .flat_map(|k| self.manifest[*k].as_array().into_iter().flatten())
                    .filter_map(Value::as_str)
                    .chain(grants.iter().map(String::as_str))
                {
                    if name.contains("://") || name == "<all_urls>" {
                        origins.push(name)
                    } else {
                        permissions.push(name)
                    }
                }
                return Ok(json!({"permissions":permissions,"origins":origins}));
            }
            "recentlyClosed" if privileged && self.has("sessions") => {
                let limit = args["maxResults"].as_u64().unwrap_or(25).min(25) as usize;
                return Ok(Value::Array(s.closed.iter().take(limit).map(|(id,url,time,window)|{
                    let mut entry=json!({"lastModified":time,"tab":{"sessionId":id,"active":false,"windowId":window}});
                    if self.has("tabs")||wurl::Url::parse(url).is_ok_and(|u|self.permits(&u)){entry["tab"]["url"]=json!(url)}
                    entry
                }).collect()));
            }
            "getZoom" if privileged => {
                let tab = args["tabId"]
                    .as_u64()
                    .unwrap_or_else(|| s.windows.active(current_window, s.active));
                if !s.tabs.contains_key(&tab) {
                    return Err("Unknown tab".into());
                }
                return Ok(json!(s.presentation.get(&tab).map_or(1., |p| p.zoom)));
            }
            "groupGet" | "groupQuery" if privileged && self.has("tabGroups") => {
                if op == "groupGet" {
                    return s
                        .groups
                        .get(&args["id"].as_u64().ok_or("Missing group ID")?)
                        .cloned()
                        .ok_or("Unknown tab group".into());
                }
                if args["windowId"] == -2 {
                    args["windowId"] = json!(s.windows.current())
                }
                return Ok(Value::Array(
                    s.groups
                        .values()
                        .filter(|g| {
                            ["windowId", "color", "collapsed", "shared"]
                                .iter()
                                .all(|k| args[*k].is_null() || args[*k] == g[*k])
                                && args["title"].as_str().is_none_or(|t| {
                                    super::glob(t, g["title"].as_str().unwrap_or_default())
                                })
                        })
                        .cloned()
                        .collect(),
                ));
            }
            "windowRead" if privileged => return self.window_read(&s, &args),
            "groupUpdate" | "groupMove" | "tabGroup" | "tabUngroup" | "setZoom"
            | "windowCreate" | "windowUpdate" | "windowRemove" | "tabCreate" | "tabUpdate"
            | "tabMove" | "tabDuplicate" | "tabRestore" | "tabReload" | "tabRemove" | "tabBack"
            | "tabForward"
                if privileged =>
            {
                if s.requests.len() >= 32 {
                    return Err("Too many tab requests".into());
                }
                let known = |id: u64| {
                    // The shell resolves the ID. A newly created worker may
                    // not have published its first navigation yet.
                    if id != 0 {
                        Ok(id)
                    } else {
                        Err("Unknown tab")
                    }
                };
                let selected = || {
                    known(args.get("tabId").map_or_else(
                        || s.windows.active(current_window, s.active),
                        |v| v.as_u64().unwrap_or(0),
                    ))
                };
                let window_id = match op {
                    "groupUpdate" | "groupMove" => {
                        if !self.has("tabGroups") {
                            return Err("Missing tabGroups permission".into());
                        }
                        s.groups
                            .get(&args["id"].as_u64().ok_or("Missing group ID")?)
                            .and_then(|g| g["windowId"].as_u64())
                            .ok_or("Unknown group")?
                    }
                    "tabGroup" | "tabUngroup" => s
                        .windows
                        .owner(args["tabIds"][0].as_u64().ok_or("Missing tab ID")?),
                    "windowCreate" if args.get("tabId").is_some() => s.windows.owner(selected()?),
                    "windowCreate" | "tabCreate" | "tabRestore" => {
                        s.windows.resolve(&args["windowId"])?
                    }
                    "windowUpdate" | "windowRemove" => s.windows.resolve(&args["id"])?,
                    "tabRemove" => s.windows.owner(args["ids"][0].as_u64().unwrap_or_default()),
                    _ => s.windows.owner(selected()?),
                };
                let operation = match op {
                    "groupUpdate" | "groupMove" | "tabGroup" | "tabUngroup" => {
                        TabOperation::Group {
                            method: op.to_string(),
                            details: args.clone(),
                        }
                    }
                    "windowCreate" | "windowUpdate" | "windowRemove" => {
                        windows::operation(op, &args)?
                    }
                    "setZoom" => {
                        let factor = args["factor"]
                            .as_f64()
                            .filter(|v| *v == 0. || (0.25..=5.0).contains(v))
                            .ok_or("Invalid zoom factor")?;
                        TabOperation::Zoom(
                            selected()?,
                            if factor == 0. { 1. } else { factor as f32 },
                        )
                    }
                    "tabCreate" => TabOperation::Create {
                        pinned: args["pinned"].as_bool().unwrap_or(false),
                        index: args
                            .get("index")
                            .map(|v| {
                                v.as_u64()
                                    .and_then(|n| usize::try_from(n).ok())
                                    .ok_or("Invalid tab index")
                            })
                            .transpose()?,
                        url: args
                            .get("url")
                            .map(tab_url)
                            .transpose()?
                            .unwrap_or_else(|| "about:blank".into()),
                        active: args["active"].as_bool().unwrap_or(true),
                    },
                    "tabUpdate" => TabOperation::Update {
                        pinned: args["pinned"].as_bool(),
                        mute: args
                            .get("muted")
                            .map(|v| {
                                v.as_bool()
                                    .map(|b| (b, self.package.id.clone()))
                                    .ok_or("Expected boolean muted")
                            })
                            .transpose()?,
                        id: selected()?,
                        url: args.get("url").map(tab_url).transpose()?,
                        activate: args["active"] == true,
                    },
                    "tabDuplicate" => TabOperation::Duplicate(selected()?),
                    "tabMove" => {
                        let destination = if args.get("windowId").is_some() {
                            s.windows.resolve(&args["windowId"])?
                        } else {
                            window_id
                        };
                        let index = args["index"]
                            .as_i64()
                            .filter(|v| *v >= -1)
                            .ok_or("Invalid tab index")?;
                        if destination == window_id {
                            TabOperation::Move(selected()?, index)
                        } else {
                            TabOperation::Transfer(selected()?, destination, index)
                        }
                    }
                    "tabRestore" => {
                        if !self.has("sessions") {
                            return Err("Missing sessions permission".into());
                        }
                        let pos = s
                            .closed
                            .iter()
                            .position(|(id, _, _, _)| {
                                args["sessionId"].is_null() || args["sessionId"] == *id
                            })
                            .ok_or("Unknown session")?;
                        let (_, url, _, _) = s.closed.remove(pos).unwrap();
                        s.broadcast(Role::Background, json!({"type":"sessionChanged"}));
                        TabOperation::Create {
                            url,
                            active: true,
                            pinned: false,
                            index: None,
                        }
                    }
                    "tabReload" => TabOperation::Reload(selected()?),
                    "tabBack" | "tabForward" => TabOperation::History(selected()?, op == "tabBack"),
                    _ => {
                        let ids = args["ids"]
                            .as_array()
                            .ok_or("Missing tab IDs")?
                            .iter()
                            .map(|v| known(v.as_u64().unwrap_or(0)))
                            .collect::<Result<Vec<_>, _>>()?;
                        TabOperation::Remove(ids)
                    }
                };
                let reply = s.clients[&id].queue.clone();
                s.requests.push_back(TabRequest {
                    window_id,
                    grant: None,
                    operation,
                    reply,
                    token: args["token"].clone(),
                });
            }
            "omnibox" if privileged && self.manifest["omnibox"]["keyword"].is_string() => {
                return s.omnibox.update(&args)
            }
            "commands" if privileged => {
                let commands=self.commands().into_iter().map(|(name,shortcut,description)|{
                    json!({"name":name,"shortcut":shortcut,"description":description})
                }).collect::<Vec<_>>();
                return Ok(Value::Array(commands));
            }
            "frames" if privileged && self.has("webNavigation") => {
                let tab = s.tabs.get(&target).ok_or("Unknown tab")?;
                let mut frames = vec![
                    json!({"url":tab.url,"frameId":0,"documentId":s.document_id(target,0),"parentFrameId":-1,"errorOccurred":false}),
                ];
                for client in s.clients.values() {
                    if let Role::Content(id, frame) = client.role {
                        if id == target && frame != 0 {
                            frames.push(json!({"url":client.frame_url,"frameId":frame,"documentId":s.document_id(target,frame),"parentDocumentId":s.document_id(target,client.parent_frame),"parentFrameId":client.parent_frame,"errorOccurred":false}));
                        }
                    }
                }
                return Ok(Value::Array(frames));
            }
            "injectionFrames"
                if privileged && (self.has("scripting") || self.has("userScripts")) =>
            {
                let mut frames = s
                    .clients
                    .values()
                    .filter_map(|c| {
                        let Role::Content(id, frame) = c.role else {
                            return None;
                        };
                        (target == id && self.can_inject(&s, target, frame)).then_some(frame)
                    })
                    .collect::<Vec<_>>();
                frames.sort_unstable();
                if frames.is_empty() {
                    return Err("Missing scripting or host permission".into());
                }
                return Ok(Value::Array(frames.into_iter().map(|frame|json!({"frameId":frame,"documentId":s.document_id(target,frame)})).collect()));
            }
            "enable" | "disable" | "isEnabled" if privileged => {
                if op == "isEnabled" {
                    return Ok(json!(!s
                        .tabs
                        .get(&target)
                        .and_then(|t| t.disabled)
                        .unwrap_or(s.disabled)));
                }
                if target == 0 {
                    s.disabled = op == "disable";
                } else {
                    s.tabs.get_mut(&target).ok_or("Unknown tab")?.disabled = Some(op == "disable");
                }
            }
            "getBadgeTextColor"
            | "getBadgeBackgroundColor"
            | "setBadgeBackgroundColor"
            | "setBadgeTextColor"
            | "setIcon"
                if privileged =>
            {
                return self.style(&mut s, target, op, &args)
            }
            "getPopup" if privileged => return Ok(json!(self.popup_path(&s, target))),
            "setPopup" if privileged => {
                let path = args["popup"].as_str().ok_or("Missing popup path")?;
                if !path.is_empty() {
                    self.read_popup(path)?;
                }
                if target == 0 {
                    s.popup = Some(path.into())
                } else {
                    s.tabs.get_mut(&target).ok_or("Unknown tab")?.popup = Some(path.into())
                }
            }
            "query" if privileged => {
                let current = current_window;
                let window = if args["windowId"] == -2 {
                    json!(current)
                } else {
                    args["windowId"].clone()
                };
                let urls = match &args["url"] {
                    Value::Null => None,
                    Value::String(v) => Some(vec![Pattern::parse(v)?]),
                    Value::Array(v) => Some(
                        v.iter()
                            .map(|p| Pattern::parse(p.as_str().ok_or("Expected URL pattern")?))
                            .collect::<Result<Vec<_>, String>>()?,
                    ),
                    _ => return Err("Expected URL pattern or list".into()),
                };
                let mut ids = s.tabs.keys().copied().collect::<Vec<_>>();
                ids.sort_unstable_by_key(|id| (s.windows.owner(*id), s.windows.index(*id), *id));
                return Ok(Value::Array(
                    ids.into_iter()
                        .map(|i| self.tab(&s, i))
                        .filter(|tab| window.is_null() || tab["windowId"] == window)
                        .filter(|tab| {
                            args["currentWindow"]
                                .as_bool()
                                .is_none_or(|want| want == (tab["windowId"] == current))
                                && args["lastFocusedWindow"].as_bool().is_none_or(|want| {
                                    want == (tab["windowId"] == s.windows.current())
                                })
                        })
                        .filter(|tab| args["active"].is_null() || args["active"] == tab["active"])
                        .filter(|tab| {
                            args["groupId"].is_null() || args["groupId"] == tab["groupId"]
                        })
                        .filter(|tab| args["index"].is_null() || tab["index"] == args["index"])
                        .filter(|tab| {
                            args["title"].as_str().is_none_or(|pattern| {
                                tab["title"]
                                    .as_str()
                                    .is_some_and(|title| super::glob(pattern, title))
                            })
                        })
                        .filter(|t| args["audible"].is_null() || args["audible"] == t["audible"])
                        .filter(|t| {
                            args["muted"].is_null() || args["muted"] == t["mutedInfo"]["muted"]
                        })
                        .filter(|tab| args["pinned"].is_null() || tab["pinned"] == args["pinned"])
                        .filter(|tab| args["status"].is_null() || tab["status"] == args["status"])
                        .filter(|tab| {
                            urls.as_ref().is_none_or(|patterns| {
                                tab["url"]
                                    .as_str()
                                    .and_then(|v| wurl::Url::parse(v).ok())
                                    .is_some_and(|url| {
                                        patterns.iter().any(|p| {
                                            p.matches(
                                                url.scheme(),
                                                &url.hostname(),
                                                &(url.path_str() + &url.query_str()),
                                            )
                                        })
                                    })
                            })
                        })
                        .collect(),
                ));
            }
            "tab" if privileged && s.tabs.contains_key(&target) => return Ok(self.tab(&s, target)),
            "title" | "badge" if privileged => {
                let value = args[if op == "badge" { "text" } else { "title" }]
                    .as_str()
                    .map(String::from);
                if target == 0 {
                    if op == "badge" {
                        s.badge = value.unwrap_or_default()
                    } else {
                        s.title = value.unwrap_or_default()
                    }
                } else {
                    let tab = s.tabs.get_mut(&target).ok_or("Unknown tab")?;
                    if op == "badge" {
                        tab.badge = value
                    } else {
                        tab.title = value
                    }
                }
            }
            "getTitle" if privileged => {
                return Ok(json!(s
                    .tabs
                    .get(&target)
                    .and_then(|t| t.title.as_ref())
                    .unwrap_or(&s.title)))
            }
            "getBadge" if privileged => {
                return Ok(json!(s
                    .tabs
                    .get(&target)
                    .and_then(|t| t.badge.as_ref())
                    .unwrap_or(&s.badge)))
            }
            "nativeConnect" | "nativeSend" if privileged && self.has("nativeMessaging") => {
                if s.clients.values().map(|c| c.native.len()).sum::<usize>() >= 8 {
                    return Err("Native host limit reached".into());
                }
                let port = next_id();
                let connection = native::Connection::open(
                    args["name"].as_str().ok_or("Missing host name")?,
                    &self.package.id,
                    &args,
                    op == "nativeSend",
                )?;
                s.clients
                    .get_mut(&id)
                    .unwrap()
                    .native
                    .insert(port, connection);
                return Ok(json!(port));
            }
            "post" | "disconnect" => {
                let port = args["port"].as_u64().ok_or("Missing port")?;
                let client = s.clients.get_mut(&id).unwrap();
                if let Some(peer) = client.external.get(&port) {
                    if op == "disconnect" {
                        client.external.remove(&port);
                    } else {
                        peer.post(&args["message"])?
                    }
                    return Ok(Value::Null);
                }
                let native = &mut client.native;
                if let Some(connection) = native.get(&port) {
                    if op == "disconnect" {
                        native.remove(&port);
                    } else {
                        connection.send(&args["message"])?
                    }
                    return Ok(Value::Null);
                }
                let &(a, b) = s.ports.get(&port).ok_or("Disconnected port")?;
                let other = if id == a {
                    b
                } else if id == b {
                    a
                } else {
                    return Err("Invalid port".into());
                };
                if op == "disconnect" {
                    s.ports.remove(&port);
                }
                let q = s
                    .clients
                    .get(&other)
                    .and_then(|c| c.queue.upgrade())
                    .ok_or("Disconnected port")?;
                q.push(json!({"type":op,"port":port,"message":args["message"]}))?;
            }
            "respond" => {
                let request = args["request"].as_u64().ok_or("Missing request")?;
                if s.pending.get(&request).is_some_and(|p| p.to == id) {
                    let p = s.pending.remove(&request).unwrap();
                    if let Some(q) = p.reply.upgrade() {
                        q.push(json!({"type":"response","token":p.token,"value":args["value"],"error":args["error"]}))?;
                    }
                }
            }
            "message" | "tabMessage" | "connect" | "tabConnect" | "insertCSS" | "removeCSS"
            | "executeScript" | "executeUserScript" => {
                if !matches!(op, "message" | "connect") && !privileged {
                    return Err("Missing tab permission".into());
                }
                let dest = if matches!(op, "message" | "connect") {
                    if role == Role::Background && s.hidden.is_some() {
                        Role::Offscreen
                    } else {
                        Role::Background
                    }
                } else {
                    Role::Content(target, args["frameId"].as_u64().unwrap_or(0))
                };
                let request = next_id();
                let token = args["token"].clone();
                let connect = matches!(op, "connect" | "tabConnect");
                let event = if connect || matches!(op, "message" | "tabMessage") {
                    let mut sender = json!({"id":self.package.id});
                    if let Role::Content(tab_id, frame_id) | Role::User(tab_id, frame_id, _) = role
                    {
                        sender["tab"] = self.tab(&s, tab_id);
                        if let Some(url) = &s.clients[&id].frame_url {
                            sender["url"] = json!(url)
                        } else if let Some(tab) = s.tabs.get(&tab_id) {
                            sender["url"] = json!(tab.url)
                        }
                        sender["frameId"] = json!(frame_id);
                        sender["documentId"] = json!(s.document_id(tab_id, frame_id));
                    }
                    if let Role::User(_, _, world) = role {
                        let worlds = self.world_ids.lock().unwrap();
                        sender["userScriptWorldId"] = json!(worlds
                            .iter()
                            .find_map(|(name, &key)| (key == world).then_some(name)));
                    }
                    json!({"type":if connect{"connect"}else{"message"},"userScript":matches!(role,Role::User(..)),"request":request,"name":args["name"],"message":args["message"],"sender":sender})
                } else if op == "executeUserScript" {
                    let frame = args["frameId"].as_u64().unwrap_or(0);
                    if !self.has("userScripts")
                        || !self.can_inject(&s, target, frame)
                        || (frame == 0 && !s.tabs.get(&target).is_some_and(|t| t.host))
                    {
                        return Err("Missing userScripts or host permission".into());
                    }
                    let url = s
                        .clients
                        .values()
                        .find(|c| c.role == dest)
                        .and_then(|c| c.frame_url.as_deref())
                        .ok_or("Unknown document")?;
                    self.user_injection(&s, &args, request, frame, url)?
                } else {
                    if !self.has("scripting")
                        || !self.can_inject(&s, target, args["frameId"].as_u64().unwrap_or(0))
                    {
                        return Err("Missing scripting or host permission".into());
                    }
                    if args["world"]
                        .as_str()
                        .is_some_and(|v| !matches!(v, "MAIN" | "ISOLATED"))
                    {
                        return Err("Unsupported injection target".into());
                    }
                    let mut remaining = 32 * 1024 * 1024;
                    let mut sources = Vec::new();
                    if let Some(files) = args["files"].as_array() {
                        for file in files {
                            sources.push(
                                self.package.text(
                                    file.as_str().ok_or("Invalid filename")?,
                                    &mut remaining,
                                )?,
                            )
                        }
                    } else if let Some(css) = args["css"].as_str() {
                        sources.push(css.to_string())
                    } else if !args["func"].is_string() {
                        return Err("Missing injection source".into());
                    }
                    args["sources"] = json!(sources);
                    args["op"] = json!(op);
                    if op == "executeScript" && args["world"] == "MAIN" {
                        let source = if let Some(func) = args["func"].as_str() {
                            let values = args["args"].as_array().cloned().unwrap_or_default();
                            format!("({func})(...{})", json!(values))
                        } else {
                            sources.join("\n;\n")
                        };
                        json!({"type":"mainInject","request":request,"source":source,"frameId":args["frameId"]})
                    } else {
                        json!({"type":"inject","request":request,"args":args})
                    }
                };
                if s.pending.len() + s.ports.len() >= 512 {
                    return Err("Too many pending messages".into());
                }
                let (to, q) = s
                    .clients
                    .iter()
                    .find_map(|(&key, c)| {
                        (key != id && c.role == dest)
                            .then(|| c.queue.upgrade().map(|q| (key, q)))
                            .flatten()
                    })
                    .ok_or("Could not establish connection. Receiving end does not exist.")?;
                q.push(event)?;
                if connect {
                    s.ports.insert(request, (id, to));
                    return Ok(json!(request));
                }
                let reply = s.clients[&id].queue.clone();
                s.pending.insert(
                    request,
                    Pending {
                        reply,
                        to,
                        token,
                        deadline: Instant::now() + Duration::from_secs(30),
                    },
                );
            }
            _ => return Err("Unsupported operation or missing permission".into()),
        }
        Ok(Value::Null)
    }

    fn can_inject(&self, s: &State, tab: u64, frame: u64) -> bool {
        if frame == 0 {
            return s.tabs.get(&tab).is_some_and(|t| t.host || t.granted);
        }
        s.clients
            .values()
            .find(|c| c.role == Role::Content(tab, frame))
            .and_then(|c| c.frame_url.as_deref())
            .and_then(|url| wurl::Url::parse(url).ok())
            .is_some_and(|url| self.permits(&url))
    }
    fn web_accessible(&self, path: &str, role: Role) -> bool {
        let Role::Content(tab, frame) = role else {
            return false;
        };
        let state = self.state.lock().unwrap();
        let address = state
            .clients
            .values()
            .find(|c| c.role == role)
            .and_then(|c| c.frame_url.as_deref())
            .or_else(|| {
                state
                    .tabs
                    .get(&tab)
                    .filter(|_| frame == 0)
                    .map(|t| t.url.as_str())
            });
        let Some(url) = address
            .and_then(|v| wurl::Url::parse(v).ok())
            .filter(|u| matches!(u.scheme(), "http" | "https"))
        else {
            return false;
        };
        self.web_accessible_at(path, &url)
    }
    pub(in crate::extensions) fn web_accessible_at(&self, path: &str, url: &wurl::Url) -> bool {
        self.manifest["web_accessible_resources"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|rule| {
                if self.manifest["manifest_version"] == 2 {
                    return rule
                        .as_str()
                        .is_some_and(|p| super::wildcard(p.trim_start_matches('/'), path));
                }
                rule["resources"].as_array().into_iter().flatten().any(|p| {
                    p.as_str()
                        .is_some_and(|p| super::wildcard(p.trim_start_matches('/'), path))
                }) && rule["matches"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter_map(|s| Pattern::parse(s).ok())
                    .any(|p| p.matches(url.scheme(), &url.hostname(), &url.path_str()))
            })
    }

    fn storage(
        &self,
        s: &mut State,
        op: &str,
        a: &Value,
        privileged: bool,
    ) -> Result<Value, String> {
        let area = a["area"].as_str().ok_or("Missing storage area")?;
        if !matches!(area, "local" | "sync" | "session" | "managed")
            || (!privileged && s.trusted(area))
        {
            return Err("Storage area unavailable".into());
        }
        if op == "access" && privileged {
            let trusted = match a["accessLevel"].as_str() {
                Some("TRUSTED_CONTEXTS") => true,
                Some("TRUSTED_AND_UNTRUSTED_CONTEXTS") => false,
                _ => return Err("Invalid access level".into()),
            };
            s.trusted_only.insert(area.to_owned(), trusted);
            return Ok(Value::Null);
        }
        if area == "managed" && !matches!(op, "get" | "keys" | "bytes") {
            return Err("Managed storage is read-only".into());
        }
        let old = if area == "managed" {
            &self.managed
        } else if area == "session" {
            &s.session
        } else {
            &s.data[area]
        }
        .as_object()
        .cloned()
        .unwrap_or_default();
        let mut new = old.clone();
        let keys = &a["keys"];
        let selected = match keys {
            Value::String(key) => vec![key.as_str()],
            Value::Array(keys) => keys
                .iter()
                .map(|k| k.as_str().ok_or("Invalid storage key"))
                .collect::<Result<_, _>>()?,
            Value::Object(defaults) => defaults.keys().map(String::as_str).collect(),
            Value::Null => old.keys().map(String::as_str).collect(),
            _ => return Err("Invalid storage keys".into()),
        };
        match op {
            "bytes" => {
                return Ok(json!(selected
                    .into_iter()
                    .filter_map(|k| old.get(k).map(|v| k.len() + v.to_string().len()))
                    .sum::<usize>()))
            }
            "keys" => return Ok(json!(old.keys().collect::<Vec<_>>())),
            "get" => {
                let mut out = keys.as_object().cloned().unwrap_or_default();
                for key in selected {
                    if let Some(v) = old.get(key) {
                        out.insert(key.to_string(), v.clone());
                    }
                }
                return Ok(Value::Object(out));
            }
            "set" => new.extend(
                a["items"]
                    .as_object()
                    .ok_or("Expected storage items")?
                    .clone(),
            ),
            "remove" if keys.is_string() || keys.is_array() => {
                for key in selected {
                    new.remove(key);
                }
            }
            "clear" => new.clear(),
            _ => return Err("Expected key or list of keys".into()),
        }
        let mut changes = Map::new();
        for key in old.keys().chain(new.keys()) {
            if old.get(key) == new.get(key) {
                continue;
            }
            let mut change = json!({});
            if let Some(v) = old.get(key) {
                change["oldValue"] = v.clone()
            }
            if let Some(v) = new.get(key) {
                change["newValue"] = v.clone()
            }
            changes.insert(key.clone(), change);
        }
        if changes.is_empty() {
            return Ok(Value::Null);
        }
        if area == "session" {
            if serde_json::to_vec(&new).unwrap().len() > 10 * 1024 * 1024 {
                return Err("Session storage quota exceeded".into());
            }
            s.session = Value::Object(new)
        } else {
            let mut data = s.data.clone();
            data[area] = Value::Object(new);
            self.save(&data)?;
            s.data = data;
        }
        let event = json!({"type":"changes","area":area,"changes":changes});
        for client in s.clients.values() {
            if matches!(client.role, Role::Offscreen | Role::User(..))
                || (s.trusted(area) && matches!(client.role, Role::Content(..)))
            {
                continue;
            }
            if let Some(q) = client.queue.upgrade() {
                let _ = q.push(event.clone());
            }
        }
        Ok(Value::Null)
    }
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.
}

impl State {
    fn document_id(&self, tab: u64, frame: u64) -> String {
        let document = self.tabs.get(&tab).map_or(0, |t| t.document);
        format!("{document:016x}{frame:016x}")
    }
    fn document(&self, doc: &Value) -> Option<(u64, u64)> {
        self.clients.values().find_map(|client| {
            let Role::Content(tab, frame) = client.role else {
                return None;
            };
            (doc.as_str()? == self.document_id(tab, frame)).then_some((tab, frame))
        })
    }
    fn alarm(&mut self, args: &Value, now: f64) -> Result<Value, String> {
        let name = args["name"].as_str().unwrap_or("");
        match args["method"].as_str() {
            Some("get") => Ok(self.alarms.get(name).cloned().unwrap_or_default()),
            Some("getAll") => Ok(json!(self.alarms.values().collect::<Vec<_>>())),
            Some("clear") => Ok(json!(self.alarms.remove(name).is_some())),
            Some("clearAll") => {
                let had = !self.alarms.is_empty();
                self.alarms.clear();
                Ok(json!(had))
            }
            Some("create") => {
                let info = &args["info"];
                let number = |key: &str| {
                    info.get(key)
                        .map(|v| {
                            v.as_f64()
                                .filter(|n| *n >= 0. && *n < 1e16)
                                .ok_or("Invalid alarm time")
                        })
                        .transpose()
                };
                let when = number("when")?;
                let delay = number("delayInMinutes")?;
                let period = number("periodInMinutes")?;
                if when.is_some() && delay.is_some() || period == Some(0.) {
                    return Err("Invalid alarm schedule".into());
                }
                let scheduled = match when {
                    Some(t) => t,
                    None => now + delay.or(period).ok_or("Missing alarm schedule")? * 60000.,
                };
                if name.len() > 1024
                    || (self.alarms.len() >= 500 && !self.alarms.contains_key(name))
                {
                    return Err("Alarm limit exceeded".into());
                }
                let mut alarm = json!({"name":name,"scheduledTime":scheduled});
                if let Some(minutes) = period {
                    alarm["periodInMinutes"] = json!(minutes.max(0.5))
                }
                if info["persistAcrossSessions"] == false {
                    alarm["persistAcrossSessions"] = json!(false)
                }
                self.alarms.insert(name.into(), alarm);
                Ok(Value::Null)
            }
            _ => Err("Unknown alarm method".into()),
        }
    }
    fn fire_alarms(&mut self, now: f64) -> bool {
        let mut changed = false;
        self.alarms.retain(|_, alarm| {
            if alarm["scheduledTime"].as_f64().unwrap() > now {
                return true;
            }
            changed = true;
            let event = json!({"type":"alarm","alarm":alarm});
            for client in self
                .clients
                .values()
                .filter(|c| !matches!(c.role, Role::Content(..) | Role::User(..) | Role::Offscreen))
            {
                if let Some(queue) = client.queue.upgrade() {
                    let _ = queue.push(event.clone());
                }
            }
            if let Some(period) = alarm["periodInMinutes"].as_f64() {
                alarm["scheduledTime"] = json!(now + period * 60000.);
                true
            } else {
                false
            }
        });
        changed
    }
}

impl State {
    fn trusted(&self, area: &str) -> bool {
        self.trusted_only
            .get(area)
            .copied()
            .unwrap_or(area == "session")
    }
    fn broadcast(&self, role: Role, event: Value) {
        for client in self.clients.values().filter(|c| c.role == role) {
            if let Some(q) = client.queue.upgrade() {
                let _ = q.push(event.clone());
            }
        }
    }
    fn expire(&mut self, id: u64, queue: &Queue) {
        self.ports.retain(|port, &mut (a, b)| {
            let other = if id == a {
                b
            } else if id == b {
                a
            } else {
                return self.clients.contains_key(&a) || self.clients.contains_key(&b);
            };
            if self
                .clients
                .get(&other)
                .is_none_or(|client| client.queue.strong_count() == 0)
            {
                let _ = queue.push(json!({"type":"disconnect","port":port}));
                return false;
            }
            true
        });
        self.pending.retain(|_, p| {
            let disconnected = |key| {
                self.clients
                    .get(key)
                    .is_none_or(|c| c.queue.strong_count() == 0)
            };
            let Some(sender) = p.reply.upgrade() else {
                return false;
            };
            if Instant::now() > p.deadline || disconnected(&p.to) {
                p.cancel(&sender);
                return false;
            }
            true
        })
    }
}
