//! Profile-owned reading list. Commit changes before notifying other clients.
use super::*;
use std::sync::OnceLock;

#[derive(Default)]
pub(super) struct List {
    file: Option<PathBuf>,
    entries: Vec<Value>,
    listeners: Vec<Weak<Queue>>,
}
impl List {
    pub fn open(profile: Option<&Path>) -> Result<Arc<Mutex<Self>>, String> {
        static PROFILES: OnceLock<Mutex<HashMap<PathBuf, Weak<Mutex<List>>>>> = OnceLock::new();
        let Some(profile) = profile else {
            return Ok(Arc::default());
        };
        let mut profiles = PROFILES.get_or_init(Default::default).lock().unwrap();
        if let Some(list) = profiles.get(profile).and_then(Weak::upgrade) {
            return Ok(list);
        }
        let file = profile.join("reading-list.json");
        let entries = match fs::read(&file) {
            Ok(data) => serde_json::from_slice(&data).map_err(|e| e.to_string())?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
            Err(e) => return Err(e.to_string()),
        };
        let list = Arc::new(Mutex::new(Self {
            entries,
            file: Some(file),
            listeners: vec![],
        }));
        profiles.insert(profile.into(), Arc::downgrade(&list));
        Ok(list)
    }
    pub fn listen(&mut self, q: &Arc<Queue>) {
        self.listeners.retain(|w| w.strong_count() > 0);
        self.listeners.push(Arc::downgrade(q));
    }
    pub fn call(&mut self, method: &str, a: &Value) -> Result<Value, String> {
        let details = a.as_object().ok_or("Expected reading-list details")?;
        let url = details.get("url").map(tab_url).transpose()?;
        let title = details
            .get("title")
            .map(|v| {
                v.as_str()
                    .filter(|s| s.len() <= 8192)
                    .ok_or("Invalid title")
            })
            .transpose()?;
        let read = details
            .get("hasBeenRead")
            .map(|v| v.as_bool().ok_or("Invalid read status"))
            .transpose()?;
        if method == "query" {
            return Ok(Value::Array(
                self.entries
                    .iter()
                    .filter(|e| {
                        url.as_ref().is_none_or(|u| e["url"] == *u)
                            && title.is_none_or(|t| e["title"] == t)
                            && read.is_none_or(|r| e["hasBeenRead"] == r)
                    })
                    .cloned()
                    .collect(),
            ));
        }
        let url = url.ok_or("Missing reading-list URL")?;
        if url.len() > 8192 {
            return Err("Reading-list URL too long".into());
        }
        let mut next = self.entries.clone();
        let pos = next.iter().position(|entry| entry["url"] == url);
        let now = now_ms() as u64;
        let (event, entry) = match method {
            "addEntry" => {
                if pos.is_some() {
                    return Err("URL is already in reading list".into());
                }
                let item = json!({"url":url,"title":title.ok_or("Missing title")?,"hasBeenRead":read.ok_or("Missing read status")?,"creationTime":now,"lastUpdateTime":now});
                next.push(item.clone());
                ("onEntryAdded", item)
            }
            "updateEntry" => {
                let entry = &mut next[pos.ok_or("Reading-list entry not found")?];
                if let Some(t) = title {
                    entry["title"] = json!(t);
                }
                if let Some(r) = read {
                    entry["hasBeenRead"] = json!(r);
                }
                entry["lastUpdateTime"] = json!(now);
                ("onEntryUpdated", entry.clone())
            }
            "removeEntry" => (
                "onEntryRemoved",
                next.remove(pos.ok_or("Reading-list entry not found")?),
            ),
            _ => return Err("Unknown reading-list method".into()),
        };
        let data = serde_json::to_vec(&next).map_err(|e| e.to_string())?;
        if data.len() > 2 * 1024 * 1024 {
            return Err("Reading-list quota exceeded".into());
        }
        if let Some(file) = &self.file {
            fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
            let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
            fs::write(&tmp, data)
                .and_then(|_| fs::rename(&tmp, file))
                .map_err(|e| e.to_string())?;
        }
        self.entries = next;
        for q in self.listeners.iter().filter_map(Weak::upgrade) {
            let _ = q.push(json!({"type":"readingList","event":event,"item":entry}));
        }
        Ok(Value::Null)
    }
}
