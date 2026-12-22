//! Per-extension download jobs. Only completed files survive browser restart.
use super::*;
use std::{collections::BTreeMap, io::Write};

#[derive(Default)]
pub(super) struct Jobs(BTreeMap<u64, Value>);

fn reserve(dir: &Path, name: &str) -> Result<(PathBuf, fs::File), String> {
    let reserved = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    if name.is_empty()
        || name.len() > 180
        || name.starts_with('.')
        || name.ends_with(['.', ' '])
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
        || matches!(reserved.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || reserved
            .strip_prefix("COM")
            .or_else(|| reserved.strip_prefix("LPT"))
            .is_some_and(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_digit())
    {
        return Err("Expected a single safe filename".into());
    }
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let (stem, suffix) = name.rfind('.').map_or((name, ""), |i| name.split_at(i));
    for n in 0..1000 {
        let path = if n == 0 {
            dir.join(name)
        } else {
            dir.join(format!("{stem} ({n}){suffix}"))
        };
        match fs::File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("No free download filename".into())
}
fn notify(s: &State, event: &str, item: &Value) {
    for client in s
        .clients
        .values()
        .filter(|c| matches!(c.role, Role::Background | Role::Popup(_)))
    {
        if let Some(q) = client.queue.upgrade() {
            let _ = q.push(json!({"type":"downloads","event":event,"item":item}));
        }
    }
}

impl Jobs {
    // Search and erase share the same filters. Reject unknown fields before an
    // erase so an unsupported condition cannot accidentally widen the request.
    fn search(&self, query: &Value) -> Result<Vec<Value>, String> {
        const FIELDS: &[&str] = &[
            "id",
            "state",
            "url",
            "finalUrl",
            "filename",
            "paused",
            "exists",
            "error",
            "totalBytes",
            "bytesReceived",
            "fileSize",
            "byExtensionId",
        ];
        let options = query.as_object().ok_or("Expected a download query")?;
        let mut filters = vec![];
        let mut regexes = vec![];
        let mut order = vec![];
        let mut terms = vec![];
        let mut limit = 100;
        let mut min = i64::MIN;
        let mut max = i64::MAX;
        for (key, value) in options {
            match key.as_str() {
                "limit" => {
                    limit = usize::try_from(value.as_u64().ok_or("Invalid download limit")?)
                        .map_err(|_| "Invalid download limit")?;
                    if limit == 0 {
                        limit = usize::MAX;
                    }
                }
                "totalBytesGreater" => min = value.as_i64().ok_or("Invalid byte count")?,
                "totalBytesLess" => max = value.as_i64().ok_or("Invalid byte count")?,
                "query" => {
                    for term in value.as_array().ok_or("Invalid query")? {
                        let term = term.as_str().ok_or("Invalid search term")?;
                        terms.push((
                            term.starts_with('-'),
                            term.strip_prefix('-').unwrap_or(term).to_lowercase(),
                        ));
                    }
                }
                "orderBy" => {
                    for field in value.as_array().ok_or("Invalid ordering")? {
                        let field = field.as_str().ok_or("Invalid sort field")?;
                        let name = field.strip_prefix('-').unwrap_or(field);
                        if !FIELDS.contains(&name) {
                            return Err("Unknown sort field".into());
                        }
                        order.push((name, field.starts_with('-')));
                    }
                }
                "filenameRegex" | "urlRegex" | "finalUrlRegex" => {
                    let pattern = value
                        .as_str()
                        .filter(|v| v.len() <= 4096)
                        .ok_or("Invalid download regex")?;
                    let re = regex::RegexBuilder::new(pattern)
                        .size_limit(1024 * 1024)
                        .build()
                        .map_err(|e| e.to_string())?;
                    regexes.push((key.trim_end_matches("Regex"), re));
                }
                field if FIELDS.contains(&field) => filters.push((field, value)),
                _ => return Err(format!("Unsupported download filter {key}")),
            }
        }
        let mut hits = self
            .0
            .values()
            .filter(|item| {
                let size = item["totalBytes"].as_i64().unwrap_or(-1);
                size > min
                    && size < max
                    && filters.iter().all(|&(key, v)| item[key] == *v)
                    && regexes
                        .iter()
                        .all(|(k, re)| item[*k].as_str().is_some_and(|text| re.is_match(text)))
                    && terms.iter().all(|(exclude, term)| {
                        ["filename", "url", "finalUrl"].iter().any(|k| {
                            item[*k]
                                .as_str()
                                .is_some_and(|text| text.to_lowercase().contains(term))
                        }) != *exclude
                    })
            })
            .collect::<Vec<_>>();
        if !order.is_empty() {
            hits.sort_by(|a, b| {
                for &(key, reverse) in &order {
                    let cmp = match (a[key].as_i64(), b[key].as_i64()) {
                        (Some(x), Some(y)) => x.cmp(&y),
                        _ => a[key]
                            .as_str()
                            .cmp(&b[key].as_str())
                            .then_with(|| a[key].as_bool().cmp(&b[key].as_bool())),
                    };
                    if !cmp.is_eq() {
                        return if reverse { cmp.reverse() } else { cmp };
                    }
                }
                std::cmp::Ordering::Equal
            });
        }
        Ok(hits.into_iter().take(limit).cloned().collect())
    }
}

impl Broker {
    pub(super) fn download(self: &Arc<Self>, s: &mut State, args: &Value) -> Result<Value, String> {
        let method = args["method"].as_str().unwrap_or_default();
        let a = &args["details"];
        match method {
            "search" | "erase" => {
                let hits = s.jobs.search(a)?;
                if method == "search" {
                    return Ok(Value::Array(hits));
                }
                let mut ids = vec![];
                for item in hits.into_iter().filter(|i| i["state"] != "in_progress") {
                    let id = item["id"].as_u64().unwrap();
                    s.jobs.0.remove(&id);
                    ids.push(id);
                    notify(s, "onErased", &json!(id));
                }
                return Ok(json!(ids));
            }
            "cancel" | "pause" | "resume" => {
                let id = a.as_u64().ok_or("Invalid download ID")?;
                let item = s
                    .jobs
                    .0
                    .get_mut(&id)
                    .filter(|i| i["state"] == "in_progress")
                    .ok_or("Download is not active")?;
                if method == "cancel" {
                    item["error"] = json!("USER_CANCELED")
                } else {
                    let paused = method == "pause";
                    item["paused"] = json!(paused);
                    notify(
                        s,
                        "onChanged",
                        &json!({"id":id,"paused":{"current":paused}}),
                    );
                }
                return Ok(Value::Null);
            }
            "download" => {}
            _ => return Err("Unsupported download operation".into()),
        }
        if s.jobs.0.len() >= 1000
            || s.jobs
                .0
                .values()
                .filter(|i| i["state"] == "in_progress")
                .count()
                >= 4
        {
            return Err("Download job limit reached".into());
        }
        if a["saveAs"] == true
            || a.get("method").is_some_and(|m| m != "GET" && m != "POST")
            || a.get("conflictAction").is_some_and(|v| v != "uniquify")
        {
            return Err("Unsupported download options".into());
        }
        let (url, request) =
            if let Some(data) = a["url"].as_str().filter(|url| url.starts_with("data:")) {
                if a["method"] == "POST" || a.get("body").is_some() || a.get("headers").is_some() {
                    return Err("Data downloads cannot send HTTP requests".into());
                }
                let data = data.split('#').next().unwrap();
                let (meta, payload) = data.split_once(',').ok_or("Invalid data URL")?;
                if meta.len() > 256 || payload.len() > 12 * 1024 * 1024 {
                    return Err("Data URL too large".into());
                }
                let bytes = crate::percent_decode(payload);
                let bytes = if meta
                    .rsplit(';')
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case("base64"))
                {
                    use base64::{engine::general_purpose::STANDARD, Engine as _};
                    let mut bytes = bytes;
                    bytes.retain(|b| !b.is_ascii_whitespace());
                    STANDARD
                        .decode(bytes)
                        .map_err(|_| "Invalid base64 download")?
                } else {
                    bytes
                };
                if bytes.len() > 8 * 1024 * 1024 {
                    return Err("Data download exceeds 8 MiB".into());
                }
                // Never retain the payload in job history or copy it into each event.
                (format!("{meta},"), Download::Inline(bytes))
            } else {
                let url = tab_url(&a["url"])?;
                let parsed = wurl::Url::parse(&url).unwrap();
                if !self.permits(&parsed) {
                    return Err("Missing download host permission".into());
                }
                let mut headers = vec![];
                if let Some(values) = a.get("headers") {
                    for h in values.as_array().ok_or("Invalid headers")? {
                        headers.push((
                            h["name"].as_str().ok_or("Invalid header")?.to_owned(),
                            h["value"].as_str().ok_or("Invalid header")?.to_owned(),
                        ));
                    }
                }
                fetch::validate_headers(&mut headers)?;
                let body = a
                    .get("body")
                    .map(|v| {
                        v.as_str()
                            .filter(|v| v.len() <= 2097152 && a["method"] == "POST")
                            .map(String::from)
                            .ok_or("Invalid POST body")
                    })
                    .transpose()?;
                let request = HttpDownload {
                    parsed,
                    headers,
                    body,
                    post: a["method"] == "POST",
                };

                (url, Download::Http(Box::new(request)))
            };
        let path = match &request {
            Download::Http(http) => http.parsed.path_str(),
            Download::Inline(_) => String::new(),
        };
        let name = a["filename"]
            .as_str()
            .or_else(|| path.rsplit('/').next().filter(|n| !n.is_empty()))
            .unwrap_or("download");
        let dir = self
            .storage
            .as_ref()
            .and_then(|p| p.parent())
            .ok_or("Downloads need a profile")?
            .join("downloads")
            .join(&self.package.id);
        let (target, file) = reserve(&dir, name)?;
        let id = next_id();
        let item = json!({"id":id,"url":url,"finalUrl":url,"filename":target,"state":"in_progress","paused":false,"bytesReceived":0,"totalBytes":-1,"exists":false,"byExtensionId":self.package.id});
        let owner = Arc::downgrade(self);
        let cleanup = target.clone();
        std::thread::Builder::new()
            .name("extension-download".into())
            .spawn(move || transfer(owner, id, request, target, file))
            .map_err(|e| {
                let _ = fs::remove_file(cleanup);
                e.to_string()
            })?;
        s.jobs.0.insert(id, item.clone());
        notify(s, "onCreated", &item);
        Ok(json!(id))
    }
}

enum Download {
    Http(Box<HttpDownload>),
    Inline(Vec<u8>),
}
struct HttpDownload {
    parsed: wurl::Url,
    headers: Vec<(String, String)>,
    body: Option<String>,
    post: bool,
}
impl Download {
    fn stream(
        &mut self,
        owner: &Weak<Broker>,
        id: u64,
        mut chunk: impl FnMut(Option<&wurl::Url>, &[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        match self {
            Self::Http(request) => request.stream(owner, id, |url, bytes| chunk(Some(url), bytes)),
            Self::Inline(data) => data
                .chunks(64 * 1024)
                .try_for_each(|bytes| chunk(None, bytes)),
        }
    }
}
impl HttpDownload {
    fn stream(
        &mut self,
        owner: &Weak<Broker>,
        id: u64,
        mut chunk: impl FnMut(&wurl::Url, &[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        for _ in 0..=10 {
            let url = self.parsed.href();
            {
                let broker = owner.upgrade().ok_or("USER_CANCELED")?;
                if !broker.permits(&self.parsed) {
                    return Err("SERVER_FORBIDDEN".into());
                }
                let mut s = broker.state.lock().unwrap();
                let item = s.jobs.0.get_mut(&id).ok_or("USER_CANCELED")?;
                if !item["error"].is_null() {
                    return Err("USER_CANCELED".into());
                }
                item["finalUrl"] = json!(url);
            }
            let next = net::extension_download(
                &url,
                if self.post { "POST" } else { "GET" },
                &self.headers,
                self.body.as_deref().map(str::as_bytes),
                |bytes| chunk(&self.parsed, bytes),
            )?;
            let Some((status, location)) = next else {
                return Ok(());
            };
            let next = wurl::resolve(&location, &url).ok_or("SERVER_FAILED")?;
            let next = tab_url(&json!(next)).map_err(|_| "SERVER_FAILED")?;
            let parsed = wurl::Url::parse(&next).map_err(|_| "SERVER_FAILED")?;
            if parsed.origin() != self.parsed.origin() {
                self.headers.retain(|(name, _)| name != "authorization")
            }
            if matches!(status, 301..=303) {
                self.post = false;
                self.body = None;
                self.headers
                    .retain(|(name, _)| !name.starts_with("content-"));
            }
            self.parsed = parsed;
        }
        Err("SERVER_FAILED".into())
    }
}

fn transfer(
    owner: Weak<Broker>,
    id: u64,
    mut request: Download,
    target: PathBuf,
    mut file: fs::File,
) {
    let mut count = 0;
    let mut last = Instant::now();
    let result = request
        .stream(&owner, id, |parsed, bytes| {
            loop {
                let Some(broker) = owner.upgrade() else {
                    return Err("USER_CANCELED".into());
                };
                let mut s = broker.state.lock().unwrap();
                let item = s.jobs.0.get_mut(&id).ok_or("USER_CANCELED")?;
                if !item["error"].is_null() {
                    return Err("USER_CANCELED".into());
                }
                if parsed.is_some_and(|url| !broker.permits(url)) {
                    return Err("USER_CANCELED".into());
                }
                if item["paused"] != true {
                    count += bytes.len();
                    item["bytesReceived"] = json!(count);
                    if last.elapsed() > Duration::from_millis(150) {
                        notify(
                            &s,
                            "onChanged",
                            &json!({"id":id,"bytesReceived":{"current":count}}),
                        );
                        last = Instant::now()
                    }
                    break;
                }
                drop(s);
                drop(broker);
                std::thread::sleep(Duration::from_millis(50));
            }
            file.write_all(bytes).map_err(|_| "FILE_FAILED".to_string())
        })
        .and_then(|_| file.flush().map_err(|_| "FILE_FAILED".to_string()));
    drop(file);
    let Some(broker) = owner.upgrade() else {
        let _ = fs::remove_file(target);
        return;
    };
    let mut s = broker.state.lock().unwrap();
    let Some(item) = s.jobs.0.get_mut(&id) else {
        return;
    };
    let success = result.is_ok() && item["error"].is_null();
    item["paused"] = json!(false);
    item["exists"] = json!(success);
    item["state"] = json!(if success { "complete" } else { "interrupted" });
    if success {
        item["fileSize"] = json!(count);
        item["totalBytes"] = json!(count)
    } else {
        let _ = fs::remove_file(target);
        if item["error"].is_null() {
            item["error"] = json!(result.err())
        }
    }
    let delta = json!({"id":id,"state":{"previous":"in_progress","current":item["state"]},"bytesReceived":{"current":count},"error":{"current":item["error"]}});
    notify(&s, "onChanged", &delta);
}

#[test]
fn download_filters_sort_limit_and_reject_unknown_erase_conditions() {
    let mut jobs = Jobs::default();
    for (id, name, size) in [
        (1, "a.txt", 55),
        (2, "b.txt", 100),
        (3, "a.png", 80),
        (4, "skip.txt", 299),
    ] {
        jobs.0.insert(
            id,
            json!({"id":id,"filename":name,"totalBytes":size,"url":"https://example.test/"}),
        );
    }
    let hits=jobs.search(&json!({"filenameRegex":"[.]txt$","query":["EXAMPLE","-skip"],"totalBytesGreater":10,"orderBy":["-totalBytes"],"limit":1})).unwrap();
    assert_eq!(hits[0]["id"], 2);
    assert_eq!(hits.len(), 1);
    assert!(jobs.search(&json!({"urlRegex":"("})).is_err());
    assert!(jobs.search(&json!({"unknownField":true})).is_err());
}
