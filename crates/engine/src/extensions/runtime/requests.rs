//! Request listeners. Filter before enqueueing anything into a JS context.
use super::*;

pub(super) struct Listener {
    blocking: bool,
    extras: Vec<String>,
    event: String,
    urls: Vec<Pattern>,
    types: Option<Vec<String>>,
    tab: Option<i64>,
    window: Option<u64>,
}

impl Listener {
    pub fn parse(args: &Value) -> Result<Self, String> {
        let filter = &args["filter"];
        let urls = filter["urls"]
            .as_array()
            .ok_or("Missing URL patterns")?
            .iter()
            .map(|v| Pattern::parse(v.as_str().ok_or("Invalid URL pattern")?))
            .collect::<Result<_, _>>()?;
        let types = filter
            .get("types")
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()
            .map_err(|e| e.to_string())?;
        if filter.get("windowId").is_some_and(|v| !v.is_u64()) {
            return Err("Unknown window".into());
        }
        Ok(Self {
            extras: serde_json::from_value(args["extras"].clone()).unwrap_or_default(),
            blocking: args["blocking"] == true,
            event: args["event"].as_str().ok_or("Missing event")?.into(),
            urls,
            types,
            tab: filter["tabId"].as_i64(),
            window: filter["windowId"].as_u64(),
        })
    }
}

impl Broker {
    pub(super) fn listener(&self, s: &mut State, id: u64, args: &Value) -> Result<Value, String> {
        let client = s.clients.get_mut(&id).ok_or("Context closed")?;
        let key = args["key"].as_u64().ok_or("Expected listener ID")?;
        if args["remove"] == true {
            client.requests.remove(&key);
        } else {
            if client.requests.len() >= 128 {
                return Err("Too many request listeners".into());
            }
            let listener = Listener::parse(args)?;
            let asynchronous = listener.extras.iter().any(|v| v == "asyncBlocking");
            let legacy = self.manifest["manifest_version"] == 2 && self.has("webRequestBlocking");
            let permitted = match listener.event.as_str() {
                "onAuthRequired" if asynchronous => self.has("webRequestAuthProvider") || legacy,
                "onAuthRequired"
                | "onBeforeRequest"
                | "onBeforeSendHeaders"
                | "onHeadersReceived"
                    if !asynchronous =>
                {
                    legacy
                }
                _ => false,
            };
            if (listener.blocking || asynchronous)
                && (!permitted
                    || client.role != Role::Background
                    || (asynchronous && listener.extras.iter().any(|s| s == "blocking")))
            {
                return Err("Unsupported or unauthorized blocking webRequest listener".into());
            }
            client.requests.insert(key, listener);
        }
        Ok(Value::Null)
    }

    pub fn observe(&self, url: &wurl::Url, details: &Value, event: &str) -> bool {
        self.request_decision(url, details, event)["cancel"] == true
    }
    pub fn request_decision(&self, url: &wurl::Url, details: &Value, event: &str) -> Value {
        if !self.permits(url) {
            return Value::Null;
        }
        let mut s = self.state.lock().unwrap();
        let mut replies = vec![];
        let tab = details["tabId"].as_u64().unwrap_or_default();
        if details["type"] != "main_frame" && !s.tabs.get(&tab).is_some_and(|t| t.host) {
            return Value::Null;
        }
        let blocked = devtools::debug_network(&mut s, tab, event, details);
        if blocked {
            return json!({"cancel":true});
        }
        if event == "onCompleted" && (self.tools_page().is_some() || self.has("debugger")) {
            devtools::record(&mut s, tab, details);
        }
        let path = url.path_str() + &url.query_str();
        for (&client_id, client) in &s.clients {
            for (&key, filter) in &client.requests {
                if event != filter.event
                    || filter.window.is_some_and(|id| id != s.windows.owner(tab))
                    || filter.tab.is_some_and(|t| t != tab as i64)
                    || filter
                        .types
                        .as_ref()
                        .is_some_and(|list| !list.iter().any(|kind| details["type"] == *kind))
                    || !filter
                        .urls
                        .iter()
                        .any(|p| p.matches(url.scheme(), &url.hostname(), &path))
                {
                    continue;
                }
                if let Some(q) = client.queue.upgrade() {
                    let wants = |key: &str| filter.extras.iter().any(|v| v == key);
                    let mut data = Value::Object(
                        details
                            .as_object()
                            .unwrap()
                            .iter()
                            .filter(|(k, _)| match k.as_str() {
                                "requestHeaders" => {
                                    wants(k)
                                        && matches!(event, "onBeforeSendHeaders" | "onSendHeaders")
                                }
                                "responseHeaders" => wants(k),
                                _ => !k.starts_with('_'),
                            })
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect(),
                    );
                    if wants("requestBody") && details["_requestBody"].is_string() {
                        data["requestBody"] = json!({"raw":[{"bytes":details["_requestBody"]}]});
                    }
                    data["timeStamp"] = json!(now_ms());
                    let token = filter.blocking.then(next_id);
                    if q.push(json!({"type":"webRequest","key":key,"details":data,"token":token,"asyncBlocking":wants("asyncBlocking")}))
                        .is_ok()
                    {
                        if let Some(token) = token {
                            let (tx, rx) = std::sync::mpsc::channel();
                            replies.push((token, client_id, tx, rx));
                        }
                    }
                }
            }
        }
        if replies.is_empty() {
            return Value::Null;
        }
        // Register all replies while holding the broker lock, then release it
        // before waiting so the background session can answer on its own thread.
        for (token, client, tx, _) in &replies {
            s.decisions.insert(*token, (*client, tx.clone()));
        }
        drop(s);
        let timeout = if event == "onAuthRequired" { 2000 } else { 250 };
        let deadline = Instant::now() + Duration::from_millis(timeout);
        let mut result = Value::Null;
        for (_, _, _, rx) in &replies {
            if let Ok(reply) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                if reply["cancel"] == true {
                    result = json!({"cancel":true});
                    break;
                }
                if result.is_null()
                    && match event {
                        "onAuthRequired" => reply["authCredentials"].is_object(),
                        "onBeforeSendHeaders" => reply["requestHeaders"].is_array(),
                        "onHeadersReceived" => reply["responseHeaders"].is_array(),
                        _ => false,
                    }
                {
                    result = reply;
                }
            }
        }
        let mut s = self.state.lock().unwrap();
        for (token, _, _, _) in replies {
            s.decisions.remove(&token);
        }
        result
    }
}
