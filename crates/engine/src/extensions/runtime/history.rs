//! Profile-local HTTP(S) history for extensions that explicitly request it.
use super::*;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Serialize, Deserialize, Clone)]
struct Visit {
    id: u64,
    page: u64,
    url: String,
    title: String,
    time: f64,
    transition: String,
}
#[derive(Default)]
pub(in crate::extensions) struct History {
    file: Option<PathBuf>,
    visits: Vec<Visit>,
    listeners: Vec<Weak<Queue>>,
}
type Shared = Arc<Mutex<History>>;
fn range(a: &Value, default: f64) -> Result<std::ops::Range<f64>, String> {
    let start = a["startTime"].as_f64().unwrap_or(default);
    let end = a["endTime"].as_f64().unwrap_or(f64::INFINITY);
    if start > end {
        return Err("Invalid history range".into());
    }
    Ok(start..end)
}
impl History {
    pub fn open(profile: Option<&Path>) -> Result<Shared, String> {
        static ALL: OnceLock<Mutex<HashMap<PathBuf, Weak<Mutex<History>>>>> = OnceLock::new();
        let Some(dir) = profile else {
            return Ok(Shared::default());
        };
        let mut all = ALL.get_or_init(Default::default).lock().unwrap();
        if let Some(history) = all.get(dir).and_then(Weak::upgrade) {
            return Ok(history);
        }
        let file = dir.join("history.json");
        let visits = match fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
            Err(e) => return Err(e.to_string()),
        };
        let history = Arc::new(Mutex::new(Self {
            file: Some(file),
            visits,
            listeners: vec![],
        }));
        all.insert(dir.into(), Arc::downgrade(&history));
        Ok(history)
    }
    pub(super) fn listen(&mut self, queue: &Arc<Queue>) {
        self.listeners.retain(|q| q.strong_count() > 0);
        self.listeners.push(Arc::downgrade(queue));
    }
    fn emit(&self, event: &str, item: Value) {
        let data = json!({"type":"history","event":event,"item":item});
        for queue in self.listeners.iter().filter_map(Weak::upgrade) {
            let _ = queue.push(data.clone());
        }
    }
    fn save(&self, visits: &[Visit]) -> Result<(), String> {
        if let Some(file) = &self.file {
            fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
            let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
            let bytes = serde_json::to_vec(visits).map_err(|e| e.to_string())?;
            fs::write(&tmp, bytes)
                .and_then(|_| fs::rename(tmp, file))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    fn item(&self, v: &Visit) -> Value {
        let count = self.visits.iter().filter(|i| i.page == v.page).count();
        json!({"id":v.page.to_string(),"url":v.url,"title":v.title,"lastVisitTime":v.time,"visitCount":count,"typedCount":0})
    }
    pub fn record(&mut self, url: String, title: String, transition: &str) -> Result<(), String> {
        if url.len() > 8192 {
            return Err("History URL too long".into());
        }
        let time = now_ms();
        let id =
            ((time * 1000.) as u64).max(self.visits.last().map_or(1, |v| v.id.saturating_add(1)));
        let page = self
            .visits
            .iter()
            .rev()
            .find(|v| v.url == url)
            .map_or(id, |v| v.page);
        let visit = Visit {
            id,
            page,
            url,
            title: if title.is_empty() {
                self.visits
                    .iter()
                    .rev()
                    .find(|v| v.page == page)
                    .map(|v| v.title.clone())
                    .unwrap_or_default()
            } else {
                title.chars().take(512).collect()
            },
            time,
            transition: transition.into(),
        };
        self.visits.push(visit);
        let removed = if self.visits.len() > 5000 {
            Some(self.visits.remove(0))
        } else {
            None
        };
        if let Err(error) = self.save(&self.visits) {
            self.visits.pop();
            if let Some(old) = removed {
                self.visits.insert(0, old)
            }
            return Err(error);
        }
        self.emit("onVisited", self.item(self.visits.last().unwrap()));
        Ok(())
    }
    pub fn top_sites(&self) -> Value {
        let mut sites = HashMap::new();
        for visit in &self.visits {
            let row = sites.entry(visit.page).or_insert((0usize, visit));
            row.0 += 1;
            row.1 = visit;
        }
        let mut ranked = sites.into_values().collect::<Vec<_>>();
        ranked.sort_unstable_by_key(|(count, v)| std::cmp::Reverse((*count, v.id)));
        Value::Array(
            ranked
                .into_iter()
                .take(10)
                .map(|(_, v)| json!({"url":v.url,"title":v.title}))
                .collect(),
        )
    }
    pub fn call(&mut self, method: &str, a: &Value) -> Result<Value, String> {
        match method {
            "search" => {
                let text = a["text"]
                    .as_str()
                    .ok_or("Missing search text")?
                    .to_lowercase();
                let range = range(a, now_ms() - 86400000.)?;
                let limit = a["maxResults"].as_u64().unwrap_or(100) as usize;
                let mut seen = BTreeSet::new();
                return Ok(Value::Array(
                    self.visits
                        .iter()
                        .rev()
                        .filter(|v| range.contains(&v.time) && seen.insert(v.page))
                        .filter(|v| {
                            v.url.to_lowercase().contains(&text)
                                || v.title.to_lowercase().contains(&text)
                        })
                        .take(limit)
                        .map(|v| self.item(v))
                        .collect(),
                ));
            }
            "getVisits" => {
                let url = tab_url(&a["url"])?;
                return Ok(Value::Array(self.visits.iter().rev().filter(|v|v.url==url).map(|v|{
                    json!({"id":v.page.to_string(),"visitId":v.id.to_string(),"visitTime":v.time,"referringVisitId":"0","transition":v.transition,"isLocal":true})
                }).collect()));
            }
            "addUrl" => self.record(tab_url(&a["url"])?, String::new(), "link")?,
            "deleteRange" | "deleteAll" | "deleteUrl" => {
                let target = if method == "deleteUrl" {
                    Some(tab_url(&a["url"])?)
                } else {
                    None
                };
                if method == "deleteRange"
                    && (!a["startTime"].is_number() || !a["endTime"].is_number())
                {
                    return Err("Missing time range".into());
                }
                let times = range(a, 0.)?;
                let mut removed = BTreeSet::new();
                let mut next = self.visits.clone();
                next.retain(|v| {
                    let discard = match method {
                        "deleteAll" => true,
                        "deleteRange" => times.contains(&v.time),
                        _ => target.as_ref() == Some(&v.url),
                    };
                    if discard && method != "deleteAll" {
                        removed.insert(v.url.clone());
                    }
                    !discard
                });
                self.save(&next)?;
                self.visits = next;
                self.emit(
                    "onVisitRemoved",
                    json!({"allHistory":method=="deleteAll","urls":removed}),
                );
            }
            _ => return Err("Unknown history method".into()),
        }
        Ok(Value::Null)
    }
}
