//! Ordered bookmark tree shared by extensions using the same browser profile.
use super::*;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Clone, Serialize, Deserialize)]
struct Tree {
    next: u64,
    nodes: Vec<Value>,
}
impl Default for Tree {
    fn default() -> Self {
        Self {
            next: 3,
            nodes: vec![
                json!({"id":"0","title":""}),
                json!({"id":"1","parentId":"0","title":"Bookmarks bar","index":0}),
                json!({"id":"2","parentId":"0","title":"Other bookmarks","index":1}),
            ],
        }
    }
}
#[derive(Default)]
pub(super) struct Library {
    tree: Tree,
    listeners: Vec<Weak<Queue>>,
}
type Shared = Arc<Mutex<Library>>;
pub(super) fn open(profile: Option<&Path>) -> Result<Shared, String> {
    static LIBRARIES: OnceLock<Mutex<HashMap<PathBuf, Weak<Mutex<Library>>>>> = OnceLock::new();
    let Some(profile) = profile else {
        return Ok(Shared::default());
    };
    let mut all = LIBRARIES.get_or_init(Default::default).lock().unwrap();
    if let Some(lib) = all.get(profile).and_then(Weak::upgrade) {
        return Ok(lib);
    }
    let tree = match fs::read(profile.join("bookmarks.json")) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|e| format!("Invalid bookmark file: {e}"))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Tree::default(),
        Err(e) => return Err(e.to_string()),
    };
    let lib = Arc::new(Mutex::new(Library {
        tree,
        listeners: vec![],
    }));
    all.insert(profile.to_owned(), Arc::downgrade(&lib));
    Ok(lib)
}
impl Library {
    pub fn listen(&mut self, q: &Arc<Queue>) {
        self.listeners.retain(|w| w.strong_count() > 0);
        self.listeners.push(Arc::downgrade(q));
    }
    pub fn call(&mut self, profile: Option<&Path>, op: &str, a: &Value) -> Result<Value, String> {
        let mut next = self.tree.clone();
        let (result, event) = next.apply(op, a)?;
        if let Some(event) = event {
            if let Some(dir) = profile {
                fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                let temp = dir.join(format!("bookmarks.{}.tmp", std::process::id()));
                let bytes = serde_json::to_vec(&next).map_err(|e| e.to_string())?;
                if bytes.len() > 16 * 1024 * 1024 {
                    return Err("Bookmark quota exceeded".into());
                }
                fs::write(&temp, bytes)
                    .and_then(|_| fs::rename(temp, dir.join("bookmarks.json")))
                    .map_err(|e| e.to_string())?;
            }
            self.tree = next;
            for queue in self.listeners.iter().filter_map(Weak::upgrade) {
                let _ = queue.push(event.clone());
            }
        }
        Ok(result)
    }
}

