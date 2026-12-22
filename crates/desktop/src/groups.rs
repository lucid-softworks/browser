//! Keep grouped tabs contiguous and preserve the active worker across reordering.
use super::*;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};

fn hue(name: &str) -> Option<f32> {
    Some(match name {
        "grey" => 0.,
        "blue" => 254.,
        "red" => 25.,
        "yellow" => 95.,
        "green" => 145.,
        "pink" => 350.,
        "purple" => 300.,
        "cyan" => 200.,
        "orange" => 60.,
        _ => return None,
    })
}
impl Browser {
    pub(super) fn group_button(&self, id: u64, dark: bool) -> El {
        let group = &self.groups[&id];
        let title = group["title"].as_str().unwrap_or_default();
        let name = group["color"].as_str().unwrap_or("grey");
        let label = format!(
            "{} {}",
            if group["collapsed"] == true {
                "▸"
            } else {
                "▾"
            },
            if title.is_empty() { name } else { title }
        );
        button(format!("group-{id}"), &label, true, dark, move |s, _| {
            if let Some(group) = s.groups.get_mut(&id) {
                group["collapsed"] = json!(group["collapsed"] != true);
                s.sync_groups(None);
            }
        })
        .fill(rune::oklch(
            if dark { 0.35 } else { 0.87 },
            if name == "grey" { 0. } else { 0.095 },
            hue(name).unwrap_or_default(),
        ))
    }
    pub(super) fn sync_groups(&mut self, moved: Option<u64>) {
        self.groups
            .retain(|&id, _| self.tabs.iter().any(|t| t.group == Some(id)));
        let members = self
            .tabs
            .iter()
            .map(|t| (t.id, t.group))
            .collect::<Vec<_>>();
        for extension in self.extensions() {
            extension.publish_groups(self.window.id, &self.groups, &members, moved);
        }
    }
    pub(super) fn group_request(&mut self, request: engine::TabRequest) {
        let engine::TabOperation::Group { method, details } = &request.operation else {
            unreachable!()
        };
        match self.edit_groups(method, details) {
            Ok(value) => request.respond(value),
            Err(e) => request.complete(Err(e.into())),
        }
    }
    fn edit_groups(&mut self, method: &str, a: &Value) -> Result<Value, &'static str> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let window = self.window.id;
        let active = self.tabs[self.active].id;
        let mut moved = None;
        let value = if method == "groupUpdate" || method == "groupMove" {
            let id = a["id"].as_u64().ok_or("Invalid group ID")?;
            let group = self.groups.get_mut(&id).ok_or("Unknown group")?;
            if method == "groupUpdate" {
                if a.get("color")
                    .is_some_and(|v| v.as_str().and_then(hue).is_none())
                    || a.get("collapsed").is_some_and(|v| !v.is_boolean())
                    || a.get("title")
                        .is_some_and(|v| v.as_str().is_none_or(|s| s.len() > 1024))
                {
                    return Err("Invalid group properties");
                }
                for key in ["color", "title", "collapsed"] {
                    if let Some(v) = a.get(key) {
                        group[key] = v.clone()
                    }
                }
            } else {
                if a.get("windowId").is_some_and(|w| w != window && w != -2) {
                    return Err("Cannot move a group between windows");
                }
                let index = a["index"]
                    .as_i64()
                    .filter(|i| *i >= -1)
                    .ok_or("Invalid index")?;
                let from = self
                    .tabs
                    .iter()
                    .position(|t| t.group == Some(id))
                    .ok_or("Empty group")?;
                let count = self.tabs.iter().filter(|t| t.group == Some(id)).count();
                let to = usize::try_from(index)
                    .unwrap_or(usize::MAX)
                    .min(self.tabs.len() - count);
                let rest = self
                    .tabs
                    .iter()
                    .filter(|t| t.group != Some(id))
                    .collect::<Vec<_>>();
                if to < rest.len()
                    && (rest[to].pinned
                        || to > 0
                            && rest[to].group.is_some()
                            && rest[to - 1].group == rest[to].group)
                {
                    return Err("Cannot split another group or pinned tabs");
                }
                let tabs = self.tabs.drain(from..from + count).collect::<Vec<_>>();
                self.tabs.splice(to..to, tabs);
                moved = Some(id);
            }
            group.clone()
        } else {
            let ids = a["tabIds"]
                .as_array()
                .ok_or("Missing tab IDs")?
                .iter()
                .map(|v| v.as_u64().ok_or("Invalid tab ID"))
                .collect::<Result<BTreeSet<_>, _>>()?;
            if ids.is_empty()
                || ids
                    .iter()
                    .any(|id| !self.tabs.iter().any(|t| t.id == *id && !t.pinned))
            {
                return Err("Expected unpinned tabs in one window");
            }
            let group = if method == "tabUngroup" {
                None
            } else if let Some(id) = a.get("groupId") {
                if a.get("createProperties").is_some() {
                    return Err("Conflicting group options");
                }
                Some(
                    id.as_u64()
                        .filter(|id| self.groups.contains_key(id))
                        .ok_or("Unknown group")?,
                )
            } else {
                if a["createProperties"]
                    .get("windowId")
                    .is_some_and(|v| v != window && v != -2)
                {
                    return Err("Tabs must be in the target window");
                }
                let id = NEXT.fetch_add(1, Ordering::Relaxed);
                self.groups.insert(id,json!({"id":id,"windowId":window,"title":"","color":"grey","collapsed":false,"shared":false}));
                Some(id)
            };
            for tab in &mut self.tabs {
                if ids.contains(&tab.id) {
                    tab.group = group
                }
            }
            // Stable sorting by first occurrence moves later members beside the first.
            let mut order = std::collections::HashMap::new();
            for (i, t) in self.tabs.iter().enumerate() {
                if let Some(g) = t.group {
                    order.entry(g).or_insert(i);
                }
            }
            let positions = self
                .tabs
                .iter()
                .enumerate()
                .map(|(i, t)| (t.id, t.group.map_or(i, |g| order[&g])))
                .collect::<std::collections::HashMap<_, _>>();
            self.tabs.sort_by_key(|t| positions[&t.id]);
            json!(group)
        };
        self.active = self.tabs.iter().position(|t| t.id == active).unwrap();
        self.publish_window(None);
        self.sync_groups(moved);
        Ok(value)
    }
}
