//! Shell-owned window snapshots and extension-visible window state.
use super::*;

#[derive(Default)]
pub(super) struct Windows {
    entries: std::collections::BTreeMap<u64, Window>,
    last: u64,
    closing: HashMap<u64, u64>,
    assigned: HashMap<u64, u64>,
}
struct Window {
    info: Value,
    tabs: Vec<u64>,
    active: u64,
}
impl Windows {
    pub(super) fn current(&self) -> u64 {
        self.last.max(1)
    }
    pub(super) fn owner(&self, tab: u64) -> u64 {
        self.assigned.get(&tab).copied().unwrap_or(1)
    }
    pub(super) fn index(&self, tab: u64) -> Option<usize> {
        self.entries
            .get(&self.owner(tab))?
            .tabs
            .iter()
            .position(|t| *t == tab)
    }
    pub(super) fn active(&self, id: u64, fallback: u64) -> u64 {
        self.entries.get(&id).map_or(fallback, |w| w.active)
    }
    pub(super) fn resolve(&self, id: &Value) -> Result<u64, String> {
        let id = if id.is_null() || id == -2 {
            self.current()
        } else {
            id.as_u64().ok_or("Invalid window ID")?
        };
        if self.entries.contains_key(&id) || self.entries.is_empty() && id == 1 {
            Ok(id)
        } else {
            Err("Unknown window".into())
        }
    }
    pub(super) fn removed(&mut self, tab: u64) -> (u64, bool) {
        let owner = self.assigned.remove(&tab).unwrap_or(1);
        let closing = self.closing.remove(&tab).is_some();
        if let Some(w) = self.entries.get_mut(&owner) {
            w.tabs.retain(|t| *t != tab)
        }
        (owner, closing)
    }
}
pub(super) struct Presentation {
    pub pinned: bool,
    pub zoom: f32,
    pub title: String,
}
impl Broker {
    pub(in crate::extensions) fn groups(
        &self,
        window: u64,
        groups: &std::collections::BTreeMap<u64, Value>,
        members: &[(u64, Option<u64>)],
        moved: Option<u64>,
    ) {
        let mut s = self.state.lock().unwrap();
        let permitted = self.has("tabGroups");
        let removed = s
            .groups
            .iter()
            .filter(|(id, g)| g["windowId"] == window && !groups.contains_key(id))
            .map(|(&id, _)| id)
            .collect::<Vec<_>>();
        for id in removed {
            let group = s.groups.remove(&id);
            if permitted {
                s.broadcast(
                    Role::Background,
                    json!({"type":"group","event":"onRemoved","group":group}),
                )
            }
        }
        for (&id, group) in groups {
            let old = s.groups.insert(id, group.clone());
            if permitted && (old.as_ref() != Some(group) || moved == Some(id)) {
                let event = if moved == Some(id) {
                    "onMoved"
                } else if old.is_some() {
                    "onUpdated"
                } else {
                    "onCreated"
                };
                s.broadcast(
                    Role::Background,
                    json!({"type":"group","event":event,"group":group}),
                );
            }
        }
        for &(tab, group) in members {
            let old = if let Some(id) = group {
                s.membership.insert(tab, id)
            } else {
                s.membership.remove(&tab)
            };
            if group != old {
                let tab = self.tab(&s, tab);
                s.broadcast(
                    Role::Background,
                    json!({"type":"updated","changes":{"groupId":tab["groupId"]},"tab":tab}),
                );
            }
        }
    }
    pub(in crate::extensions) fn presentation(
        &self,
        id: u64,
        pinned: bool,
        zoom: f32,
        title: &str,
    ) {
        let mut s = self.state.lock().unwrap();
        let old = s.presentation.insert(
            id,
            Presentation {
                pinned,
                zoom,
                title: title.into(),
            },
        );
        let previous = old.as_ref().map_or(1., |p| p.zoom);
        if previous != zoom {
            s.broadcast(Role::Background,json!({"type":"zoom","details":{"tabId":id,"oldZoomFactor":previous,"newZoomFactor":zoom,"zoomSettings":{"mode":"automatic","scope":"per-tab","defaultZoomFactor":1}}}));
        }
        if old.as_ref().is_some_and(|p| p.pinned) != pinned {
            s.broadcast(
                Role::Background,
                json!({"type":"updated","tab":self.tab(&s,id),"changes":{"pinned":pinned}}),
            );
        }
    }

