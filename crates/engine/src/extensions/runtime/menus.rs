use super::*;

type Items = Vec<Value>;

fn ancestors<'a>(items: &'a [Value], item: &Value) -> Result<Vec<&'a Value>, String> {
    let mut path = vec![];
    let mut parent = &item["parentId"];
    while !parent.is_null() {
        if parent == &item["id"] || path.len() >= items.len() {
            return Err("Menu cycle".into());
        }
        let entry = items
            .iter()
            .find(|i| i["id"] == *parent)
            .ok_or("Missing menu parent")?;
        if entry["type"] == "separator" {
            return Err("Invalid menu parent".into());
        }
        path.push(entry);
        parent = &entry["parentId"];
    }
    path.reverse();
    Ok(path)
}

fn check(items: &mut [Value], index: usize, checked: bool) {
    items[index]["checked"] = json!(checked);
    if !checked || items[index]["type"] != "radio" {
        return;
    }
    let parent = items[index]["parentId"].clone();
    for direction in [-1isize, 1] {
        let mut cursor = index;
        while let Some(next) = cursor
            .checked_add_signed(direction)
            .filter(|&n| n < items.len())
        {
            cursor = next;
            let item = &mut items[cursor];
            if item["parentId"] != parent {
                continue;
            }
            if item["type"] != "radio" {
                break;
            }
            item["checked"] = json!(false);
        }
    }
}

fn matches(patterns: &Value, address: &str) -> bool {
    let Some(list) = patterns.as_array() else {
        return true;
    };
    wurl::Url::parse(address).is_ok_and(|url| {
        list.iter().filter_map(Value::as_str).any(|pattern| {
            Pattern::parse(pattern).is_ok_and(|p| {
                p.matches(
                    url.scheme(),
                    &url.hostname(),
                    &(url.path_str() + &url.query_str()),
                )
            })
        })
    })
}

