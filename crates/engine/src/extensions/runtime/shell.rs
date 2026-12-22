//! State shared between extension contexts and the browser's native controls.
use super::*;

#[derive(Clone, PartialEq, Eq)]
pub struct Notice {
    pub extension: String,
    pub id: String,
    pub source: String,
    pub title: String,
    pub message: String,
    pub buttons: Vec<String>,
    pub progress: Option<u8>,
    pub items: Vec<String>,
    pub context: String,
    kind: String,
    serial: u64,
}

#[derive(Default)]
pub(super) struct Controls {
    notices: Vec<Notice>,
    pub(super) options: HashMap<u64, Value>,
    on_click: bool,
    pub(super) views: HashMap<u64, Option<String>>,
}
impl Controls {
    pub(super) fn clear_notices(&mut self) {
        self.notices.clear()
    }
}
impl Broker {
    pub(super) fn notification(&self, s: &mut State, a: &Value) -> Result<Value, String> {
        let list = &mut s.controls.notices;
        let id = a["id"].as_str().unwrap_or_default();
        let index = list.iter().position(|n| n.id == id);
        let update = match a["method"].as_str() {
            Some("getAll") => {
                return Ok(Value::Object(
                    list.iter().map(|n| (n.id.clone(), json!(true))).collect(),
                ))
            }
            Some("clear") => {
                if let Some(i) = index {
                    list.remove(i);
                    s.broadcast(
                        Role::Background,
                        json!({"type":"notice","event":"onClosed","args":[id,false]}),
                    );
                }
                return Ok(json!(index.is_some()));
            }
            Some("create") => false,
            Some("update") if index.is_none() => return Ok(json!(false)),
            Some("update") => true,
            _ => return Err("Unknown notification method".into()),
        };
        let opts = &a["options"];
        if opts["type"]
            .as_str()
            .is_some_and(|v| !matches!(v, "basic" | "progress" | "list"))
            || id.len() > 500
        {
            return Err("Expected a basic, list or progress notification and short ID".into());
        }
        let mut notice = if update {
            list[index.unwrap()].clone()
        } else {
            if index.is_none() && list.len() >= 32 {
                return Err("Too many active notifications".into());
            }
            Notice {
                extension: self.package.id.clone(),
                id: if id.is_empty() {
                    loop {
                        let candidate = next_id().to_string();
                        if !list.iter().any(|item| item.id == candidate) {
                            break candidate;
                        }
                    }
                } else {
                    id.into()
                },
                source: self.manifest["name"].as_str().unwrap_or_default().into(),
                title: String::new(),
                message: String::new(),
                buttons: vec![],
                progress: None,
                items: vec![],
                context: String::new(),
                kind: "basic".into(),
                serial: 0,
            }
        };
        if let Some(kind) = opts["type"].as_str() {
            notice.kind = kind.into()
        }
        if let Some(context) = opts["contextMessage"].as_str() {
            notice.context = context.chars().take(120).collect()
        }
        if notice.kind == "progress" {
            if let Some(progress) = opts.get("progress") {
                notice.progress = Some(
                    progress
                        .as_u64()
                        .filter(|v| *v <= 100)
                        .ok_or("Invalid progress")? as u8,
                );
            }
            notice.progress.get_or_insert(0);
        } else {
            notice.progress = None
        }
        if notice.kind == "list" {
            if let Some(items) = opts["items"].as_array() {
                notice.items = items
                    .iter()
                    .take(5)
                    .map(|item| {
                        let title = item["title"].as_str().ok_or("Expected item title")?;
                        let message = item["message"].as_str().ok_or("Expected item message")?;
                        Ok::<String, String>(
                            format!("{title} — {message}").chars().take(150).collect(),
                        )
                    })
                    .collect::<Result<_, _>>()?;
            }
            if notice.items.is_empty() {
                return Err("Missing notification items".into());
            }
        } else {
            notice.items.clear()
        }
        if let Some(title) = opts["title"].as_str() {
            notice.title = title.chars().take(120).collect()
        }
        if let Some(message) = opts["message"].as_str() {
            notice.message = message.chars().take(512).collect()
        }
        if notice.title.is_empty() || notice.message.is_empty() {
            return Err("Expected a title and message".into());
        }
        if let Some(buttons) = opts["buttons"].as_array() {
            notice.buttons = buttons
                .iter()
                .take(2)
                .map(|v| {
                    v["title"]
                        .as_str()
                        .unwrap_or_default()
                        .chars()
                        .take(30)
                        .collect()
                })
                .collect();
        }
        notice.serial = next_id();
        let result = if update {
            json!(true)
        } else {
            json!(notice.id)
        };
        if let Some(i) = index {
            list.remove(i);
        }
        list.push(notice);
        Ok(result)
    }
    pub fn latest(&self) -> Option<Notice> {
        self.state.lock().unwrap().controls.notices.last().cloned()
    }
    pub fn respond_notice(&self, n: &Notice, button: Option<usize>, dismiss: bool) {
        let mut s = self.state.lock().unwrap();
        let Some(i) = s
            .controls
            .notices
            .iter()
            .position(|item| item.serial == n.serial)
        else {
            return;
        };
        if !dismiss {
            s.gesture = Some(Instant::now());
            let (event, args) = if let Some(b) = button {
                ("onButtonClicked", json!([n.id, b]))
            } else {
                ("onClicked", json!([n.id]))
            };
            s.broadcast(
                Role::Background,
                json!({"type":"notice","event":event,"args":args}),
            );
        }
        s.controls.notices.remove(i);
        s.broadcast(
            Role::Background,
            json!({"type":"notice","event":"onClosed","args":[n.id,true]}),
        );
    }
    fn options(&self, s: &State, id: u64) -> Value {
        let mut opts = s
            .controls
            .options
            .get(&id)
            .or_else(|| s.controls.options.get(&0))
            .cloned()
            .unwrap_or_else(|| {
                let path = &self.manifest["side_panel"]["default_path"];
                json!({"enabled":path.is_string(),"path":path})
            });
        if id != 0 {
            opts["tabId"] = json!(id)
        }
        opts
    }
    pub(super) fn side(&self, s: &mut State, a: &Value) -> Result<Value, String> {
        let id = a["tabId"].as_u64().unwrap_or(0);
        let window = s.windows.resolve(&a["windowId"])?;
        if id != 0 && a.get("windowId").is_some() && s.windows.owner(id) != window {
            return Err("Tab belongs to another window".into());
        }
        let mut opts = self.options(s, id);
        match a["method"].as_str() {
            Some("getOptions") => return Ok(opts),
            Some("getPanelBehavior") => {
                return Ok(json!({"openPanelOnActionClick":s.controls.on_click}))
            }
            Some("setPanelBehavior") => {
                s.controls.on_click = a["openPanelOnActionClick"]
                    .as_bool()
                    .ok_or("Missing action behavior")?
            }
            Some("setOptions") => {
                if let Some(path) = a["path"].as_str() {
                    self.read_popup(path)?;
                    opts["path"] = json!(path);
                    if a["enabled"].is_null() {
                        opts["enabled"] = json!(true)
                    }
                }
                if let Some(enabled) = a["enabled"].as_bool() {
                    opts["enabled"] = json!(enabled)
                }
                if opts["enabled"] == true && !opts["path"].is_string() {
                    return Err("Missing side panel path".into());
                }
                s.controls.options.insert(id, opts);
                for tab in s.tabs.keys().copied().chain([s.active]) {
                    if (id == tab || id == 0) && self.options(s, tab)["enabled"] == false {
                        s.controls.views.insert(tab, None);
                    }
                }
            }
            Some("open") | Some("close") => {
                let tab = if id == 0 {
                    s.windows.active(window, s.active)
                } else {
                    id
                };
                if tab == 0 || (tab != s.active && !s.tabs.contains_key(&tab)) {
                    return Err("Unknown tab".into());
                }
                let path = if a["method"] == "open" {
                    if !s
                        .gesture
                        .take()
                        .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
                    {
                        return Err("Opening a panel requires a user action".into());
                    }
                    Some(self.panel_path(s, tab)?)
                } else {
                    None
                };
                s.controls.views.insert(tab, path);
            }
            _ => return Err("Unknown side panel method".into()),
        }
        Ok(Value::Null)
    }
    fn panel_path(&self, s: &State, id: u64) -> Result<String, String> {
        let options = self.options(s, id);
        let path = options["path"]
            .as_str()
            .filter(|_| options["enabled"] == true)
            .ok_or("Side panel disabled")?;
        self.read_popup(path)?;
        Ok(path.into())
    }
    pub fn enable_panel_action(&self) {
        self.state.lock().unwrap().controls.on_click = true;
    }
    pub fn action_panel(&self, id: u64) -> bool {
        let mut s = self.state.lock().unwrap();
        if !s.controls.on_click {
            return false;
        }
        let Ok(path) = self.panel_path(&s, id) else {
            return false;
        };
        s.controls.views.insert(id, Some(path));
        true
    }
    pub fn take_view(&self, id: u64) -> Option<Option<String>> {
        self.state.lock().unwrap().controls.views.remove(&id)
    }
    pub fn visibility(&self, id: u64, path: &str, open: bool) {
        let s = self.state.lock().unwrap();
        s.broadcast(Role::Background,json!({"type":"side","event":if open{"onOpened"}else{"onClosed"},"details":{"tabId":id,"windowId":s.windows.owner(id),"path":path}}))
    }
}

