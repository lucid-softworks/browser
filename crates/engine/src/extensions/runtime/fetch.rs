//! Extension fetches use an independent, credential-free transport. Recheck
//! every redirect here, where the extension's current grants are available.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};

pub(super) fn resource(
    package: &Package,
    path: &str,
    remaining: &mut u64,
) -> Result<Value, String> {
    let mime = mime(path);
    Ok(
        json!({"body":STANDARD.encode(package.bytes(path,remaining)?),"headers":{"content-type":mime}}),
    )
}

#[derive(serde::Deserialize)]
struct Request {
    url: String,
    method: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
    redirect: String,
}
impl Request {
    fn run(mut self, broker: &Broker) -> Result<Value, String> {
        if !matches!(
            self.method.as_str(),
            "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS"
        ) || (self.body.is_some() && matches!(self.method.as_str(), "GET" | "HEAD"))
        {
            return Err("Unsupported request method or body".into());
        }
        validate_headers(&mut self.headers)?;
        if self.body.as_ref().is_some_and(|b| b.len() > 2796204) {
            return Err("Request exceeds 2 MiB".into());
        }
        let mut body = self
            .body
            .map(|s| STANDARD.decode(s))
            .transpose()
            .map_err(|_| "Invalid request body")?;
        if body.as_ref().is_some_and(|b| b.len() > 2097152) {
            return Err("Request exceeds 2 MiB".into());
        }
        let mut url = self.url;
        for hop in 0..=10 {
            url = tab_url(&json!(url))?;
            let parsed = wurl::Url::parse(&url).map_err(|_| "Invalid fetch URL")?;
            if !broker.permits(&parsed) {
                return Err("Missing host permission".into());
            }
            let response =
                net::extension_request(&url, &self.method, &self.headers, body.as_deref())?;
            let headers: std::collections::BTreeMap<_, _> = response.headers.into_iter().collect();
            if let Some(location) = headers
                .get("location")
                .filter(|_| matches!(response.status, 301 | 302 | 303 | 307 | 308))
            {
                match self.redirect.as_str() {
                    "error" => return Err("Redirect refused".into()),
                    "manual" => {
                        return Ok(json!({"url":url,"status":0,"type":"opaqueredirect","body":""}))
                    }
                    "follow" => {}
                    _ => return Err("Invalid redirect mode".into()),
                }
                let next = wurl::resolve(location, &url).ok_or("Invalid redirect")?;
                if wurl::Url::parse(&next)
                    .map_err(|_| "Invalid redirect")?
                    .origin()
                    != parsed.origin()
                {
                    self.headers.retain(|(name, _)| name != "authorization");
                }
                if (response.status == 303 && self.method != "HEAD")
                    || (matches!(response.status, 301 | 302) && self.method == "POST")
                {
                    self.method = "GET".into();
                    body = None;
                    self.headers
                        .retain(|(name, _)| !name.starts_with("content-"));
                }
                url = next;
                continue;
            }
            return Ok(
                json!({"status":response.status,"statusText":response.status_text,"url":url,"headers":headers,"redirected":hop>0,"body":STANDARD.encode(response.body)}),
            );
        }
        Err("Too many redirects".into())
    }
}
impl Broker {
    pub(super) fn start_fetch(
        self: &Arc<Self>,
        s: &mut State,
        id: u64,
        args: Value,
    ) -> Result<Value, String> {
        if s.fetches >= 8 {
            return Err("Too many concurrent extension requests".into());
        }
        let token = args["token"].clone();
        let request: Request = serde_json::from_value(args).map_err(|e| e.to_string())?;
        let broker = self.clone();
        let queue = s.clients[&id].queue.clone();
        std::thread::Builder::new()
            .name("extension-fetch".into())
            .spawn(move || {
                let result = request.run(&broker);
                broker.state.lock().unwrap().fetches -= 1;
                if let Some(q) = queue.upgrade() {
                    let event = match result {
                        Ok(value) => json!({"type":"response","token":token,"value":value}),
                        Err(error) => json!({"type":"response","token":token,"error":error}),
                    };
                    let _ = q.push(event);
                }
            })
            .map_err(|e| e.to_string())?;
        s.fetches += 1;
        Ok(Value::Null)
    }
}
pub(super) fn validate_headers(headers: &mut [(String, String)]) -> Result<(), String> {
    if headers.len() > 64 {
        return Err("Too many request headers".into());
    }
    for (name, value) in headers {
        name.make_ascii_lowercase();
        if name.is_empty()
            || name.len() > 128
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || name.starts_with("proxy-")
            || name.starts_with("sec-")
            || matches!(
                name.as_str(),
                "cookie"
                    | "cookie2"
                    | "host"
                    | "content-length"
                    | "origin"
                    | "referer"
                    | "connection"
                    | "transfer-encoding"
                    | "upgrade"
                    | "te"
                    | "trailer"
                    | "expect"
                    | "keep-alive"
                    | "accept-encoding"
            )
            || value.len() > 8192
            || value.chars().any(char::is_control)
        {
            return Err("Invalid or forbidden request header".into());
        }
    }
    Ok(())
}
fn mime(path: &str) -> &'static str {
    match path
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "wasm" => "application/wasm",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "css" => "text/css",
        "html" => "text/html",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    }
}
impl Broker {
    pub(in crate::extensions) fn redirect_resource(
        &self,
        tab: u64,
        path: &str,
    ) -> Result<net::Response, String> {
        if !self.web_accessible(path, Role::Content(tab, 0)) {
            return Err("Resource is not web accessible".into());
        }
        self.packaged_response(path)
    }
    pub(in crate::extensions) fn packaged_response(
        &self,
        path: &str,
    ) -> Result<net::Response, String> {
        let mut remaining = 16 * 1024 * 1024;
        let body = self.package.bytes(path, &mut remaining)?;
        let content_type = mime(path).to_owned();
        Ok(net::Response {
            status: 200,
            status_text: "OK".into(),
            headers: vec![("content-type".into(), content_type.clone())],
            body,
            content_type,
            final_url: format!("chrome-extension://{}/{path}", self.package.id),
        })
    }
}