impl Tree {
    fn node(&self, id: &str) -> Result<&Value, String> {
        self.nodes
            .iter()
            .find(|v| v["id"] == id)
            .ok_or("Unknown bookmark".into())
    }
    fn children(&self, id: &str) -> Vec<Value> {
        let mut list: Vec<_> = self
            .nodes
            .iter()
            .filter(|n| n["parentId"] == id)
            .cloned()
            .collect();
        list.sort_by_key(|n| n["index"].as_u64());
        list
    }
    fn subtree(&self, id: &str, depth: usize) -> Result<Value, String> {
        if depth > 64 {
            return Err("Bookmark nesting limit".into());
        }
        let mut node = self.node(id)?.clone();
        if node["url"].is_null() {
            let children = self
                .children(id)
                .iter()
                .map(|c| self.subtree(c["id"].as_str().ok_or("Invalid ID")?, depth + 1))
                .collect::<Result<Vec<_>, _>>()?;
            node["children"] = Value::Array(children);
        }
        Ok(node)
    }
    fn shift(&mut self, parent: &Value, index: u64, insert: bool) {
        for sibling in self.nodes.iter_mut().filter(|n| n["parentId"] == *parent) {
            if let Some(i) = sibling["index"].as_u64() {
                if insert && i >= index {
                    sibling["index"] = json!(i + 1)
                }
                if !insert && i > index {
                    sibling["index"] = json!(i - 1)
                }
            }
        }
    }
    fn apply(&mut self, op: &str, a: &Value) -> Result<(Value, Option<Value>), String> {
        let id = a["id"].as_str().unwrap_or_default();
        let mut details = a["details"].clone();
        let read = |v| Ok((v, None));
        match op {
            "getTree" => return read(json!([self.subtree("0", 0)?])),
            "getSubTree" => return read(json!([self.subtree(id, 0)?])),
            "getChildren" => {
                self.node(id)?;
                return read(Value::Array(self.children(id)));
            }
            "get" => {
                let ids = a["id"]
                    .as_array()
                    .map_or_else(|| vec![&a["id"]], |v| v.iter().collect());
                return read(Value::Array(
                    ids.into_iter()
                        .map(|v| self.node(v.as_str().unwrap_or_default()).cloned())
                        .collect::<Result<_, _>>()?,
                ));
            }
            "getRecent" => {
                let count = details
                    .as_u64()
                    .filter(|n| *n > 0)
                    .ok_or("Invalid bookmark count")?;
                let mut nodes: Vec<_> =
                    self.nodes.iter().filter(|v| v["url"].is_string()).collect();
                nodes.sort_by_key(|v| {
                    std::cmp::Reverse(v["id"].as_str().and_then(|s| s.parse::<u64>().ok()))
                });
                nodes.truncate(count as usize);
                return read(json!(nodes));
            }
            "search" => {
                let q = details
                    .as_str()
                    .or(details["query"].as_str())
                    .unwrap_or_default()
                    .to_lowercase();
                let hits = self
                    .nodes
                    .iter()
                    .filter(|n| {
                        n["parentId"].is_string()
                            && ["title", "url"]
                                .iter()
                                .all(|k| details[*k].is_null() || details[*k] == n[*k])
                            && ["title", "url"].iter().any(|k| {
                                n[*k]
                                    .as_str()
                                    .unwrap_or_default()
                                    .to_lowercase()
                                    .contains(&q)
                            })
                    })
                    .collect::<Vec<_>>();
                return read(json!(hits));
            }
            "create" | "move" | "update" | "remove" | "removeTree" => {}
            _ => return Err("Unknown bookmark method".into()),
        }
        if let Some(url) = details.get("url") {
            details["url"] = json!(tab_url(url)?)
        }
        if details.get("title").is_some_and(|v| !v.is_string()) {
            return Err("Invalid title".into());
        }
        let create = op == "create";
        let mut node = if create {
            let n = json!({"id":self.next.to_string(),"title":details["title"].as_str().unwrap_or_default(),"dateAdded":now_ms()});
            self.next += 1;
            n
        } else {
            if matches!(id, "0" | "1" | "2") {
                return Err("Protected bookmark root".into());
            }
            self.node(id)?.clone()
        };
        let key = node["id"].clone();
        let old_parent = node["parentId"].clone();
        let old_index = node["index"].clone();
        if op == "update" {
            if details.get("url").is_some() && node["url"].is_null() {
                return Err("Cannot turn folder into URL".into());
            }
            for k in ["title", "url"] {
                if let Some(v) = details.get(k) {
                    node[k] = v.clone()
                }
            }
            self.nodes
                .iter_mut()
                .find(|n| n["id"] == key)
                .unwrap()
                .clone_from(&node);
            return Ok((
                node,
                Some(json!({"type":"bookmarks","event":"onChanged","args":[key,details]})),
            ));
        }
        if !create {
            self.nodes.retain(|n| n["id"] != key);
            self.shift(
                &old_parent,
                old_index.as_u64().ok_or("Invalid bookmark index")?,
                false,
            );
        }
        if matches!(op, "remove" | "removeTree") {
            let mut removed = BTreeSet::from([id.to_owned()]);
            loop {
                let before = removed.len();
                for n in &self.nodes {
                    if n["parentId"].as_str().is_some_and(|p| removed.contains(p)) {
                        removed.insert(n["id"].as_str().ok_or("Invalid ID")?.to_owned());
                    }
                }
                if before == removed.len() {
                    break;
                }
            }
            if op == "remove" && removed.len() > 1 {
                return Err("Folder is not empty".into());
            }
            self.nodes
                .retain(|n| !n["id"].as_str().is_some_and(|s| removed.contains(s)));
            return Ok((
                Value::Null,
                Some(
                    json!({"type":"bookmarks","event":"onRemoved","args":[key,{"parentId":old_parent,"index":old_index,"node":node}]}),
                ),
            ));
        }
        let parent = details["parentId"]
            .as_str()
            .or(old_parent.as_str())
            .unwrap_or("2");
        if parent == "0" || self.node(parent)?["url"].is_string() {
            return Err("Invalid bookmark parent".into());
        }
        let mut ancestor = parent;
        for _ in 0..64 {
            if ancestor == "0" {
                break;
            }
            ancestor = self.node(ancestor)?["parentId"]
                .as_str()
                .ok_or("Invalid bookmark parent")?;
        }
        if ancestor != "0" {
            return Err("Bookmark nesting limit".into());
        }
        let count = self.children(parent).len() as u64;
        let index = details["index"].as_u64().unwrap_or(count);
        if index > count {
            return Err("Invalid bookmark index".into());
        }
        if create && details.get("url").is_some() {
            node["url"] = details["url"].clone()
        }
        node["index"] = json!(index);
        node["parentId"] = json!(parent);
        self.shift(&node["parentId"], index, true);
        self.nodes.push(node.clone());
        let event = if create {
            json!({"type":"bookmarks","event":"onCreated","args":[key,node]})
        } else {
            json!({"type":"bookmarks","event":"onMoved","args":[key,{"parentId":parent,"index":index,"oldIndex":old_index,"oldParentId":old_parent}]})
        };
        Ok((node, Some(event)))
    }
}