pub(super) fn edit(items: &mut Items, args: &Value) -> Result<Value, String> {
    let op = args["method"].as_str().unwrap_or_default();
    let details = &args["details"];
    let id = args["id"].clone();
    let pos = items.iter().position(|i| i["id"] == id);
    if op == "removeAll" {
        items.clear();
        return Ok(Value::Null);
    }
    if !id.is_string() && !id.is_u64() {
        return Err("Invalid menu ID".into());
    }
    let mut item = match op {
        "create" if pos.is_none() && items.len() < 64 => json!({"id":id}),
        "update" => items[pos.ok_or("Unknown menu item")?].clone(),
        "remove" => {
            pos.ok_or("Unknown menu item")?;
            let mut removed = vec![id];
            loop {
                let before = items.len();
                items.retain(|i| {
                    if removed.contains(&i["id"]) || removed.contains(&i["parentId"]) {
                        removed.push(i["id"].clone());
                        false
                    } else {
                        true
                    }
                });
                if before == items.len() {
                    break;
                }
            }
            return Ok(Value::Null);
        }
        _ => return Err("Invalid or duplicate menu item".into()),
    };
    for (k, v) in details.as_object().ok_or("Missing menu item")? {
        if k != "id" {
            item[k] = v.clone()
        }
    }
    ancestors(items, &item)?;
    let kind = item["type"].as_str().unwrap_or("normal");
    if !matches!(kind, "normal" | "radio" | "checkbox" | "separator")
        || (kind != "separator"
            && item["title"]
                .as_str()
                .is_none_or(|t| t.is_empty() || t.len() > 512))
        || (kind == "separator" && items.iter().any(|i| i["parentId"] == id))
    {
        return Err("Invalid context menu item".into());
    }
    for key in ["documentUrlPatterns", "targetUrlPatterns"] {
        if let Some(patterns) = item.get(key) {
            for pattern in patterns.as_array().ok_or("Invalid patterns")? {
                Pattern::parse(pattern.as_str().ok_or("Invalid pattern")?)?;
            }
        }
    }
    let checked = item["checked"] == true;
    let index = if let Some(n) = pos {
        items[n] = item;
        n
    } else {
        items.push(item);
        items.len() - 1
    };
    if checked {
        check(items, index, true)
    }
    Ok(id)
}
pub struct MenuItem {
    pub label: String,
    pub(super) broker: Weak<Broker>,
    pub(super) tab: u64,
    pub(super) info: Value,
}
impl MenuItem {
    pub fn invoke(&self) {
        let Some(broker) = self.broker.upgrade() else {
            return;
        };
        let mut s = broker.state.lock().unwrap();
        let Some(index) = s
            .menus
            .iter()
            .position(|i| i["id"] == self.info["menuItemId"])
        else {
            return;
        };
        let item = &s.menus[index];
        if item["type"] == "separator"
            || ancestors(&s.menus, item)
                .unwrap_or_default()
                .into_iter()
                .chain([item])
                .any(|i| i["enabled"] == false || i["visible"] == false)
        {
            return;
        }
        let mut info = self.info.clone();
        if s.tabs
            .get(&self.tab)
            .is_none_or(|tab| tab.url != info["pageUrl"])
        {
            return;
        }
        if item["type"] == "checkbox" || item["type"] == "radio" {
            let was = item["checked"] == true;
            let now = item["type"] == "radio" || !was;
            info["checked"] = json!(now);
            info["wasChecked"] = json!(was);
            check(&mut s.menus, index, now);
        }
        let Some(tab) = s.tabs.get_mut(&self.tab) else {
            return;
        };

        tab.granted = broker.has("activeTab");
        s.gesture = Some(Instant::now());
        let tab = broker.tab(&s, self.tab);
        s.broadcast(
            Role::Background,
            json!({"type":"menu","info":info,"tab":tab}),
        );
    }
}
impl Broker {
    pub fn menu_items(
        self: &Arc<Self>,
        id: u64,
        link: Option<&str>,
        selection: &str,
    ) -> Vec<MenuItem> {
        let s = self.state.lock().unwrap();
        let Some(tab) = s.tabs.get(&id).filter(|t| !t.url.is_empty()) else {
            return vec![];
        };
        s.menus
            .iter()
            .filter_map(|item| {
                let parents = ancestors(&s.menus, item).ok()?;
                if parents.iter().any(|p| {
                    p["visible"] == false
                        || p["enabled"] == false
                        || !matches(&p["documentUrlPatterns"], &tab.url)
                }) || s.menus.iter().any(|i| i["parentId"] == item["id"])
                    || item["visible"] == false
                    || item["enabled"] == false
                    || !matches(&item["documentUrlPatterns"], &tab.url)
                    || !matches(&item["targetUrlPatterns"], link.unwrap_or_default())
                {
                    return None;
                }
                let page = link.is_none() && selection.is_empty();
                if !item["contexts"].as_array().map_or(page, |list| {
                    list.iter().any(|c| {
                        c == "all"
                            || c == "page" && page
                            || c == "link" && link.is_some()
                            || c == "selection" && !selection.is_empty()
                    })
                }) {
                    return None;
                }
                let mut info = json!({"menuItemId":item["id"],"pageUrl":tab.url,"frameId":0});
                if let Some(url) = link {
                    info["linkUrl"] = json!(url)
                }
                if !selection.is_empty() {
                    info["selectionText"] = json!(selection)
                }
                if let Some(parent) = item.get("parentId") {
                    info["parentMenuItemId"] = parent.clone()
                }
                let mut label = String::new();
                for p in parents {
                    label.push_str(p["title"].as_str()?);
                    label.push_str(" › ");
                }
                label.push_str(match (item["type"].as_str(), item["checked"] == true) {
                    (Some("checkbox"), true) => "☑ ",
                    (Some("checkbox"), false) => "☐ ",
                    (Some("radio"), true) => "● ",
                    (Some("radio"), false) => "○ ",
                    (Some("separator"), _) => "────────",
                    _ => "",
                });
                if item["type"] != "separator" {
                    label.push_str(item["title"].as_str().unwrap_or_default());
                }
                let label = label.replace("%s", selection).chars().take(96).collect();
                Some(MenuItem {
                    label,
                    info,
                    broker: Arc::downgrade(self),
                    tab: id,
                })
            })
            .collect()
    }
    pub fn tools_page(&self) -> Option<&str> {
        self.manifest["devtools_page"].as_str()
    }
    pub fn panels(&self, tab: u64) -> Vec<(String, String)> {
        self.state
            .lock()
            .unwrap()
            .clients
            .values()
            .find(|c| c.role == Role::Devtools(tab))
            .map(|c| c.panels.clone())
            .unwrap_or_default()
    }
    pub fn panel_visibility(&self, tab: u64, index: usize, visible: bool) {
        self.state.lock().unwrap().broadcast(
            Role::Devtools(tab),
            json!({"type":"panel","index":index,"visible":visible}),
        );
    }
}
