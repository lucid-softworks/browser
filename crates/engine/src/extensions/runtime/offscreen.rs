//! A hidden document has its own JS session and DOM. Only runtime messaging
//! and package resources are exposed. Keep the owner outside the broker cycle.
use super::*;
use std::sync::mpsc;

pub(super) struct Hidden {
    url: String,
    close: Option<mpsc::Sender<(Weak<Queue>, Value)>>,
}

fn reply(queue: &Weak<Queue>, token: &Value, error: Option<String>) {
    if let Some(q) = queue.upgrade() {
        let _ = q.push(json!({"type":"response","token":token,"error":error}));
    }
}
impl Broker {
    pub(super) fn contexts(&self, s: &State, filter: &Value) -> Value {
        let mut result = vec![];
        for client in s.clients.values() {
            if client.sleeping || client.queue.strong_count() == 0 {
                continue;
            }
            let (kind, tab, url) = match client.role {
                Role::Background => (
                    "BACKGROUND",
                    -1,
                    self.manifest["background"]["service_worker"]
                        .as_str()
                        .or_else(|| self.manifest["background"]["page"].as_str())
                        .map(|p| format!("chrome-extension://{}/{p}", self.package.id)),
                ),
                Role::User(..) => continue,
                Role::Content(tab, _) => (
                    "TAB",
                    tab as i64,
                    s.tabs
                        .get(&tab)
                        .filter(|t| t.host || t.granted || self.has("tabs"))
                        .map(|t| t.url.clone()),
                ),
                Role::Popup(tab) => (
                    "POPUP",
                    -1,
                    Some(format!(
                        "chrome-extension://{}/{}",
                        self.package.id,
                        self.popup_path(s, tab)
                    )),
                ),
                Role::Offscreen => (
                    "OFFSCREEN_DOCUMENT",
                    -1,
                    s.hidden.as_ref().map(|h| h.url.clone()),
                ),
                Role::Side(tab) => ("SIDE_PANEL", tab as i64, None),
                Role::Devtools(tab) | Role::Panel(tab) => ("DEVELOPER_TOOLS", tab as i64, None),
            };
            let window = match client.role {
                Role::Content(id, _)
                | Role::Side(id)
                | Role::Devtools(id)
                | Role::Panel(id)
                | Role::Popup(id) => s.windows.owner(id) as i64,
                _ => -1,
            };
            let mut item = json!({"contextId":client.context_id.to_string(),"contextType":kind,"tabId":tab,"frameId":-1,"windowId":window,"incognito":false});
            let url = if let Role::Content(tab, frame) = client.role {
                item["frameId"] = json!(frame);
                item["documentId"] = json!(s.document_id(tab, frame));
                if frame == 0 {
                    url
                } else {
                    client
                        .frame_url
                        .clone()
                        .filter(|_| self.has("tabs") || self.can_inject(s, tab, frame))
                }
            } else {
                if client.role != Role::Background || !self.service_worker() {
                    item["documentId"] = json!(format!("extension-{}", client.context_id));
                    item["frameId"] = json!(0);
                }
                client.frame_url.clone().or(url)
            };
            if let Some(url) = url {
                if url.starts_with("chrome-extension://") {
                    item["documentOrigin"] =
                        json!(format!("chrome-extension://{}", self.package.id));
                } else if let Ok(parsed) = wurl::Url::parse(&url) {
                    item["documentOrigin"] = json!(parsed.origin());
                }
                item["documentUrl"] = json!(url);
            }
            if [
                "contextType",
                "contextId",
                "documentId",
                "documentUrl",
                "documentOrigin",
                "tabId",
                "frameId",
                "windowId",
            ]
            .iter()
            .all(|k| {
                filter[format!("{k}s")]
                    .as_array()
                    .is_none_or(|a| a.contains(&item[*k]))
            }) && filter["incognito"] != true
            {
                result.push(item);
            }
        }
        Value::Array(result)
    }

    pub(super) fn offscreen(
        self: &Arc<Self>,
        s: &mut State,
        id: u64,
        args: &Value,
    ) -> Result<Value, String> {
        let queue = s.clients[&id].queue.clone();
        let token = args["token"].clone();
        match args["method"].as_str() {
            Some("hasDocument") => return Ok(json!(s.hidden.is_some())),
            Some("closeDocument") => {
                let h = s.hidden.as_mut().ok_or("No offscreen document")?;
                h.close
                    .take()
                    .ok_or("Already closing")?
                    .send((queue, token))
                    .map_err(|_| "Document closed")?;
                return Ok(Value::Null);
            }
            Some("createDocument") => {}
            _ => return Err("Unsupported offscreen method".into()),
        }
        if s.hidden.is_some() {
            return Err("Offscreen document already exists".into());
        }
        if args["justification"]
            .as_str()
            .is_none_or(|v| v.trim().is_empty())
            || args["reasons"].as_array().is_none_or(|v| {
                v.is_empty()
                    || v.iter().any(|r| {
                        !matches!(
                            r.as_str(),
                            Some(
                                "USER_MEDIA"
                                    | "WEB_RTC"
                                    | "AUDIO_PLAYBACK"
                                    | "DISPLAY_MEDIA"
                                    | "BLOBS"
                                    | "WORKERS"
                                    | "DOM_PARSER"
                                    | "DOM_SCRAPING"
                                    | "LOCAL_STORAGE"
                                    | "TESTING"
                            )
                        )
                    })
            })
        {
            return Err("Expected a justification and supported DOM reason".into());
        }
        let origin = format!("chrome-extension://{}/", self.package.id);
        let input = args["url"].as_str().ok_or("Missing document path")?;
        let path = input.strip_prefix(&origin).unwrap_or(input);
        let page = self.read_popup(path)?;
        let url = format!("{origin}{}", page.path);
        let (close, rx) = mpsc::channel();
        let broker = self.clone();
        let owner = self.owner.clone();
        let address = url.clone();
        let playback_only = args["reasons"]
            .as_array()
            .is_some_and(|v| v.iter().all(|r| r == "AUDIO_PLAYBACK"));
        std::thread::Builder::new()
            .name("offscreen-document".into())
            .spawn(move || {
                let host = js::HostContext::default();
                let _guard = host.enter();
                let (session, _, outputs) = crate::extensions::extension_session(
                    page.doc,
                    page.scripts,
                    &address,
                    broker.clone(),
                    Role::Offscreen,
                );
                if let Some(error) = outputs.into_iter().find_map(|o| o.error) {
                    drop(session);
                    broker.state.lock().unwrap().hidden = None;
                    reply(&queue, &token, Some(error));
                    return;
                }
                reply(&queue, &token, None);
                let opened = std::time::Instant::now();
                let closing = loop {
                    match rx.recv_timeout(Duration::from_millis(25)) {
                        Ok(pair) => break Some(pair),
                        Err(mpsc::RecvTimeoutError::Timeout) if owner.strong_count() > 0 => {
                            session.tick();
                            if playback_only
                                && session.last_audible().unwrap_or(opened).elapsed()
                                    >= Duration::from_secs(30)
                            {
                                break None;
                            }
                        }
                        _ => break None,
                    }
                };
                drop(session);
                broker.state.lock().unwrap().hidden = None;
                if let Some((q, t)) = closing {
                    reply(&q, &t, None)
                }
            })
            .map_err(|e| e.to_string())?;
        s.hidden = Some(Hidden {
            url,
            close: Some(close),
        });
        Ok(Value::Null)
    }
}