impl crate::Engine {
    pub fn extension_notice(&self) -> Option<Notice> {
        self.extensions
            .iter()
            .filter_map(|e| e.broker.latest())
            .max_by_key(|n| n.serial)
    }
    pub fn respond_notice(&self, n: &Notice, button: Option<usize>, dismiss: bool) {
        if let Some(ext) = self.extensions.iter().find(|e| e.id() == n.extension) {
            ext.broker.respond_notice(n, button, dismiss)
        }
    }
    pub fn next_side_panel(&self) -> Option<(usize, Option<String>)> {
        self.extensions
            .iter()
            .enumerate()
            .find_map(|(i, e)| e.broker.take_view(self.extension_tab).map(|path| (i, path)))
    }
    pub fn open_side_panel(&self, i: usize, path: &str) -> Option<Self> {
        let ext = self.extensions.get(i)?;
        let page = ext.broker.read_popup(path).ok()?;
        let result = self.extension_document(ext, &page, Role::Side(self.extension_tab));
        ext.broker.visibility(self.extension_tab, path, true);
        Some(result)
    }
    pub fn close_side_panel(&self, i: usize, path: &str) {
        if let Some(ext) = self.extensions.get(i) {
            ext.broker.visibility(self.extension_tab, path, false)
        }
    }
}