    pub(in crate::extensions) fn publish_window(
        &self,
        id: u64,
        info: Value,
        tabs: &[u64],
        active: u64,
        moved: Option<(u64, usize)>,
    ) {
        let mut s = self.state.lock().unwrap();
        let focused = info["focused"] == true;
        for &tab in tabs {
            s.windows.assigned.insert(tab, id);
        }
        let previous = s.windows.entries.insert(
            id,
            Window {
                info: info.clone(),
                tabs: tabs.to_vec(),
                active,
            },
        );
        let was_focused = previous.as_ref().is_some_and(|w| w.info["focused"] == true);
        if focused {
            s.windows.last = id;
            for (&other, w) in &mut s.windows.entries {
                if other != id {
                    w.info["focused"] = json!(false);
                }
            }
        }
        if id == s.windows.current() {
            s.active = active
        }
        if previous.is_none() {
            s.broadcast(
                Role::Background,
                json!({"type":"windowCreated","info":info}),
            );
        } else if previous.as_ref().is_some_and(|w| {
            ["width", "height", "left", "top", "state"]
                .iter()
                .any(|k| w.info[*k] != info[*k])
        }) {
            s.broadcast(
                Role::Background,
                json!({"type":"boundsChanged","info":info}),
            );
        }
        // The UI has allocated the tab. Its worker may still be starting.
        for &tab in tabs {
            if let std::collections::hash_map::Entry::Vacant(entry) = s.tabs.entry(tab) {
                entry.insert(Tab::default());
                s.broadcast(
                    Role::Background,
                    json!({"type":"created","tab":self.tab(&s,tab)}),
                );
            }
        }
        if focused != was_focused {
            s.broadcast(
                Role::Background,
                json!({"type":"windowFocus","id":if focused {json!(id)}else{json!(-1)}}),
            );
        }
        if active != 0 && previous.as_ref().is_none_or(|w| w.active != active) {
            s.broadcast(
                Role::Background,
                json!({"type":"activated","tabId":active,"windowId":id}),
            );
        }
        if let Some((tab, from)) = moved {
            if let Some(to) = tabs.iter().position(|t| *t == tab) {
                s.broadcast(Role::Background,json!({"type":"moved","tabId":tab,"details":{"windowId":id,"fromIndex":from,"toIndex":to}}));
            }
        }
    }
    pub(in crate::extensions) fn transferred(&self, tab: u64, old: u64, index: usize) {
        let s = self.state.lock().unwrap();
        s.broadcast(Role::Background,json!({"type":"detached","tabId":tab,"details":{"oldWindowId":old,"oldPosition":index}}));
        s.broadcast(Role::Background,json!({"type":"attached","tabId":tab,"details":{"newWindowId":s.windows.owner(tab),"newPosition":s.windows.index(tab)}}));
    }
    pub(in crate::extensions) fn window_closed(&self, id: u64) {
        let mut s = self.state.lock().unwrap();
        let Some(window) = s.windows.entries.remove(&id) else {
            return;
        };
        for tab in window.tabs {
            s.windows.closing.insert(tab, id);
        }
        if s.windows.current() == id {
            s.windows.last = s.windows.entries.keys().next().copied().unwrap_or(1);
            s.active = s.windows.active(s.windows.current(), 0);
        }
        s.broadcast(Role::Background, json!({"type":"windowRemoved","id":id}));
    }
    pub(super) fn window_read(&self, s: &State, args: &Value) -> Result<Value, String> {
        let all = args["all"] == true;
        let ids = if !all {
            vec![s.windows.resolve(&args["id"])?]
        } else if s.windows.entries.is_empty() {
            vec![1]
        } else {
            s.windows.entries.keys().copied().collect()
        };
        let mut result = Vec::new();
        for id in ids {
            let mut value=s.windows.entries.get(&id).map(|w|w.info.clone()).unwrap_or_else(||json!({"id":1,"type":"normal","focused":true,"incognito":false,"state":"normal"}));
            if args["windowTypes"]
                .as_array()
                .is_some_and(|types| !types.contains(&value["type"]))
            {
                continue;
            }
            if args["populate"] == true {
                let mut tabs = s
                    .tabs
                    .keys()
                    .filter(|&&t| s.windows.owner(t) == id)
                    .map(|&t| self.tab(s, t))
                    .collect::<Vec<_>>();
                tabs.sort_by_key(|t| t["index"].as_u64());
                value["tabs"] = Value::Array(tabs);
            }
            result.push(value)
        }
        if all {
            Ok(Value::Array(result))
        } else {
            result.pop().ok_or("Unknown window".into())
        }
    }
}

pub(super) fn operation(op: &str, args: &Value) -> Result<TabOperation, String> {
    let mut info = args.clone();
    if args["incognito"] == true
        || args.get("tabId").is_some_and(|tab| {
            op != "windowCreate" || tab.as_u64().is_none() || args.get("url").is_some()
        })
        || args
            .get("type")
            .is_some_and(|t| t != "normal" && t != "popup")
    {
        return Err("Unsupported window options".into());
    }
    for key in ["width", "height"] {
        if args
            .get(key)
            .is_some_and(|v| v.as_u64().is_none_or(|n| !(1..=16384).contains(&n)))
        {
            return Err("Invalid window size".into());
        }
    }
    for key in ["left", "top"] {
        if args
            .get(key)
            .is_some_and(|v| v.as_i64().is_none_or(|n| i32::try_from(n).is_err()))
        {
            return Err("Invalid window position".into());
        }
    }
    if args.get("state").is_some_and(|v| {
        !matches!(
            v.as_str(),
            Some("normal" | "maximized" | "fullscreen" | "minimized")
        )
    }) {
        return Err("Invalid window state".into());
    }
    if op == "windowCreate" {
        let urls = match &args["url"] {
            Value::Null => vec!["about:blank".to_owned()],
            Value::Array(a) if (1..=32).contains(&a.len()) => {
                a.iter().map(tab_url).collect::<Result<Vec<_>, _>>()?
            }
            v => vec![tab_url(v)?],
        };
        info["urls"] = json!(urls);
    }
    Ok(TabOperation::Window {
        method: op.into(),
        details: info,
    })
}
