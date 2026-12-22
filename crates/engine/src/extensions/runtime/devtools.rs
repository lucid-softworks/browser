//! Keep inspected-page data with the owning DevTools context. The diagnostic
//! network log is process-wide and must never be exposed to extensions.
use super::*;
mod document;
enum Inspection {
    Evaluate(String),
    Await(String, Duration),
    Pending(std::sync::mpsc::Receiver<String>, Instant),
    Settled(String),
    Document(String, Value),
}

#[derive(Default)]
pub(super) struct Tools {
    entries: VecDeque<Value>,
    bodies: Bodies,
    attached: HashMap<u64, Attachment>,

    evaluations: VecDeque<(Value, Inspection)>,
}
#[derive(Default)]
struct Bodies(VecDeque<(String, String)>);
impl Bodies {
    fn insert(&mut self, d: &Value) {
        let (Some(id), Some(body)) = (d["requestId"].as_str(), d["_body"].as_str()) else {
            return;
        };
        self.0.push_back((id.into(), body.into()));
        let mut size: usize = self.0.iter().map(|(_, data)| data.len()).sum();
        while self.0.len() > 256 || size > 2 * 1024 * 1024 {
            size -= self.0.pop_front().unwrap().1.len();
        }
    }
    fn read(&self, args: &Value) -> Result<Value, String> {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        let (_, body) = self
            .0
            .iter()
            .find(|(key, _)| args["requestId"] == *key)
            .ok_or("Response body unavailable")?;
        if let Some(text) = STANDARD
            .decode(body)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
        {
            Ok(json!({"base64Encoded":false,"body":text}))
        } else {
            Ok(json!({"base64Encoded":true,"body":body}))
        }
    }
}
#[derive(Default)]
struct Attachment {
    bodies: Bodies,
    inspector: Option<js::Inspector>,
    runtime: bool,
    dom: bool,
    css: bool,
    last_capture: Option<Instant>,
    page: bool,
    network: bool,
    blocked: Vec<String>,
    uploads: VecDeque<(String, String)>,
    evaluations: VecDeque<(Value, Inspection)>,
}
impl Client {
    pub(super) fn debugging(&self) -> bool {
        !self.tools.attached.is_empty()
    }
    fn debug_event(&self, tab: u64, method: &str, params: Value) {
        self.notify(
            json!({"type":"debugger","target":{"tabId":tab},"method":method,"params":params}),
        )
    }
    fn finish_attachment(&mut self, tab: u64, reason: Option<&str>) {
        if let Some(session) = self.tools.attached.remove(&tab) {
            for (token, _) in session.evaluations {
                self.notify(json!({"type":"response","token":token,"error":"Debugger detached"}))
            }
            if let Some(reason) = reason {
                self.notify(json!({"type":"debugger","target":{"tabId":tab},"reason":reason}))
            }
        }
    }