impl Broker {
    pub(in crate::extensions) fn socket_connector(
        self: &Arc<Self>,
    ) -> crate::resources::WsConnector {
        let broker = self.clone();
        Arc::new(move |url, id, events| {
            let socket = wurl::Url::parse(&url).map_err(|_| "Invalid socket URL")?;
            let scheme = match socket.scheme() {
                "ws" => "http",
                "wss" => "https",
                _ => return Err("Expected ws or wss".into()),
            };
            let url = socket.href();
            if !socket.username().is_empty() || !socket.password().is_empty() || url.contains('#') {
                return Err("Invalid socket credentials or fragment".into());
            }
            let target =
                wurl::Url::parse(&format!("{scheme}:{}", &url[socket.scheme().len() + 1..]))
                    .map_err(|_| "Invalid socket origin")?;
            if !broker.permits(&target) {
                return Err("Missing socket host permission".into());
            }
            if broker.proxy.route(&target.href())?.is_some() {
                return Err("Proxied WebSockets unavailable".into());
            }
            let mut s = broker.state.lock().unwrap();
            if s.sockets >= 8 {
                return Err("Extension socket limit reached".into());
            }
            let (send, recv) = std::sync::mpsc::channel();
            let owner = Arc::downgrade(&broker);
            let extension = broker.package.id.clone();
            std::thread::Builder::new()
                .name("extension-websocket".into())
                .spawn(move || {
                    net::extension_socket(url, id, events, recv, &extension, || {
                        owner.upgrade().is_some_and(|b| b.permits(&target))
                    });
                    if let Some(b) = owner.upgrade() {
                        b.state.lock().unwrap().sockets -= 1
                    }
                })
                .map_err(|e| e.to_string())?;
            s.sockets += 1;
            Ok(send)
        })
    }
}