    fn inspects(&self, tab: u64) -> bool {
        matches!(self.role,Role::Devtools(id)|Role::Panel(id) if id==tab)
    }
    fn notify(&self, data: Value) {
        if let Some(q) = self.queue.upgrade() {
            let _ = q.push(data);
        }
    }
}
pub(super) fn call(s: &mut State, id: u64, op: &str, args: &Value) -> Result<Value, String> {
    let client = s.clients.get_mut(&id).ok_or("Context closed")?;
    let (Role::Devtools(tab) | Role::Panel(tab)) = client.role else {
        return Err("Requires DevTools".into());
    };
    if op == "content" {
        return client.tools.bodies.read(args);
    }
    if op == "har" {
        return Ok(
            json!({"version":"1.2","creator":{"name":"Rune","version":env!("CARGO_PKG_VERSION")},"entries":client.tools.entries}),
        );
    }
    if !s.tabs.get(&tab).is_some_and(|t| t.host) {
        return Err("Missing inspected page host permission".into());
    }
    if matches!(op, "resourceTree" | "resourceContent") {
        if client.tools.evaluations.len() >= 16 || args.to_string().len() > 65536 {
            return Err("Inspection limit reached".into());
        }
        let method = if op == "resourceTree" {
            "Page.getResourceTree"
        } else {
            "Page.getResourceContent"
        };
        client.tools.evaluations.push_back((
            args["token"].clone(),
            Inspection::Document(method.into(), args.clone()),
        ));
        return Ok(Value::Null);
    }
    let expr = args["expression"].as_str().ok_or("Expected expression")?;
    if expr.len() > 65536 || client.tools.evaluations.len() >= 16 {
        return Err("Inspection limit reached".into());
    }
    client
        .tools
        .evaluations
        .push_back((args["token"].clone(), Inspection::Evaluate(expr.into())));
    Ok(Value::Null)
}
pub(super) fn debugger(s: &mut State, id: u64, args: &Value) -> Result<Value, String> {
    let op = args["op"].as_str().ok_or("Missing debugger operation")?;
    if op == "targets" {
        return Ok(Value::Array(s.tabs.iter().filter(|(_,t)|t.host).map(|(&tab,t)|{
            json!({"id":tab.to_string(),"tabId":tab,"type":"page","url":t.url,"title":t.title.as_deref().unwrap_or_default(),
                "attached":s.clients.values().any(|c|c.tools.attached.contains_key(&tab))})
        }).collect()));
    }
    let tab = args["target"]["tabId"]
        .as_u64()
        .or_else(|| args["target"]["targetId"].as_str()?.parse().ok())
        .ok_or("Expected a tab target")?;
    if op == "detach" {
        let c = s.clients.get_mut(&id).unwrap();
        if !c.tools.attached.contains_key(&tab) {
            return Err("Debugger is not attached".into());
        }
        c.finish_attachment(tab, None);
        return Ok(Value::Null);
    }
    let page = s
        .tabs
        .get(&tab)
        .filter(|t| t.host)
        .ok_or("Missing target host permission")?;
    if op == "attach" {
        if !matches!(
            args["version"].as_str(),
            Some("1.0" | "1.1" | "1.2" | "1.3")
        ) {
            return Err("Unsupported protocol version".into());
        }
        if s.clients
            .values()
            .any(|c| c.tools.attached.contains_key(&tab))
        {
            return Err("Already attached".into());
        }
        s.clients
            .get_mut(&id)
            .unwrap()
            .tools
            .attached
            .insert(tab, Attachment::default());
        return Ok(Value::Null);
    }
    let client = s.clients.get_mut(&id).unwrap();
    let session = client
        .tools
        .attached
        .get_mut(&tab)
        .ok_or("Debugger is not attached")?;
    let params = &args["params"];
    match args["method"].as_str().unwrap_or_default() {
        "Runtime.enable" => {
            if !session.runtime {
                session.runtime = true;
                client.debug_event(
                    tab,
                    "Runtime.executionContextCreated",
                    context(tab, &page.url),
                );
            }
        }
        "Runtime.disable" => session.runtime = false,
        "DOM.enable" => session.dom = true,
        "DOM.disable" => {
            session.dom = false;
            session.css = false;
        }
        "CSS.enable" if session.dom => session.css = true,
        "CSS.disable" => session.css = false,
        "CSS.getComputedStyleForNode" | "CSS.getInlineStylesForNode" if !session.css => {
            return Err("Enable DOM and CSS first".into())
        }
        method @ ("DOM.getDocument"
        | "DOM.setAttributeValue"
        | "DOM.removeAttribute"
        | "DOM.setNodeValue"
        | "DOM.removeNode"
        | "DOM.setOuterHTML"
        | "DOM.focus"
        | "DOM.scrollIntoViewIfNeeded"
        | "DOM.copyTo"
        | "DOM.moveTo"
        | "DOMStorage.getDOMStorageItems"
        | "DOMStorage.setDOMStorageItem"
        | "DOMStorage.removeDOMStorageItem"
        | "DOMStorage.clear"
        | "Storage.getStorageKeyForFrame"
        | "Input.insertText"
        | "Input.dispatchMouseEvent"
        | "Input.dispatchKeyEvent"
        | "DOM.describeNode"
        | "DOM.getAttributes"
        | "DOM.querySelector"
        | "DOM.querySelectorAll"
        | "DOM.getOuterHTML"
        | "DOM.getContentQuads"
        | "CSS.getComputedStyleForNode"
        | "CSS.getInlineStylesForNode"
        | "Page.getResourceTree"
        | "Page.getResourceContent"
        | "Page.searchInResource"
        | "DOM.getBoxModel"
        | "DOM.getNodeForLocation"
        | "Page.getLayoutMetrics"
        | "Page.captureSnapshot"
        | "Page.captureScreenshot") => {
            if session.evaluations.len() >= 16 || params.to_string().len() > 65536 {
                return Err("Inspection limit reached".into());
            }
            if method == "Page.captureScreenshot" {
                if session
                    .last_capture
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(500))
                {
                    return Err("Capture rate exceeded".into());
                }
                session.last_capture = Some(Instant::now());
            }
            session.evaluations.push_back((
                args["token"].clone(),
                Inspection::Document(method.to_string(), params.clone()),
            ));
            return Ok(Value::Null);
        }
        "Page.enable" => session.page = true,
        "Page.disable" => session.page = false,
        "Network.enable" => session.network = true,
        "Network.setBlockedURLs" => {
            let patterns = params["urls"]
                .as_array()
                .filter(|v| v.len() <= 128)
                .ok_or("Expected up to 128 URL patterns")?;
            session.blocked = patterns
                .iter()
                .map(|p| {
                    p.as_str()
                        .filter(|s| !s.is_empty() && s.len() <= 2048)
                        .map(str::to_owned)
                        .ok_or("Invalid blocked URL pattern")
                })
                .collect::<Result<_, _>>()?;
        }
        "Network.getRequestPostData" if session.network => {
            let (_, body) = session
                .uploads
                .iter()
                .find(|(id, _)| params["requestId"] == *id)
                .ok_or("Request body unavailable")?;
            return Ok(json!({"postData":body}));
        }
        "Target.getTargetInfo" => {
            if params
                .get("targetId")
                .is_some_and(|id| id != &tab.to_string())
            {
                return Err("Target is outside this attachment".into());
            }
            return Ok(
                json!({"targetInfo":{"targetId":tab.to_string(),"type":"page","title":page.title.as_deref().unwrap_or_default(),"url":page.url,"attached":true,"canAccessOpener":false}}),
            );
        }
        "Network.disable" => {
            session.network = false;
            session.blocked.clear();
            session.uploads.clear();
            session.bodies = Bodies::default();
        }
        "Network.searchInResponseBody" if session.network => {
            let body = session.bodies.read(params)?;
            if body["base64Encoded"] == true {
                return Err("Expected a text response".into());
            }
            return document::search(body["body"].as_str().unwrap_or_default(), params);
        }
        "Network.getResponseBody" if session.network => return session.bodies.read(params),
        method @ ("Runtime.evaluate"
        | "Runtime.getProperties"
        | "Runtime.callFunctionOn"
        | "Runtime.releaseObject"
        | "Runtime.releaseObjectGroup"
        | "Runtime.awaitPromise"
        | "DOM.resolveNode"
        | "DOM.performSearch"
        | "DOM.getSearchResults"
        | "DOM.discardSearchResults"
        | "DOM.collectClassNamesFromSubtree"
        | "DOM.pushNodesByBackendIdsToFrontend"
        | "DOM.setAttributesAsText"
        | "DOM.getNodesForSubtreeByStyle"
        | "DOM.requestNode") => {
            if ["contextId", "executionContextId"]
                .iter()
                .any(|key| params.get(*key).is_some_and(|v| v != 1))
                || params.get("uniqueContextId").is_some()
            {
                return Err("Expected main-frame execution context".into());
            }
            if session.evaluations.len() >= 16 || params.to_string().len() > 65536 {
                return Err("Inspection limit reached".into());
            }
            if method == "Runtime.evaluate" && !params["expression"].is_string() {
                return Err("Missing expression".into());
            }
            let ms = params["timeout"].as_u64().unwrap_or(30000).clamp(1, 30000);
            let command = json!({"method":method,"params":params}).to_string();
            session.evaluations.push_back((
                args["token"].clone(),
                Inspection::Await(command, Duration::from_millis(ms)),
            ));
            return Ok(Value::Null);
        }
        "Page.getFrameTree" => {
            return Ok(
                json!({"frameTree":{"frame":{"id":tab.to_string(),"url":page.url,"securityOrigin":wurl::Url::parse(&page.url).unwrap().origin(),"mimeType":"text/html"}}}),
            )
        }
        "Page.bringToFront" => {
            if s.requests.len() >= 32 {
                return Err("Too many tab requests".into());
            }
            s.requests.push_back(TabRequest {
                window_id: s.windows.owner(tab),
                grant: None,
                operation: TabOperation::Update {
                    id: tab,
                    url: None,
                    activate: true,
                    pinned: None,
                    mute: None,
                },
                reply: client.queue.clone(),
                token: args["token"].clone(),
            });
            return Ok(Value::Null);
        }
        "Page.reload" => {
            if s.requests.len() >= 32 {
                return Err("Too many tab requests".into());
            }
            s.requests.push_back(TabRequest {
                window_id: s.windows.owner(tab),
                grant: None,
                operation: TabOperation::Reload(tab),
                reply: client.queue.clone(),
                token: args["token"].clone(),
            });
            return Ok(Value::Null);
        }
        _ => return Err("Unsupported debugger method".into()),
    }
    Ok(json!({}))
}
fn context(tab: u64, url: &str) -> Value {
    let origin = wurl::Url::parse(url)
        .map(|u| u.origin())
        .unwrap_or_default();
    json!({"context":{"id":1,"origin":origin,"name":"","auxData":{"isDefault":true,"type":"default","frameId":tab.to_string()}}})
}
pub(super) fn forget(s: &mut State, tab: u64) {
    for c in s.clients.values_mut() {
        c.finish_attachment(tab, Some("target_closed"))
    }
}
pub(super) fn debug_network(s: &mut State, tab: u64, event: &str, d: &Value) -> bool {
    let mut blocked = false;
    for c in s.clients.values_mut() {
        let Some(session) = c.tools.attached.get_mut(&tab) else {
            continue;
        };
        if event == "onBeforeRequest" {
            let url = d["url"].as_str().unwrap_or_default();
            blocked |= session
                .blocked
                .iter()
                .any(|p| crate::extensions::wildcard(p, url));
        }
        if !session.network {
            continue;
        }
        let mut p = json!({"requestId":d["requestId"],"frameId":tab.to_string(),"timestamp":now_ms()/1000.});
        let method = match event {
            "onBeforeRequest" => {
                p["request"] = json!({"url":d["url"],"method":d["method"]});
                if let (Some(body), Some(id)) =
                    (d["_requestBody"].as_str(), d["requestId"].as_str())
                {
                    p["request"]["hasPostData"] = json!(true);
                    session.uploads.push_back((id.into(), body.into()));
                    let mut size: usize = session.uploads.iter().map(|(_, body)| body.len()).sum();
                    while session.uploads.len() > 128 || size > 1024 * 1024 {
                        size -= session.uploads.pop_front().unwrap().1.len();
                    }
                }
                "Network.requestWillBeSent"
            }
            "onHeadersReceived" => {
                p["response"] = json!({"url":d["url"],"status":d["statusCode"]});
                "Network.responseReceived"
            }
            "onCompleted" => "Network.loadingFinished",
            "onErrorOccurred" => {
                p["errorText"] = d["error"].clone();
                "Network.loadingFailed"
            }
            _ => continue,
        };
        c.debug_event(tab, method, p);
    }
    blocked
}
pub(super) fn record(s: &mut State, tab: u64, d: &Value) {
    if d["url"].as_str().is_none_or(|url| url.len() > 8192) {
        return;
    }
    for c in s.clients.values_mut() {
        if let Some(session) = c.tools.attached.get_mut(&tab).filter(|a| a.network) {
            session.bodies.insert(d);
        }
        if !c.inspects(tab) {
            continue;
        }
        c.tools.bodies.insert(d);
        let entry = json!({"_requestId":d["requestId"],
            "request":{"method":d["method"],"url":d["url"],"headers":d["requestHeaders"].as_array().cloned().unwrap_or_default()},
            "response":{"status":d["statusCode"],"headers":d["responseHeaders"].as_array().cloned().unwrap_or_default(),"bodySize":d["_size"].as_i64().unwrap_or(-1)},
            "time":d["_elapsed"],"_resourceType":d["type"]});
        if c.tools.entries.len() >= 256 {
            c.tools.entries.pop_front();
        }
        c.tools.entries.push_back(entry.clone());
        c.notify(json!({"type":"tools","event":"onRequestFinished","value":entry}));
    }
}
impl Broker {
    pub(super) fn tools_navigation(&self, id: u64, url: &str, event: &str) {
        if !matches!(event, "onBeforeNavigate" | "onCommitted") {
            return;
        }
        let permitted = wurl::Url::parse(url)
            .is_ok_and(|u| u.username().is_empty() && u.password().is_empty() && self.permits(&u));
        let mut state = self.state.lock().unwrap();
        for c in state.clients.values_mut() {
            if let Some(session) = c.tools.attached.get_mut(&id) {
                if !permitted {
                    c.finish_attachment(id, Some("target_closed"));
                } else if event == "onBeforeNavigate" {
                    session.inspector = None;
                    session.uploads.clear();
                    session.bodies = Bodies::default();
                    let pending = std::mem::take(&mut session.evaluations);
                    if session.runtime {
                        c.debug_event(id, "Runtime.executionContextsCleared", json!({}));
                    }
                    for (token, _) in pending {
                        c.notify(json!({"type":"response","token":token,"error":"Inspected page changed"}));
                    }
                } else {
                    let dom = session.dom;
                    let page = session.page;
                    if session.runtime {
                        c.debug_event(id, "Runtime.executionContextCreated", context(id, url));
                    }
                    if page {
                        c.debug_event(
                            id,
                            "Page.frameNavigated",
                            json!({"frame":{"id":id.to_string(),"url":url}}),
                        )
                    }
                    if dom {
                        c.debug_event(id, "DOM.documentUpdated", json!({}));
                    }
                }
            }
            if !c.inspects(id) {
                continue;
            }
            if event == "onBeforeNavigate" {
                c.tools.entries.clear();
                c.tools.bodies = Bodies::default();
                while let Some((token, _)) = c.tools.evaluations.pop_front() {
                    c.notify(
                        json!({"type":"response","token":token,"error":"Inspected page changed"}),
                    );
                }
            } else if permitted {
                c.notify(json!({"type":"tools","event":"onNavigated","value":url}));
            }
        }
    }
}
impl crate::Engine {
    /// Evaluate on the tab thread, outside the broker lock. Limit work per tick.
    pub fn tick_inspections(&mut self) -> bool {
        let tab = self.extension_tab;
        let mut jobs = Vec::new();
        for ext in &self.extensions {
            if ext.broker.tools_page().is_none() && !ext.broker.has("debugger") {
                continue;
            }
            let mut s = ext.broker.state.lock().unwrap();
            let allowed = s
                .tabs
                .get(&tab)
                .is_some_and(|t| t.host && self.current_url() == Some(t.url.as_str()));
            for client in s.clients.values_mut() {
                if let Some(attachment) = client.tools.attached.get_mut(&tab) {
                    if let Some((token, expr)) = attachment.evaluations.pop_front() {
                        use std::sync::mpsc::TryRecvError;
                        let expr = match expr {
                            Inspection::Await(source, timeout)
                                if allowed && self.session.is_some() =>
                            {
                                let inspector = attachment.inspector.get_or_insert_with(|| {
                                    self.session.as_ref().unwrap().attach_inspector()
                                });
                                let rx = inspector.command(source);
                                Inspection::Pending(rx, Instant::now() + timeout)
                            }
                            Inspection::Pending(rx, deadline) if allowed => match rx.try_recv() {
                                Ok(value) => Inspection::Settled(value),
                                Err(TryRecvError::Empty) if Instant::now() < deadline => {
                                    Inspection::Pending(rx, deadline)
                                }
                                Err(_) => Inspection::Settled(
                                    r#"{"error":"Evaluation expired or page closed"}"#.into(),
                                ),
                            },
                            Inspection::Await(..) => {
                                Inspection::Settled(r#"{"error":"No live document"}"#.into())
                            }
                            other => other,
                        };
                        if allowed && matches!(expr, Inspection::Pending(..)) {
                            attachment.evaluations.push_back((token, expr));
                        } else {
                            jobs.push((client.queue.clone(), token, expr, allowed));
                        }
                    }
                }
                if !client.inspects(tab) {
                    continue;
                }
                if let Some((token, expr)) = client.tools.evaluations.pop_front() {
                    jobs.push((client.queue.clone(), token, expr, allowed));
                }
            }
        }
        let dirty = !jobs.is_empty();
        for (queue, token, expr, allowed) in jobs {
            let Some(q) = queue.upgrade() else { continue };
            let mut reply = json!({"type":"response","token":token});
            if !allowed {
                reply["error"] = json!("Inspected page changed")
            } else if let Inspection::Document(method, params) = expr {
                match document::inspect(self, &method, &params) {
                    Ok(value) => reply["value"] = value,
                    Err(error) => reply["error"] = json!(error),
                }
            } else {
                let output = match expr {
                    Inspection::Evaluate(expr) => self.console_eval(&format!(
                        "JSON.stringify({{value:(0,eval)({})}})",
                        json!(expr)
                    )),
                    Inspection::Settled(output) => {
                        // Adopt any DOM writes made during evaluation.
                        self.console_eval("void 0");
                        output
                    }
                    _ => unreachable!(),
                };
                match serde_json::from_str::<Value>(&output) {
                    Ok(obj) if obj["error"].is_string() => reply["error"] = obj["error"].clone(),
                    Ok(mut obj) if obj.is_object() => reply["value"] = obj["value"].take(),
                    _ => reply["error"] = json!(output),
                }
            }
            let _ = q.push(reply);
        }
        dirty
    }
}
