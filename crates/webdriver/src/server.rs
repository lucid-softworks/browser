//! The W3C WebDriver server: a tiny blocking HTTP/1.1 server plus the command dispatcher.
//!
//! Concurrency model: each `Engine` (and its V8 isolate) is single-threaded, so we serialize all
//! work behind one mutex-guarded [`Sessions`] map and process one HTTP request per connection. This
//! is plenty for a single WebDriver client (`wptrunner` drives one session at a time).

mod keyboard;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;

use crate::json::{obj, parse, Json};

mod bidi;

mod shadow;

/// The W3C web element identifier key. Every element reference is a single-key object using it.
const ELEMENT_KEY: &str = "element-6066-11e4-a52e-4f735466cecf";
const FRAME_KEY: &str = "frame-075b-4da1-b6ba-e579c2d3230a";
const WINDOW_KEY: &str = "window-fcc6-11e5-b4f8-330a88ab9d7f";

/// A parked (non-current) window: its engine and last-loaded URL, set aside while another window is
/// current. Switching windows swaps one of these into the [`Session`]'s current `engine`/`url`.
struct ParkedWindow {
    rect: WindowRect,
    engine: engine::Engine,
    document_id: uuid::Uuid,
    url: String,
    history: Vec<engine::HistoryEntry>,
    history_index: usize,
}

/// A driven browser session. The engine has one V8 isolate per *window*, and WebDriver is
/// inherently multi-window (wptrunner opens a separate window per test), so a session holds the
/// current window inline (`engine`/`url` — kept as fields so every command operates on the current
/// window unchanged) plus any number of `parked` background windows. `order` tracks all live window
/// handles in creation order, for `Get Window Handles` and for promoting a survivor on close.
struct Session {
    engine: engine::Engine,
    document_id: uuid::Uuid,
    url: String,
    /// Top-level navigation entries for the current window.
    history: Vec<engine::HistoryEntry>,
    /// Index of the active entry in `history`.
    history_index: usize,
    keyboard: keyboard::Keyboard,
    rect: WindowRect,
    scale: f32,
    /// Handle of the current window (the one `engine`/`url` belong to).
    handle: String,
    /// Background windows, keyed by handle.
    parked: HashMap<String, ParkedWindow>,
    /// All live window handles (current + parked) in creation order.
    order: Vec<String>,
    /// Next window-handle ordinal.
    next_window: u64,
    timeouts: Timeouts,
    page_load_strategy: &'static str,
    /// Live child realm generations, outermost first. An empty path selects the window.
    frames: Vec<u64>,
    closed_window: bool,
    bidi: Option<bidi::Endpoint>,
}

/// Layout needs a font even for pages containing only colored boxes. Headless hosts
/// may have no fonts at the standard paths, so reuse the desktop shell's bundled face.
fn window_engine(width: u32, height: u32, scale: f32) -> Result<engine::Engine, WdError> {
    let mut engine = engine::Engine::new();
    if !engine.ensure_default_font(include_bytes!("../../desktop/assets/Inter-Regular.ttf")) {
        return Err(WdError::new(
            500,
            "session not created",
            "No usable page font",
        ));
    }
    // The server pumps live ticks like the desktop shell. Do not advance
    // delayed page timers on the virtual clock during navigation.
    engine.defer_startup_tasks();
    engine.track_history(0, 1);
    engine.set_viewport(width, height, scale);
    engine.load_url("about:blank");
    for _ in 0..5 {
        engine.tick();
    }
    Ok(engine)
}

impl Session {
    fn eval(&mut self, source: &str) -> Result<String, WdError> {
        match self.frames.last() {
            Some(&generation) => self
                .engine
                .webdriver_frame_eval(generation, source)
                .ok_or_else(WdError::no_such_window),
            None => Ok(self.engine.console_eval(source)),
        }
    }

    // Every document and child realm has its own element table starting at zero.
    fn local_handle<'a>(&self, id: &'a str) -> Result<&'a str, WdError> {
        let id = id
            .strip_prefix(&format!("{}-", self.document_id))
            .ok_or_else(WdError::no_such_element)?;
        let local = match self.frames.last() {
            Some(frame) => id
                .strip_prefix(&format!("{frame}-"))
                .ok_or_else(WdError::no_such_element)?,
            None => id,
        };
        if local.is_empty() || !local.bytes().all(|b| b.is_ascii_digit()) {
            return Err(WdError::no_such_element());
        }
        Ok(local)
    }

    fn script_reference(&self, key: &str, id: &Json) -> Result<u64, WdError> {
        use engine::WebDriverShadow::*;
        let id = id
            .as_str()
            .ok_or_else(|| WdError::invalid_argument("expected a string reference"))?;
        let local = || self.local_handle(id).ok().and_then(|v| v.parse().ok());
        let command = match key {
            ELEMENT_KEY => ElementArgument(local().ok_or_else(WdError::no_such_element)?),
            shadow::SHADOW_KEY => {
                RootArgument(id.strip_prefix("shadow-").and_then(|v| v.parse().ok()))
            }
            FRAME_KEY => ContextArgument {
                handle: local()
                    .ok_or_else(|| WdError::new(404, "no such frame", "Unknown frame"))?,
                frame: true,
            },
            WINDOW_KEY => ContextArgument {
                handle: local().ok_or_else(WdError::no_such_window)?,
                frame: false,
            },
            _ => unreachable!(),
        };
        shadow::resolve(self, command)
    }

    fn map_elements(&self, value: &mut Json, outgoing: bool) -> Result<(), WdError> {
        match value {
            Json::Obj(o) => {
                if outgoing {
                    if o.len() == 1 {
                        for key in [ELEMENT_KEY, FRAME_KEY, WINDOW_KEY] {
                            if let Some(Json::Str(id)) = o.get_mut(key) {
                                *id = match self.frames.last() {
                                    Some(frame) => format!("{}-{frame}-{id}", self.document_id),
                                    None => format!("{}-{id}", self.document_id),
                                };
                                return Ok(());
                            }
                        }
                    }
                } else {
                    // A reference takes precedence over other object keys. Resolve it in
                    // the selected realm before evaluating any of the caller's script.
                    for key in [ELEMENT_KEY, shadow::SHADOW_KEY, FRAME_KEY, WINDOW_KEY] {
                        if let Some(id) = o.get(key) {
                            let handle = self.script_reference(key, id)?;
                            *value = obj(vec![(ELEMENT_KEY, Json::Str(handle.to_string()))]);
                            return Ok(());
                        }
                    }
                }
                for v in o.values_mut() {
                    self.map_elements(v, outgoing)?;
                }
            }
            Json::Arr(a) => {
                for v in a {
                    self.map_elements(v, outgoing)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn script_args(&self, args: &mut [Json]) -> Result<String, WdError> {
        if self.engine.script_execution_stopped() {
            return Err(WdError::script_timeout());
        }
        shadow::resolve(self, engine::WebDriverShadow::PrepareScript)?;
        for arg in args.iter_mut() {
            self.map_elements(arg, false)?;
        }
        Ok(build_args_js(args))
    }

    fn output(&self, mut value: Json) -> WdResult {
        self.map_elements(&mut value, true)?;
        Ok(value)
    }

    fn record_navigation(&mut self, url: String, replace: bool) {
        if replace {
            self.history[self.history_index] = engine::HistoryEntry::new(url.clone());
        } else {
            self.history.truncate(self.history_index + 1);
            self.history[self.history_index].scroll = self.engine.history_scroll();
            self.history.push(engine::HistoryEntry::new(url.clone()));
            self.history_index += 1;
        }
        self.url = url;
    }

    /// Create a fresh background window at `about:blank` and return its handle. Does not switch to
    /// it (the W3C `New Window` command leaves the current window unchanged).
    fn new_window(&mut self) -> Result<String, WdError> {
        let engine = window_engine(self.rect.width, self.rect.height, self.scale)?;
        engine.set_window_position(self.rect.x, self.rect.y);
        let handle = format!("window-{}", self.next_window);
        self.next_window += 1;
        self.parked.insert(
            handle.clone(),
            ParkedWindow {
                rect: self.rect,
                engine,
                document_id: uuid::Uuid::new_v4(),
                url: "about:blank".to_string(),
                history: vec![engine::HistoryEntry::new("about:blank".to_string())],
                history_index: 0,
            },
        );
        self.order.push(handle.clone());
        Ok(handle)
    }

    /// Make `target` the current window, parking the previously-current one. `Err` if no such window.
    fn switch_to(&mut self, target: &str) -> Result<(), WdError> {
        if self.handle == target {
            self.frames.clear();
            self.closed_window = false;
            return Ok(());
        }
        let park = self
            .parked
            .remove(target)
            .ok_or_else(WdError::no_such_window)?;
        self.frames.clear();
        self.closed_window = false;
        let prev_engine = std::mem::replace(&mut self.engine, park.engine);
        let prev_url = std::mem::replace(&mut self.url, park.url);
        let prev_history = std::mem::replace(&mut self.history, park.history);
        let prev_history_index = std::mem::replace(&mut self.history_index, park.history_index);
        self.parked.insert(
            std::mem::replace(&mut self.handle, target.to_string()),
            ParkedWindow {
                rect: std::mem::replace(&mut self.rect, park.rect),
                engine: prev_engine,
                document_id: std::mem::replace(&mut self.document_id, park.document_id),
                url: prev_url,
                history: prev_history,
                history_index: prev_history_index,
            },
        );
        Ok(())
    }

    /// Close the current window and switch to a surviving window (the most recently created).
    /// Returns the remaining handles. If it was the last window, the session is left empty.
    fn close_current(&mut self) -> Vec<String> {
        self.closed_window = true;
        self.frames.clear();
        self.order.retain(|h| h != &self.handle);
        if let Some(next) = self.order.last().cloned() {
            if let Some(park) = self.parked.remove(&next) {
                self.rect = park.rect;
                self.engine = park.engine; // drops the closed window's engine
                self.document_id = park.document_id;
                self.url = park.url;
                self.history = park.history;
                self.history_index = park.history_index;
                self.handle = next;
            }
        }
        self.order.clone()
    }
}

/// All live sessions, keyed by session id. Guarded by a mutex so the (single-threaded) engines are
/// only ever touched by one request at a time.
#[derive(Default)]
struct Sessions {
    address: Option<std::net::SocketAddr>,
    map: HashMap<String, Session>,
}

mod capabilities;

/// A WebDriver protocol error: maps to an HTTP status + a JSON error body.
#[derive(Debug)]
struct WdError {
    status: u16,
    code: &'static str,
    message: String,
}

impl WdError {
    fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        WdError {
            status,
            code,
            message: message.into(),
        }
    }
    fn invalid_session(id: &str) -> Self {
        WdError::new(
            404,
            "invalid session id",
            format!("No session with id {id}"),
        )
    }
    fn no_such_element() -> Self {
        WdError::new(404, "no such element", "Element not found")
    }
    fn no_such_window() -> Self {
        WdError::new(404, "no such window", "No window with that handle")
    }
    fn invalid_argument(msg: impl Into<String>) -> Self {
        WdError::new(400, "invalid argument", msg)
    }
    fn no_such_cookie() -> Self {
        WdError::new(404, "no such cookie", "no such cookie")
    }
    fn javascript_error(msg: impl Into<String>) -> Self {
        WdError::new(500, "javascript error", msg)
    }
    fn unknown_command() -> Self {
        WdError::new(404, "unknown command", "Unknown command")
    }
    fn script_timeout() -> Self {
        WdError::new(500, "script timeout", "Script timed out")
    }
}

type WdResult = Result<Json, WdError>;

/// Run the WebDriver server, blocking forever, listening on `127.0.0.1:port`.
pub fn run(port: u16) -> std::io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let actual = listener.local_addr()?.port();
    eprintln!("webdriver listening on http://127.0.0.1:{actual}");
    serve(listener)
}

/// Serve on an already-bound listener (used by tests with an ephemeral port).
///
/// Keep all engines and command handling on this thread. Only socket acceptance
/// blocks on a helper thread, so timers and completed fetches can advance while
/// a client is idle. A rendezvous channel leaves queued connections to the OS.
pub fn serve(listener: TcpListener) -> std::io::Result<()> {
    let address = listener.local_addr()?;
    let (tx, rx) = mpsc::sync_channel(0);
    std::thread::Builder::new()
        .name("webdriver-accept".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                if tx.send(stream).is_err() {
                    break;
                }
            }
        })?;
    let mut sessions = Mutex::new(Sessions {
        address: Some(address),
        ..Sessions::default()
    });
    let interval = Duration::from_millis(16);
    let mut next_tick = Instant::now();
    loop {
        let active = &mut sessions.get_mut().unwrap().map;
        let stream = if active.is_empty() {
            let Ok(stream) = rx.recv() else { break };
            stream
        } else {
            if Instant::now() >= next_tick {
                // Rendering already consumes part of the frame interval.
                // Still check the request channel after every frame.
                next_tick = Instant::now() + interval;
                for session in active.values_mut() {
                    if let Some(endpoint) = &mut session.bidi {
                        endpoint.poll();
                    }
                    if !session.engine.script_execution_stopped() {
                        session.engine.tick();
                    }
                }
            }
            match rx.recv_timeout(next_tick.saturating_duration_since(Instant::now())) {
                Ok(stream) => stream,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        };
        let _ = handle_connection(stream, &sessions);
    }
    Ok(())
}

/// Read and parse one HTTP request, dispatch it, and write the JSON response.
fn handle_connection(mut stream: TcpStream, sessions: &Mutex<Sessions>) -> std::io::Result<()> {
    let result = match read_request(&mut stream)? {
        Some(Request::Http { method, path, body }) => dispatch(&method, &path, &body, sessions),
        Some(Request::Upgrade { path, headers }) => {
            let mut sessions = sessions.lock().unwrap();
            let endpoint = path
                .strip_prefix("/session/")
                .and_then(|id| sessions.map.get_mut(id))
                .and_then(|session| session.bidi.as_mut());
            return match endpoint {
                Some(endpoint) => endpoint.accept(stream, &headers),
                None => write_response(&mut stream, 404, "Not Found", "{}"),
            };
        }
        None => return Ok(()),
    };
    match result {
        Ok(value) => {
            let payload = obj(vec![("value", value)]).to_string();
            write_response(&mut stream, 200, "OK", &payload)
        }
        Err(e) => {
            let payload = obj(vec![(
                "value",
                obj(vec![
                    ("error", Json::Str(e.code.to_string())),
                    ("message", Json::Str(e.message)),
                    ("stacktrace", Json::Str(String::new())),
                ]),
            )])
            .to_string();
            let reason = match e.status {
                400 => "Bad Request",
                404 => "Not Found",
                500 => "Internal Server Error",
                _ => "Error",
            };
            write_response(&mut stream, e.status, reason, &payload)
        }
    }
}

enum Request {
    Http {
        method: String,
        path: String,
        body: String,
    },
    Upgrade {
        path: String,
        headers: Vec<u8>,
    },
}

/// Read an HTTP request: the request line, headers, and (Content-Length-delimited) body.
fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<Request>> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    // Read until we have the full headers (\r\n\r\n).
    let header_end = loop {
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            break pos;
        }
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.len() > 64 * 1024 * 1024 {
            return Ok(None);
        }
    };

    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("/").to_string();

    let mut content_length = 0usize;
    for line in lines {
        if let Some((name, v)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("upgrade") && v.trim().eq_ignore_ascii_case("websocket") {
                return Ok(Some(Request::Upgrade { path, headers: buf }));
            }
            if name.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }

    let body_start = header_end + 4;
    let mut body = buf[body_start..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_length);
    let body = String::from_utf8_lossy(&body).to_string();
    Ok(Some(Request::Http { method, path, body }))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Write an HTTP/1.1 response with a JSON body (`Connection: close`).
fn write_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    body: &str,
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-cache\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()
}

/// Route a request to its command handler. Path segments after `/session/{id}/` select the command.
fn dispatch(method: &str, path: &str, body: &str, sessions: &Mutex<Sessions>) -> WdResult {
    let path = path.split(['?', '#']).next().unwrap_or(path);
    let segs: Vec<&str> = path
        .trim_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();

    match (method, segs.as_slice()) {
        ("GET", ["status"]) => Ok(obj(vec![
            ("ready", Json::Bool(true)),
            ("message", Json::Str("ok".to_string())),
        ])),
        ("POST", ["session"]) => new_session(body, sessions),
        ("DELETE", ["session", id]) => delete_session(id, sessions),

        ("POST", ["session", id, "url"]) => navigate(id, body, sessions),
        ("GET", ["session", id, "url"]) => get_url(id, sessions),
        ("GET", ["session", id, "title"]) => get_title(id, sessions),
        ("GET", ["session", id, "source"]) => get_source(id, sessions),
        ("POST", ["session", id, "refresh"]) => refresh(id, sessions),
        ("POST", ["session", id, "back"]) => traverse_history(id, -1, sessions),
        ("POST", ["session", id, "forward"]) => traverse_history(id, 1, sessions),

        ("POST", ["session", id, "execute", "sync"]) => execute_sync(id, body, sessions),
        ("POST", ["session", id, "execute", "async"]) => execute_async(id, body, sessions),

        ("GET", ["session", id, "element", eid, "shadow"]) => {
            with_session(id, sessions, |s| shadow::get(s, eid))
        }
        ("POST", ["session", id, "shadow", root, "element"]) => {
            with_session(id, sessions, |s| shadow::find(s, root, body))
        }
        ("POST", ["session", id, "element"]) => find_elements(id, body, sessions, false),
        ("POST", ["session", id, "elements"]) => find_elements(id, body, sessions, true),
        ("GET", ["session", id, "element", eid, "text"]) => element_text(id, eid, sessions),
        ("GET", ["session", id, "element", eid, "attribute", name]) => {
            element_attribute(id, eid, name, sessions)
        }
        ("GET", ["session", id, "element", eid, "property", name]) => {
            element_property(id, eid, name, sessions)
        }
        ("GET", ["session", id, "element", eid, "css", prop]) => {
            element_css(id, eid, prop, sessions)
        }
        ("GET", ["session", id, "element", eid, "name"]) => element_name(id, eid, sessions),
        ("GET", ["session", id, "element", eid, "rect"]) => element_rect(id, eid, sessions),
        ("POST", ["session", id, "element", eid, "clear"]) => element_clear(id, eid, sessions),
        ("POST", ["session", id, "element", eid, "click"]) => element_click(id, eid, sessions),
        ("POST", ["session", id, "element", eid, "value"]) => {
            element_value(id, eid, body, sessions)
        }
        ("GET", ["session", id, "element", eid, "screenshot"]) => {
            element_screenshot(id, eid, sessions)
        }

        ("GET", ["session", id, "screenshot"]) => screenshot(id, sessions),

        ("GET", ["session", id, "window", "rect"]) => window_rect(id, sessions),
        ("POST", ["session", id, "window", "rect"]) => set_window_rect(id, body, sessions),
        ("GET", ["session", id, "window", "handles"]) => window_handles(id, sessions),
        ("POST", ["session", id, "window", "new"]) => new_window_cmd(id, body, sessions),
        ("GET", ["session", id, "window"]) => get_window_handle(id, sessions),
        ("POST", ["session", id, "window"]) => switch_window(id, body, sessions),
        ("DELETE", ["session", id, "window"]) => close_window(id, sessions),

        ("POST", ["session", id, "timeouts"]) => set_timeouts(id, body, sessions),
        ("GET", ["session", id, "timeouts"]) => get_timeouts(id, sessions),

        ("POST", ["session", id, "actions"]) => perform_actions(id, body, sessions),
        ("DELETE", ["session", id, "actions"]) => with_session(id, sessions, |s| {
            s.keyboard.release(&mut s.engine);
            Ok(Json::Null)
        }),

        ("POST", ["session", id, "frame"]) => switch_frame(id, body, sessions),
        ("POST", ["session", id, "frame", "parent"]) => with_session(id, sessions, |s| {
            if s.closed_window {
                return Err(WdError::no_such_window());
            }
            s.frames.pop();
            Ok(Json::Null)
        }),

        // Cookies: delegate to the shared net jar so document.cookie <-> WD cookies are consistent.
        ("GET", ["session", id, "cookie"]) => get_all_cookies_cmd(id, sessions),
        ("GET", ["session", id, "cookie", name]) => get_named_cookie_cmd(id, name, sessions),
        ("POST", ["session", id, "cookie"]) => add_cookie_cmd(id, body, sessions),
        ("DELETE", ["session", id, "cookie"]) => delete_all_cookies_cmd(id, sessions),
        ("DELETE", ["session", id, "cookie", name]) => delete_named_cookie_cmd(id, name, sessions),

        _ => Err(WdError::unknown_command()),
    }
}

fn switch_frame(id: &str, body: &str, sessions: &Mutex<Sessions>) -> WdResult {
    use engine::{WebDriverFrame as Frame, WebDriverFrameError as Error};
    let parsed = parse(body).unwrap_or(Json::Null);
    let id_value = parsed
        .get("id")
        .ok_or_else(|| WdError::invalid_argument("missing frame id"))?;
    with_session(id, sessions, |s| {
        if s.closed_window {
            return Err(WdError::no_such_window());
        }
        let target = match id_value {
            Json::Null => {
                s.frames.clear();
                return Ok(Json::Null);
            }
            Json::Num(n) if n.fract() == 0. && (0.0..=65535.0).contains(n) => {
                Frame::Index(*n as u16)
            }
            Json::Obj(o) => {
                let eid = o
                    .get(ELEMENT_KEY)
                    .and_then(Json::as_str)
                    .ok_or_else(|| WdError::invalid_argument("expected frame element"))?;
                Frame::Element(s.local_handle(eid).ok().and_then(|v| v.parse().ok()))
            }
            _ => {
                return Err(WdError::invalid_argument(
                    "expected null, frame index or element",
                ))
            }
        };
        let child = s
            .engine
            .webdriver_frame(s.frames.last().copied(), target)
            .map_err(|err| match err {
                Error::NoSuchWindow => WdError::no_such_window(),
                Error::NoSuchFrame => WdError::new(404, "no such frame", "Frame not found"),
                Error::NoSuchElement => WdError::no_such_element(),
                Error::StaleElement => {
                    WdError::new(404, "stale element reference", "Frame element is detached")
                }
            })?;
        s.frames.push(child);
        Ok(Json::Null)
    })
}

/// Run `f` with the named session locked, mapping a missing id to `invalid session id`.
fn with_session<T>(
    id: &str,
    sessions: &Mutex<Sessions>,
    f: impl FnOnce(&mut Session) -> Result<T, WdError>,
) -> Result<T, WdError> {
    let mut guard = sessions.lock().unwrap();
    let session = guard
        .map
        .get_mut(id)
        .ok_or_else(|| WdError::invalid_session(id))?;
    settle_navigation(session)?;
    let result = f(session)?;
    settle_navigation(session)?;
    Ok(result)
}

/// Complete page-requested navigations after event handlers return, preserving driver history.
fn settle_navigation(session: &mut Session) -> Result<(), WdError> {
    // Bound script redirect chains; each document also has its own execution deadline.
    for _ in 0..5 {
        for (url, replace) in session.engine.take_history_changes() {
            session.record_navigation(url, replace);
        }
        if let Some(url) = session.engine.take_new_tab_request() {
            let handle = session.new_window()?;
            let tab = session.parked.get_mut(&handle).unwrap();
            tab.history[0].url = url.clone();
            tab.url = url;
            tab.engine.load_url(&tab.url);
        }
        let Some((url, replace, body)) = session.engine.take_navigation_with_body() else {
            break;
        };
        let same_document =
            body.is_none() && engine::Engine::is_fragment_navigation(&session.url, &url);
        session.record_navigation(url.clone(), replace);
        if !same_document {
            load_and_wait_with_body(session, &url, body.as_deref())?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------------------------

fn new_session(body: &str, sessions: &Mutex<Sessions>) -> WdResult {
    let parsed = parse(body).ok_or_else(|| WdError::invalid_argument("invalid session request"))?;
    let caps = capabilities::negotiate(&parsed)?;
    let (width, height) = caps.window;
    let timeouts = caps.timeouts;
    let bidi = caps.bidi.then(bidi::Endpoint::default);
    let scale = 1.0f32;
    let engine = window_engine(width, height, scale)?;

    let id = uuid::Uuid::new_v4().to_string();
    let handle = "window-0".to_string();
    let session = Session {
        engine,
        document_id: uuid::Uuid::new_v4(),
        url: "about:blank".to_string(),
        history: vec![engine::HistoryEntry::new("about:blank".to_string())],
        history_index: 0,
        keyboard: keyboard::Keyboard::default(),
        rect: WindowRect {
            x: 0,
            y: 0,
            width,
            height,
        },
        scale,
        handle: handle.clone(),
        parked: HashMap::new(),
        order: vec![handle],
        next_window: 1,
        timeouts,
        page_load_strategy: caps.strategy,
        frames: Vec::new(),
        closed_window: false,
        bidi,
    };
    let mut returned_caps = vec![
        ("browserName", Json::Str(browser_identity::NAME.to_string())),
        (
            "browserVersion",
            Json::Str(browser_identity::VERSION.to_string()),
        ),
        ("platformName", Json::Str(std::env::consts::OS.to_string())),
        ("timeouts", timeouts.json()),
        ("acceptInsecureCerts", Json::Bool(caps.insecure)),
        (
            "userAgent",
            Json::Str(browser_identity::user_agent().into()),
        ),
        ("pageLoadStrategy", Json::Str(caps.strategy.into())),
        ("strictFileInteractability", Json::Bool(caps.strict_files)),
        ("unhandledPromptBehavior", caps.prompts),
        ("setWindowRect", Json::Bool(true)),
        ("proxy", obj(vec![])),
    ];
    let mut sessions = sessions.lock().unwrap();
    if session.bidi.is_some() {
        let address = sessions
            .address
            .ok_or_else(|| WdError::new(500, "session not created", "Missing WebDriver address"))?;
        returned_caps.push((
            "webSocketUrl",
            Json::Str(format!("ws://{address}/session/{id}")),
        ));
    }
    sessions.map.insert(id.clone(), session);

    Ok(obj(vec![
        ("sessionId", Json::Str(id)),
        ("capabilities", obj(returned_caps)),
    ]))
}

/// Extract a `{width,height}` from a capabilities object, accepting a couple of common shapes.
fn window_size_from_caps(caps: &Json) -> Option<(u32, u32)> {
    // `goog:chromeOptions.windowSize` style "WxH", or an explicit window rect.
    if let Some(rect) = caps.get("windowRect").or_else(|| caps.get("window")) {
        let w = rect.get("width").and_then(|v| v.as_f64());
        let h = rect.get("height").and_then(|v| v.as_f64());
        if let (Some(w), Some(h)) = (w, h) {
            return Some((w as u32, h as u32));
        }
    }
    None
}

fn delete_session(id: &str, sessions: &Mutex<Sessions>) -> WdResult {
    let mut guard = sessions.lock().unwrap();
    // Idempotent: deleting an unknown session is not an error per spec.
    guard.map.remove(id);
    Ok(Json::Null)
}

// ---------------------------------------------------------------------------------------------
// Cookies (wired to net's shared jar so they are visible to document.cookie)
// ---------------------------------------------------------------------------------------------

fn get_all_cookies_cmd(id: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |_| {
        let cookies = net::get_all_cookies();
        let arr: Vec<Json> = cookies
            .into_iter()
            .map(|c| {
                let mut m = vec![
                    ("name", Json::Str(c.name)),
                    ("value", Json::Str(c.value)),
                    ("domain", Json::Str(c.domain)),
                    ("path", Json::Str(c.path)),
                    ("secure", Json::Bool(c.secure)),
                    ("httpOnly", Json::Bool(c.http_only)),
                    ("sameSite", Json::Str(c.same_site)),
                ];
                if let Some(exp) = c.expiry {
                    m.push(("expiry", Json::Num(exp as f64)));
                }
                obj(m)
            })
            .collect();
        Ok(Json::Arr(arr))
    })
}

fn get_named_cookie_cmd(id: &str, name: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |_| {
        let cookies = net::get_all_cookies();
        if let Some(c) = cookies.into_iter().find(|c| c.name == name) {
            let mut m = vec![
                ("name", Json::Str(c.name)),
                ("value", Json::Str(c.value)),
                ("domain", Json::Str(c.domain)),
                ("path", Json::Str(c.path)),
                ("secure", Json::Bool(c.secure)),
                ("httpOnly", Json::Bool(c.http_only)),
                ("sameSite", Json::Str(c.same_site)),
            ];
            if let Some(exp) = c.expiry {
                m.push(("expiry", Json::Num(exp as f64)));
            }
            Ok(obj(m))
        } else {
            Err(WdError::no_such_cookie())
        }
    })
}

fn add_cookie_cmd(id: &str, body: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |sess| {
        let parsed = parse(body).unwrap_or(Json::Null);
        let cookie = parsed.get("cookie").unwrap_or(&parsed);
        let name = cookie
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let value = cookie
            .get("value")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if name.is_empty() {
            return Err(WdError::invalid_argument("cookie name required"));
        }
        let domain = cookie.get("domain").and_then(|v| v.as_str());
        let path = cookie.get("path").and_then(|v| v.as_str());
        let secure = cookie
            .get("secure")
            .and_then(|v| match v {
                crate::json::Json::Bool(b) => Some(*b),
                _ => None,
            })
            .unwrap_or(false);
        let http_only = cookie
            .get("httpOnly")
            .and_then(|v| match v {
                crate::json::Json::Bool(b) => Some(*b),
                _ => None,
            })
            .unwrap_or(false);

        // Build a Set-Cookie-like string and store against the current page URL (or a synthesized one).
        // Use the session's current url as the request context for domain/path rules.
        let url = if sess.url.is_empty() {
            "https://web-platform.test/"
        } else {
            &sess.url
        };
        let mut s = format!("{}={}", name, value);
        if let Some(d) = domain {
            s.push_str(&format!("; Domain={}", d));
        }
        if let Some(p) = path {
            s.push_str(&format!("; Path={}", p));
        }
        if secure {
            s.push_str("; Secure");
        }
        if http_only {
            s.push_str("; HttpOnly");
        }
        // expiry (seconds since epoch) -> Max-Age or Expires would be more work; ignore for now.
        // WebDriver "Add Cookie" behaves like a Set-Cookie header (may set Secure/HttpOnly).
        let _ = net::set_cookie_from_http(url, &s);
        Ok(Json::Null)
    })
}

fn delete_all_cookies_cmd(id: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |_| {
        net::clear_cookies();
        Ok(Json::Null)
    })
}

fn delete_named_cookie_cmd(id: &str, name: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |_| {
        net::delete_cookie(name);
        Ok(Json::Null)
    })
}

// ---------------------------------------------------------------------------------------------
// Navigation
// ---------------------------------------------------------------------------------------------

fn navigate(id: &str, body: &str, sessions: &Mutex<Sessions>) -> WdResult {
    let parsed = parse(body).unwrap_or(Json::Null);
    let url = parsed
        .get("url")
        .and_then(|v| v.as_str())
        .ok_or_else(|| WdError::invalid_argument("missing url"))?
        .to_string();

    with_session(id, sessions, |s| {
        s.record_navigation(url.clone(), false);
        load_and_wait(s, &url)?;
        Ok(Json::Null)
    })
}

/// Load a top-level document and wait for its initial event-loop work to settle.
fn load_and_wait(session: &mut Session, url: &str) -> Result<(), WdError> {
    load_and_wait_with_body(session, url, None)
}
fn load_and_wait_with_body(
    session: &mut Session,
    url: &str,
    body: Option<&str>,
) -> Result<(), WdError> {
    session.frames.clear();
    session.document_id = uuid::Uuid::new_v4();
    let start = Instant::now();
    let timeout = session.timeouts.page_load.unwrap_or(Duration::MAX);
    let deadline = session
        .timeouts
        .page_load
        .filter(|_| session.page_load_strategy != "none")
        .and_then(|t| start.checked_add(t));
    session
        .engine
        .track_history(session.history_index, session.history.len());
    session.engine.load_form_until(url, deadline, body);
    while session.page_load_strategy != "none"
        && start.elapsed() < timeout
        && !session.engine.script_execution_stopped()
    {
        session.engine.tick();
        let ready = session.engine.document_ready_state();
        if matches!(ready.as_deref(), None | Some("complete"))
            || (session.page_load_strategy == "eager" && ready.as_deref() == Some("interactive"))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    // HTTP redirects belong to the current history entry, rather than adding another entry.
    if let Some(url) = session.engine.current_url() {
        session.url = url.to_owned();
        session.history[session.history_index].url = session.url.clone();
    }
    if session.page_load_strategy != "none" && start.elapsed() >= timeout {
        return Err(WdError::new(500, "timeout", "Page load timed out"));
    }
    if session.page_load_strategy == "normal" {
        settle_initial_content(&mut session.engine, start, timeout);
    }
    Ok(())
}

fn settle_initial_content(engine: &mut engine::Engine, start: Instant, timeout: Duration) {
    // The server pumps frames between commands. Once a complete document
    // has content, leave subsequent animation frames to that loop.
    // Empty app shells still get startup turns, including initially idle
    // turns while a timer or network request is pending.
    for turn in 1.. {
        if engine.has_layout_content()
            || engine.script_execution_stopped()
            || start.elapsed() >= timeout
        {
            break;
        }
        let active = engine.tick();
        if turn >= 10 && !active {
            break;
        }
    }
}

fn traverse_history(id: &str, delta: isize, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |s| {
        let next = s.history_index.saturating_add_signed(delta);
        if next >= s.history.len() || next == s.history_index {
            return Ok(Json::Null);
        }
        s.history[s.history_index].scroll = s.engine.history_scroll();
        s.history_index = next;
        let url = s.history[next].url.clone();
        s.url = url.clone();
        if !s.engine.traverse_history_entry(&url, delta) {
            load_and_wait(s, &url)?;
            s.engine.restore_history_scroll(s.history[next].scroll);
            s.engine.render();
        }
        Ok(Json::Null)
    })
}

fn get_url(id: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |s| {
        // Prefer the live document URL; fall back to the last requested URL.
        let live = s.engine.console_eval("location.href || document.URL");
        let url = if live.is_empty() || live == "undefined" || live == "(no live page)" {
            s.url.clone()
        } else {
            live
        };
        Ok(Json::Str(url))
    })
}

fn get_title(id: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |s| {
        Ok(Json::Str(s.engine.title().unwrap_or_default()))
    })
}

fn get_source(id: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |s| {
        let html = s.eval("document.documentElement.outerHTML")?;
        Ok(Json::Str(html))
    })
}

fn refresh(id: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |s| {
        let url = s.url.clone();
        load_and_wait(s, &url)?;
        Ok(Json::Null)
    })
}

// ---------------------------------------------------------------------------------------------
// Script execution
// ---------------------------------------------------------------------------------------------

/// Build a JS array literal of the (already JSON) argument values, with WebDriver element
/// references rewritten to `window.__wd_elements[<handle>]` so the live node is passed in.
fn build_args_js(args: &[Json]) -> String {
    let mut out = String::from("[");
    for (i, a) in args.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&arg_to_js(a));
    }
    out.push(']');
    out
}

/// Translate one argument value to a JS expression. Element references become a live-node lookup;
/// everything else is its JSON form (valid JS).
fn arg_to_js(a: &Json) -> String {
    if let Json::Obj(o) = a {
        if o.len() == 1 {
            if let Some(Json::Str(handle)) = o.get(ELEMENT_KEY) {
                if handle.chars().all(|c| c.is_ascii_digit()) {
                    return format!("(window.__wd_elements||[])[{handle}]");
                }
            }
        }
    }
    match a {
        Json::Arr(arr) => {
            let mut s = String::from("[");
            for (i, v) in arr.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                s.push_str(&arg_to_js(v));
            }
            s.push(']');
            s
        }
        Json::Obj(o) => {
            let mut s = String::from("{");
            for (i, (k, v)) in o.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                s.push_str(&Json::Str(k.clone()).to_string());
                s.push(':');
                s.push_str(&arg_to_js(v));
            }
            s.push('}');
            s
        }
        other => other.to_string(),
    }
}

fn execute_sync(id: &str, body: &str, sessions: &Mutex<Sessions>) -> WdResult {
    let parsed = parse(body).unwrap_or(Json::Null);
    let script = parsed
        .get("script")
        .and_then(|v| v.as_str())
        .ok_or_else(|| WdError::invalid_argument("missing script"))?
        .to_string();
    let mut args = parsed
        .get("args")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    with_session(id, sessions, |s| {
        let args_js = s.script_args(&mut args)?;
        // Run the user script as a function body, serialize the result to JSON.
        let wrapped = format!(
            "(function(){{ try {{ var __r = (function(){{ {script} \n}}).apply(null, {args_js}); return window.__wd_serialize(__r); }} catch(e) {{ return '__WD_ERR__' + (e && e.message ? e.message : String(e)); }} }})()"
        );
        let start = Instant::now();
        let raw = s.eval(&wrapped)?;
        if s.timeouts
            .script
            .is_some_and(|limit| start.elapsed() >= limit)
        {
            return Err(WdError::script_timeout());
        }
        // Apply pending scrolls and deliver postMessage (including WPT testdriver
        // replies). A tick can also paint an entire frame. The server loop pumps
        // subsequent tasks between requests, so leave later animation frames to it.
        s.engine.tick();
        s.output(decode_eval_result(&raw)?)
    })
}

fn execute_async(id: &str, body: &str, sessions: &Mutex<Sessions>) -> WdResult {
    let parsed = parse(body).unwrap_or(Json::Null);
    let script = parsed
        .get("script")
        .and_then(|v| v.as_str())
        .ok_or_else(|| WdError::invalid_argument("missing script"))?
        .to_string();
    let mut args = parsed
        .get("args")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    with_session(id, sessions, |s| {
        let head_args_js = s.script_args(&mut args)?;
        // Install the result holders + the resolver callback, then run the script with it appended.
        let setup = format!(
            r#"window.__wd_async_done = 0; window.__wd_async_result = null; window.__wd_async_err = null;
(function(){{
  var __cb = function(v){{ try {{ window.__wd_async_result = window.__wd_serialize(v); }} catch(e){{ window.__wd_async_result = JSON.stringify(null); }} window.__wd_async_done = 1; }};
  var __args = {head_args_js}; __args.push(__cb);
  try {{ (function(){{ {script}
  }}).apply(null, __args); }} catch(e){{ window.__wd_async_err = (e && e.message ? e.message : String(e)); window.__wd_async_done = 1; }}
}})();
"#
        );
        let start = Instant::now();
        let _ = s.eval(&setup)?;

        // Tick the event loop until the callback fires or we hit the session's script timeout.
        loop {
            // A stopped script context cannot run the callback. Waiting out the
            // WebDriver timeout here also blocks other commands on the session.
            if s.engine.script_execution_stopped() {
                return Err(WdError::script_timeout());
            }
            if s.timeouts
                .script
                .is_some_and(|limit| start.elapsed() >= limit)
            {
                return Err(WdError::script_timeout());
            }
            if s.eval("window.__wd_async_done || 0")? == "1" {
                break;
            }
            for _ in 0..5 {
                s.engine.tick();
            }
            std::thread::sleep(Duration::from_millis(3));
        }

        let err = s.eval("window.__wd_async_err")?;
        if err != "null" && !err.is_empty() && err != "undefined" {
            return Err(WdError::javascript_error(err));
        }
        let raw = s.eval("window.__wd_async_result")?;
        // `raw` is already a JSON string produced by __wd_serialize.
        s.output(parse(&raw).ok_or_else(|| WdError::javascript_error("bad async result"))?)
    })
}

/// Decode the string `console_eval` returned for an execute wrapper: either our `__WD_ERR__`
/// sentinel (→ javascript error) or a JSON string of the result.
fn decode_eval_result(raw: &str) -> WdResult {
    if let Some(msg) = raw.strip_prefix("__WD_ERR__") {
        return Err(WdError::javascript_error(msg.to_string()));
    }
    parse(raw).ok_or_else(|| WdError::javascript_error(format!("could not parse result: {raw}")))
}

// ---------------------------------------------------------------------------------------------
// Elements
// ---------------------------------------------------------------------------------------------

/// Convert a `using` strategy + value into a CSS selector string (best-effort for non-css ones).
fn selector_for(using: &str, value: &str) -> Result<String, WdError> {
    match using {
        "css selector" => Ok(value.to_string()),
        "tag name" => Ok(value.to_string()),
        "id" => Ok(format!("#{value}")),
        "class name" => Ok(format!(".{value}")),
        // link text strategies are handled separately (need text matching), not via selector.
        "link text" | "partial link text" | "xpath" => Err(WdError::invalid_argument(format!(
            "unsupported locator strategy handled elsewhere: {using}"
        ))),
        other => Err(WdError::invalid_argument(format!(
            "invalid locator strategy: {other}"
        ))),
    }
}

/// JS string literal (double-quoted, escaped) for embedding a selector/value in eval.
fn js_string(s: &str) -> String {
    Json::Str(s.to_string()).to_string()
}

fn find_elements(id: &str, body: &str, sessions: &Mutex<Sessions>, all: bool) -> WdResult {
    let parsed = parse(body).unwrap_or(Json::Null);
    let using = parsed
        .get("using")
        .and_then(|v| v.as_str())
        .unwrap_or("css selector");
    let value = parsed
        .get("value")
        .and_then(|v| v.as_str())
        .ok_or_else(|| WdError::invalid_argument("missing value"))?;

    let find_expr = element_find_expr(using, value, all)?;
    with_session(id, sessions, |s| {
        shadow::resolve(s, engine::WebDriverShadow::PrepareScript)?;
        wait_for_elements(s, all, |s| {
            let raw = s.eval(&find_expr)?;
            parse(&raw).ok_or_else(|| WdError::javascript_error(format!("bad find result: {raw}")))
        })
    })
}

fn wait_for_elements(
    s: &mut Session,
    all: bool,
    mut lookup: impl FnMut(&mut Session) -> WdResult,
) -> WdResult {
    let start = Instant::now();
    let timeout = s.timeouts.implicit.unwrap_or(Duration::MAX);
    loop {
        let result = lookup(s)?;
        if result != Json::Null && !result.as_array().is_some_and(Vec::is_empty) {
            return s.output(result);
        }
        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() || s.engine.script_execution_stopped() {
            return if all {
                Ok(result)
            } else {
                Err(WdError::no_such_element())
            };
        }
        std::thread::sleep(remaining.min(Duration::from_millis(5)));
        s.engine.tick();
    }
}

/// Build the eval expression that finds element(s) and serializes them to element ref(s).
/// `all` selects querySelectorAll vs querySelector. Link-text strategies scan by text.
fn element_find_expr(using: &str, value: &str, all: bool) -> Result<String, WdError> {
    if using == "link text" || using == "partial link text" {
        let partial = using == "partial link text";
        let val = js_string(value);
        let matcher = if partial {
            format!("(a.textContent||'').indexOf({val}) !== -1")
        } else {
            format!("(a.textContent||'').trim() === {val}.trim()")
        };
        if all {
            return Ok(format!(
                "(function(){{ var as = document.querySelectorAll('a'); var out = []; for (var i=0;i<as.length;i++){{ var a=as[i]; if ({matcher}) out.push(a); }} return window.__wd_serialize(out); }})()"
            ));
        }
        return Ok(format!(
            "(function(){{ var as = document.querySelectorAll('a'); for (var i=0;i<as.length;i++){{ var a=as[i]; if ({matcher}) return window.__wd_serialize(a); }} return JSON.stringify(null); }})()"
        ));
    }

    let sel = selector_for(using, value)?;
    let sel_js = js_string(&sel);
    if all {
        Ok(format!(
            "(function(){{ var ns = document.querySelectorAll({sel_js}); var out = []; for (var i=0;i<ns.length;i++) out.push(ns[i]); return window.__wd_serialize(out); }})()"
        ))
    } else {
        Ok(format!(
            "(function(){{ var n = document.querySelector({sel_js}); return window.__wd_serialize(n); }})()"
        ))
    }
}

/// JS expression that resolves an element handle to the live node, or `null` if stale/unknown.
fn handle_node_js(eid: &str) -> Result<String, WdError> {
    if !eid.chars().all(|c| c.is_ascii_digit()) {
        return Err(WdError::no_such_element());
    }
    Ok(format!("((window.__wd_elements||[])[{eid}])"))
}

/// Run an eval that reads a string property from the resolved element. Returns `no such element`
/// if the handle does not resolve to a live node.
fn element_eval(id: &str, eid: &str, expr_on_node: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |s| {
        let node = handle_node_js(s.local_handle(eid)?)?;
        // `__n` is the node; if null → sentinel; else evaluate expr and JSON-stringify it.
        let wrapped = format!(
            "(function(){{ var __n = {node}; if (!__n) return '__WD_NOELEM__'; try {{ var __v = (function(__el){{ return ({expr_on_node}); }})(__n); return JSON.stringify(__v === undefined ? null : __v); }} catch(e){{ return '__WD_ERR__' + (e && e.message ? e.message : String(e)); }} }})()"
        );
        let raw = s.eval(&wrapped)?;
        if raw == "__WD_NOELEM__" {
            return Err(WdError::no_such_element());
        }
        if let Some(msg) = raw.strip_prefix("__WD_ERR__") {
            return Err(WdError::javascript_error(msg.to_string()));
        }
        parse(&raw).ok_or_else(|| WdError::javascript_error(format!("bad element result: {raw}")))
    })
}

fn element_text(id: &str, eid: &str, sessions: &Mutex<Sessions>) -> WdResult {
    // Prefer innerText; fall back to textContent.
    element_eval(
        id,
        eid,
        "(__el.innerText !== undefined && __el.innerText !== null ? __el.innerText : (__el.textContent||''))",
        sessions,
    )
}

fn element_attribute(id: &str, eid: &str, name: &str, sessions: &Mutex<Sessions>) -> WdResult {
    let n = js_string(name);
    element_eval(id, eid, &format!("__el.getAttribute({n})"), sessions)
}

fn element_property(id: &str, eid: &str, name: &str, sessions: &Mutex<Sessions>) -> WdResult {
    let n = js_string(name);
    element_eval(id, eid, &format!("__el[{n}]"), sessions)
}

fn element_css(id: &str, eid: &str, prop: &str, sessions: &Mutex<Sessions>) -> WdResult {
    let p = js_string(prop);
    element_eval(
        id,
        eid,
        &format!(
            "(window.getComputedStyle ? window.getComputedStyle(__el).getPropertyValue({p}) : '')"
        ),
        sessions,
    )
}

fn element_name(id: &str, eid: &str, sessions: &Mutex<Sessions>) -> WdResult {
    element_eval(id, eid, "(__el.tagName||'').toLowerCase()", sessions)
}

fn element_rect(id: &str, eid: &str, sessions: &Mutex<Sessions>) -> WdResult {
    element_eval(
        id,
        eid,
        "(function(){ var r = __el.getBoundingClientRect(); return {x: r.left, y: r.top, width: r.width, height: r.height}; })()",
        sessions,
    )
}

/// Validate key values before any source can change the page. Within each
/// tick actions run in source order, with shorter sequences implicitly paused.
fn perform_actions(id: &str, body: &str, sessions: &Mutex<Sessions>) -> WdResult {
    let parsed = parse(body).unwrap_or(Json::Null);
    let sources = parsed
        .get("actions")
        .and_then(Json::as_array)
        .ok_or_else(|| WdError::invalid_argument("missing actions"))?;
    with_session(id, sessions, |s| {
        enum Action<'a> {
            Key(&'a str, &'a str, engine::KeyAction),
            Pointer(&'a Json),
            Wheel {
                origin: Option<usize>,
                x: f32,
                y: f32,
                dx: f32,
                dy: f32,
            },
        }
        let mut ticks: Vec<Vec<Action>> = Vec::new();
        for source in sources {
            let kind = source.get("type").and_then(Json::as_str);
            let items = source
                .get("actions")
                .and_then(Json::as_array)
                .ok_or_else(|| WdError::invalid_argument("missing source actions"))?;
            ticks.resize_with(ticks.len().max(items.len()), Vec::new);
            for (tick, item) in ticks.iter_mut().zip(items) {
                match kind {
                    Some("pointer") => tick.push(Action::Pointer(item)),
                    Some("wheel") => {
                        source
                            .get("id")
                            .and_then(Json::as_str)
                            .ok_or_else(|| WdError::invalid_argument("missing wheel source id"))?;
                        match item.get("type").and_then(Json::as_str) {
                            Some("pause") => continue,
                            Some("scroll") => {}
                            _ => return Err(WdError::invalid_argument("invalid wheel action")),
                        }
                        let integer = |name: &str| {
                            item.get(name)
                                .and_then(Json::as_f64)
                                .filter(|v| v.fract() == 0. && v.abs() <= 9_007_199_254_740_991.)
                                .map(|v| v as f32)
                                .ok_or_else(|| {
                                    WdError::invalid_argument("expected integer wheel argument")
                                })
                        };
                        if item.get("duration").is_some() && integer("duration")? < 0. {
                            return Err(WdError::invalid_argument("negative scroll duration"));
                        }
                        let origin = match item.get("origin") {
                            None => None,
                            Some(Json::Str(v)) if v == "viewport" => None,
                            Some(o) => {
                                let eid =
                                    o.get(ELEMENT_KEY).and_then(Json::as_str).ok_or_else(|| {
                                        WdError::invalid_argument("invalid scroll origin")
                                    })?;
                                Some(
                                    s.local_handle(eid)?
                                        .parse()
                                        .map_err(|_| WdError::no_such_element())?,
                                )
                            }
                        };
                        tick.push(Action::Wheel {
                            origin,
                            x: integer("x")?,
                            y: integer("y")?,
                            dx: integer("deltaX")?,
                            dy: integer("deltaY")?,
                        });
                    }
                    Some("key") => {
                        let id = source
                            .get("id")
                            .and_then(Json::as_str)
                            .ok_or_else(|| WdError::invalid_argument("missing key source id"))?;
                        let action = match item.get("type").and_then(Json::as_str) {
                            Some("pause") => continue,
                            Some("keyDown") => engine::KeyAction::Down,
                            Some("keyUp") => engine::KeyAction::Up,
                            _ => return Err(WdError::invalid_argument("invalid key action")),
                        };
                        let value = item
                            .get("value")
                            .and_then(Json::as_str)
                            .filter(|v| engine::KeyInput::is_character(v))
                            .ok_or_else(|| {
                                WdError::invalid_argument("expected one key grapheme")
                            })?;
                        tick.push(Action::Key(id, value, action));
                    }
                    _ => {}
                }
            }
        }
        // Build layout so hit-testing in dispatch_* works (mirrors element_click).
        let _ = s.engine.render();
        // Current pointer position in CSS px (viewport-relative); shared across pointer sources.
        let mut px = 0f64;
        let mut py = 0f64;
        for tick in ticks {
            for action in tick {
                let item = match action {
                    Action::Key(id, value, action) => {
                        s.keyboard.dispatch(&mut s.engine, id, value, action);
                        continue;
                    }
                    Action::Wheel {
                        origin,
                        mut x,
                        mut y,
                        dx,
                        dy,
                    } => {
                        let w = s.rect.width as f32 / s.scale;
                        let h = s.rect.height as f32 / s.scale;
                        if let Some(handle) = origin {
                            let r = s
                                .engine
                                .webdriver_rect_in(&s.frames, handle)
                                .ok_or_else(WdError::no_such_element)?;
                            x += ((r.x.max(0.) + (r.x + r.width).min(w)) / 2.).floor();
                            y += ((r.y.max(0.) + (r.y + r.height).min(h)) / 2.).floor();
                        }
                        if x < 0. || y < 0. || x > w || y > h {
                            return Err(WdError::new(
                                500,
                                "move target out of bounds",
                                "Scroll origin outside viewport",
                            ));
                        }
                        s.engine.scroll_at(x * s.scale, y * s.scale, dy * s.scale);
                        s.engine
                            .scroll_horizontal_at(x * s.scale, y * s.scale, dx * s.scale);
                        // Commit the clamped viewport offset before the next tick.
                        s.engine.render();
                        continue;
                    }
                    Action::Pointer(item) => item,
                };
                match item.get("type").and_then(|t| t.as_str()) {
                    Some("pointerMove") => {
                        let x = item.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let y = item.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        // origin: "viewport" (default) → absolute; "pointer" → relative to current.
                        // Element origins aren't modeled; treat them as viewport.
                        match item.get("origin").and_then(|o| o.as_str()) {
                            Some("pointer") => {
                                px += x;
                                py += y;
                            }
                            _ => {
                                px = x;
                                py = y;
                            }
                        }
                        s.engine
                            .dispatch_move(px as f32 * s.scale, py as f32 * s.scale);
                    }
                    Some("pointerDown") => {
                        s.engine.dispatch_mouse(
                            "mousedown",
                            px as f32 * s.scale,
                            py as f32 * s.scale,
                        );
                    }
                    Some("pointerUp") => {
                        // A down→up on a target is a click: fire mouseup, then a full click.
                        s.engine.dispatch_mouse(
                            "mouseup",
                            px as f32 * s.scale,
                            py as f32 * s.scale,
                        );
                        s.engine.dispatch_modified_click(
                            px as f32 * s.scale,
                            py as f32 * s.scale,
                            s.keyboard.modifiers(),
                        );
                    }
                    _ => {} // pause / pointerCancel / unknown: nothing to dispatch
                }
            }
        }
        // Let event handlers' microtasks/timers settle so the test observes the result.
        for _ in 0..5 {
            s.engine.tick();
        }
        Ok(Json::Null)
    })
}

fn element_clear(id: &str, eid: &str, sessions: &Mutex<Sessions>) -> WdResult {
    use engine::WebDriverClearError as Error;
    with_session(id, sessions, |s| {
        if s.closed_window {
            return Err(WdError::no_such_window());
        }
        let handle = s.local_handle(eid).ok().and_then(|id| id.parse().ok());
        s.engine
            .webdriver_clear(s.frames.last().copied(), handle)
            .map_err(|err| match err {
                Error::NoSuchWindow => WdError::no_such_window(),
                Error::NoSuchElement => WdError::no_such_element(),
                Error::StaleElement => {
                    WdError::new(404, "stale element reference", "Element is detached")
                }
                Error::InvalidState => {
                    WdError::new(400, "invalid element state", "Element is not editable")
                }
                Error::NotInteractable => {
                    WdError::new(400, "element not interactable", "Element is not in view")
                }
                Error::Script(msg) => WdError::javascript_error(msg),
            })?;
        Ok(Json::Null)
    })
}

fn element_click(id: &str, eid: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |s| {
        let handle = s
            .local_handle(eid)?
            .parse::<usize>()
            .map_err(|_| WdError::no_such_element())?;
        let _ = s.engine.render();
        let mut r = s
            .engine
            .webdriver_rect_in(&s.frames, handle)
            .ok_or_else(WdError::no_such_element)?;
        let w = s.rect.width as f32 / s.scale;
        let h = s.rect.height as f32 / s.scale;
        // Reveal a fully offscreen target before computing the click point.
        // Re-read the rectangle after clamping and repositioning fixed boxes.
        if r.width > 0.
            && r.height > 0.
            && (r.y >= h || r.y + r.height <= 0. || r.x >= w || r.x + r.width <= 0.)
        {
            if r.y >= h || r.y + r.height <= 0. {
                s.engine.scroll_by((r.y + r.height - h) * s.scale);
            }
            if r.x >= w {
                s.engine.scroll_horizontal((r.x + r.width - w) * s.scale);
            } else if r.x + r.width <= 0. {
                s.engine.scroll_horizontal(r.x * s.scale);
            }
            s.engine.render();
            r = s
                .engine
                .webdriver_rect_in(&s.frames, handle)
                .ok_or_else(WdError::no_such_element)?;
        }
        // WebDriver's in-view center is based on the first client rectangle.
        let left = r.x.max(0.);
        let top = r.y.max(0.);
        let right = (r.x + r.width).min(s.rect.width as f32 / s.scale);
        let bottom = (r.y + r.height).min(s.rect.height as f32 / s.scale);
        if left >= right || top >= bottom {
            return Err(WdError::new(
                400,
                "element not interactable",
                "Element has no visible client rectangle",
            ));
        }
        let cx = ((left + right) / 2.).floor();
        let cy = ((top + bottom) / 2.).floor();
        // Element Click includes the pointer's down/up sequence. Controls such as
        // Closure's widgets arm on mousedown before handling the click.
        for kind in ["mousemove", "mousedown", "mouseup"] {
            let _ = s.engine.render();
            s.engine.dispatch_mouse(kind, cx * s.scale, cy * s.scale);
        }
        let _ = s.engine.render();
        // dispatch_click takes device px; rect is CSS px, so multiply by scale.
        s.engine.dispatch_click(cx * s.scale, cy * s.scale);
        for _ in 0..5 {
            // with_session follows this request on return. Do not let timers on
            // the outgoing document delay or replace the click destination.
            if s.engine.has_pending_navigation() {
                break;
            }
            s.engine.tick();
        }
        Ok(Json::Null)
    })
}

/// Send keys through the same focus and per-keystroke input path as the desktop shell.
fn element_value(id: &str, eid: &str, body: &str, sessions: &Mutex<Sessions>) -> WdResult {
    let parsed = parse(body).unwrap_or(Json::Null);
    let text = parsed
        .get("text")
        .and_then(|v| v.as_str())
        .ok_or_else(|| WdError::invalid_argument("missing text"))?;
    // Validate before typing so unsupported modifier chords cannot partially edit a field.
    let keys = text
        .chars()
        .map(webdriver_key)
        .collect::<Result<Vec<_>, _>>()?;
    with_session(id, sessions, |s| {
        let node = handle_node_js(s.local_handle(eid)?)?;
        // Keyboard focus is currently owned by the top-level renderer. Never forward a
        // child-local node ID into its document.
        if !s.frames.is_empty() {
            return Err(WdError::new(
                500,
                "unsupported operation",
                "Sending keys into a frame is not supported",
            ));
        }
        let expr = format!(
            "(function(){{ var n = {node}; return n ? String(n.__node) : '__WD_NOELEM__'; }})()"
        );

        let raw = s.eval(&expr)?;
        if raw == "__WD_NOELEM__" {
            return Err(WdError::no_such_element());
        }
        let node_id = raw
            .parse::<usize>()
            .map_err(|_| WdError::javascript_error("invalid element node id"))?;
        if !s.engine.focus_text_field(node_id) {
            return Err(WdError::invalid_argument(
                "element is not an editable text field",
            ));
        }
        for (key, code) in keys {
            s.engine.dispatch_key(&key, code);
        }
        for _ in 0..3 {
            s.engine.tick();
        }
        Ok(Json::Null)
    })
}

/// W3C special keys supported by the engine. Unsupported chords fail explicitly instead of
/// inserting private-use characters into the page's value.
fn webdriver_key(ch: char) -> Result<(String, &'static str), WdError> {
    let key = match ch {
        '\u{e003}' => ("Backspace", "Backspace"),
        '\u{e006}' | '\u{e007}' | '\n' | '\r' => ("Enter", "Enter"),
        '\u{e00c}' => ("Escape", "Escape"),
        '\u{e00d}' => (" ", "Space"),
        '\u{e017}' => ("Delete", "Delete"),
        '\u{e000}'..='\u{e05d}' => {
            return Err(WdError::invalid_argument("unsupported WebDriver key"))
        }
        _ => return Ok((ch.to_string(), "")),
    };
    Ok((key.0.to_string(), key.1))
}

// ---------------------------------------------------------------------------------------------
// Screenshots
// ---------------------------------------------------------------------------------------------

/// Encode the current framebuffer to a base64 PNG string.
fn framebuffer_png_base64(engine: &mut engine::Engine) -> Result<String, WdError> {
    let fb = engine.render();
    let (w, h, stride) = (fb.width, fb.height, fb.stride);
    // Repack to tight RGBA (stride may exceed width*4).
    let mut img = image::RgbaImage::new(w.max(1), h.max(1));
    for y in 0..h {
        for x in 0..w {
            let i = (y * stride + x * 4) as usize;
            if i + 3 < fb.pixels.len() {
                img.put_pixel(
                    x,
                    y,
                    image::Rgba([
                        fb.pixels[i],
                        fb.pixels[i + 1],
                        fb.pixels[i + 2],
                        fb.pixels[i + 3],
                    ]),
                );
            }
        }
    }
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| WdError::new(500, "unknown error", format!("png encode: {e}")))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(&png))
}

fn screenshot(id: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |s| {
        let b64 = framebuffer_png_base64(&mut s.engine)?;
        Ok(Json::Str(b64))
    })
}

/// Best-effort element screenshot: full-page render cropped to the element's rect.
fn element_screenshot(id: &str, eid: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |s| {
        let handle = s
            .local_handle(eid)?
            .parse()
            .map_err(|_| WdError::no_such_element())?;
        let _ = s.engine.render();
        let r = s
            .engine
            .webdriver_rect_in(&s.frames, handle)
            .ok_or_else(WdError::no_such_element)?;
        let rx = (r.x * s.scale).max(0.) as u32;
        let ry = (r.y * s.scale).max(0.) as u32;
        let rw = (r.width * s.scale).max(1.) as u32;
        let rh = (r.height * s.scale).max(1.) as u32;

        let fb = s.engine.render();
        let (fw, fh, stride) = (fb.width, fb.height, fb.stride);
        let cw = rw.min(fw.saturating_sub(rx)).max(1);
        let ch = rh.min(fh.saturating_sub(ry)).max(1);
        let mut img = image::RgbaImage::new(cw, ch);
        for y in 0..ch {
            for x in 0..cw {
                let sx = rx + x;
                let sy = ry + y;
                let i = (sy * stride + sx * 4) as usize;
                if sx < fw && sy < fh && i + 3 < fb.pixels.len() {
                    img.put_pixel(
                        x,
                        y,
                        image::Rgba([
                            fb.pixels[i],
                            fb.pixels[i + 1],
                            fb.pixels[i + 2],
                            fb.pixels[i + 3],
                        ]),
                    );
                }
            }
        }
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .map_err(|e| WdError::new(500, "unknown error", format!("png encode: {e}")))?;
        Ok(Json::Str(
            base64::engine::general_purpose::STANDARD.encode(&png),
        ))
    })
}

// ---------------------------------------------------------------------------------------------
// Window
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct WindowRect {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

impl WindowRect {
    fn json(self) -> Json {
        obj(vec![
            ("x", Json::Num(self.x.into())),
            ("y", Json::Num(self.y.into())),
            ("width", Json::Num(self.width.into())),
            ("height", Json::Num(self.height.into())),
        ])
    }

    // Validate before truncating fractions or applying headless size constraints.
    fn updated(self, body: &str) -> Result<Self, WdError> {
        let Some(Json::Obj(fields)) = parse(body) else {
            return Err(WdError::invalid_argument("expected a window rect object"));
        };
        let number = |name: &str, min: i32| match fields.get(name) {
            None | Some(Json::Null) => Ok(None),
            Some(Json::Num(n)) if (f64::from(min)..=f64::from(i32::MAX)).contains(n) => {
                Ok(Some(*n as i32))
            }
            _ => Err(WdError::invalid_argument(format!("invalid window {name}"))),
        };
        // Keep a usable minimum and bound an RGBA viewport to 256 MiB at scale 1.
        let dimension = |n: i32| n.clamp(64, 8192) as u32;
        Ok(Self {
            x: number("x", i32::MIN)?.unwrap_or(self.x),
            y: number("y", i32::MIN)?.unwrap_or(self.y),
            width: number("width", 0)?.map(dimension).unwrap_or(self.width),
            height: number("height", 0)?.map(dimension).unwrap_or(self.height),
        })
    }
}

fn window_rect(id: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |s| {
        if s.closed_window {
            return Err(WdError::no_such_window());
        }
        Ok(s.rect.json())
    })
}

fn set_window_rect(id: &str, body: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |s| {
        let next = s.rect.updated(body)?;
        if s.closed_window {
            return Err(WdError::no_such_window());
        }
        if (next.x, next.y) != (s.rect.x, s.rect.y) {
            s.engine.set_window_position(next.x, next.y);
        }
        if (next.width, next.height) != (s.rect.width, s.rect.height) {
            s.engine.set_viewport(next.width, next.height, s.scale);
        }
        s.rect = next;
        Ok(next.json())
    })
}

// ---------------------------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------------------------

fn get_window_handle(id: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |s| Ok(Json::Str(s.handle.clone())))
}

fn window_handles(id: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |s| {
        Ok(Json::Arr(s.order.iter().cloned().map(Json::Str).collect()))
    })
}

fn switch_window(id: &str, body: &str, sessions: &Mutex<Sessions>) -> WdResult {
    let parsed = parse(body).unwrap_or(Json::Null);
    let handle = parsed
        .get("handle")
        .and_then(|v| v.as_str())
        .ok_or_else(|| WdError::invalid_argument("missing handle"))?
        .to_string();
    with_session(id, sessions, |s| {
        s.switch_to(&handle)?;
        Ok(Json::Null)
    })
}

fn new_window_cmd(id: &str, body: &str, sessions: &Mutex<Sessions>) -> WdResult {
    let parsed = parse(body).unwrap_or(Json::Null);
    // We have no real tabs-vs-windows distinction; echo back whatever was asked for (default "tab").
    let type_hint = parsed
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("tab")
        .to_string();
    with_session(id, sessions, |s| {
        let handle = s.new_window()?;
        Ok(obj(vec![
            ("handle", Json::Str(handle)),
            ("type", Json::Str(type_hint)),
        ]))
    })
}

fn close_window(id: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |s| {
        let remaining = s.close_current();
        Ok(Json::Arr(remaining.into_iter().map(Json::Str).collect()))
    })
}

// ---------------------------------------------------------------------------------------------
// Timeouts
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Timeouts {
    script: Option<Duration>,
    page_load: Option<Duration>,
    implicit: Option<Duration>,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            script: Some(Duration::from_secs(30)),
            page_load: Some(Duration::from_secs(300)),
            implicit: Some(Duration::ZERO),
        }
    }
}

impl Timeouts {
    // Validate into a copy so a later invalid field cannot partially update the session.
    fn updated(mut self, input: &Json) -> Result<Self, WdError> {
        let fields = input
            .as_object()
            .ok_or_else(|| WdError::invalid_argument("expected a timeouts object"))?;
        for (key, value) in fields {
            let timeout = match key.as_str() {
                "script" => &mut self.script,
                "pageLoad" => &mut self.page_load,
                "implicit" => &mut self.implicit,
                _ => continue,
            };
            *timeout = match value {
                Json::Null => None,
                Json::Num(n) if (0.0..=9_007_199_254_740_991.0).contains(n) && n.fract() == 0.0 => {
                    Some(Duration::from_millis(*n as u64))
                }
                _ => return Err(WdError::invalid_argument(format!("invalid {key} timeout"))),
            };
        }
        Ok(self)
    }

    fn json(self) -> Json {
        let millis = |timeout: Option<Duration>| {
            timeout.map_or(Json::Null, |d| Json::Num(d.as_millis() as f64))
        };
        obj(vec![
            ("script", millis(self.script)),
            ("pageLoad", millis(self.page_load)),
            ("implicit", millis(self.implicit)),
        ])
    }
}

fn set_timeouts(id: &str, body: &str, sessions: &Mutex<Sessions>) -> WdResult {
    let parsed = parse(body).unwrap_or(Json::Null);
    with_session(id, sessions, |s| {
        s.timeouts = s.timeouts.updated(&parsed)?;
        Ok(Json::Null)
    })
}

fn get_timeouts(id: &str, sessions: &Mutex<Sessions>) -> WdResult {
    with_session(id, sessions, |s| Ok(s.timeouts.json()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_session(sessions: &Mutex<Sessions>, body: &str) -> String {
        new_session(body, sessions)
            .unwrap()
            .get("sessionId")
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn link_click_precedes_later_navigation_from_outgoing_page() {
        let sessions = Mutex::default();
        let id = create_session(&sessions, r#"{"capabilities":{}}"#);
        let el = execute_sync(
            &id,
            r#"{"script":"const a = document.createElement('a'); a.textContent = 'Open'; a.href = 'data:text/html,Destination'; a.onclick = () => setTimeout(() => setTimeout(() => location.href = 'data:text/html,Later', 0), 0); document.body.appendChild(a); return a;"}"#,
            &sessions,
        ).unwrap();
        element_click(
            &id,
            el.get(ELEMENT_KEY).unwrap().as_str().unwrap(),
            &sessions,
        )
        .unwrap();
        assert_eq!(
            get_url(&id, &sessions).unwrap().as_str(),
            Some("data:text/html,Destination")
        );
    }

    #[test]
    fn wheel_actions_and_offscreen_click_reach_the_footer() {
        let sessions = Mutex::default();
        let id = create_session(&sessions, r#"{"capabilities":{}}"#);
        let run = |body| execute_sync(&id, body, &sessions).unwrap();
        let el = run(
            r#"{"script":"document.body.innerHTML='<div style=height:3000px></div><a href=about:blank>Contact us</a>';const link=document.querySelector('a');link.onclick=e=>{e.preventDefault();window.clicked=true};return link"}"#,
        );
        let scroll = r#"{"actions":[{"type":"wheel","id":"wheel","actions":[{"type":"scroll","x":20,"y":30,"deltaX":0,"deltaY":100}]}]}"#;
        let y = || {
            run(r#"{"script":"return window.scrollY"}"#)
                .as_f64()
                .unwrap()
        };
        assert!(perform_actions(&id, &scroll.replace("100", "1.5"), &sessions).is_err());
        assert_eq!(y(), 0.);
        perform_actions(&id, scroll, &sessions).unwrap();
        assert_eq!(y(), 100.);
        element_click(
            &id,
            el.get(ELEMENT_KEY).unwrap().as_str().unwrap(),
            &sessions,
        )
        .unwrap();
        assert!(y() > 100.);
        assert!(matches!(
            run(r#"{"script":"return window.clicked"}"#),
            Json::Bool(true)
        ));
    }

    #[test]
    fn session_timeouts_validate_atomically_and_round_trip() {
        let sessions = Mutex::default();
        let id = create_session(
            &sessions,
            r#"{"capabilities":{"alwaysMatch":{"timeouts":{"script":null,"implicit":123}}}}"#,
        );
        assert_eq!(
            get_timeouts(&id, &sessions).unwrap(),
            parse(r#"{"script":null,"implicit":123,"pageLoad":300000}"#).unwrap()
        );
        let changes = r#"{"implicit":null,"script":9007199254740991,"pageLoad":2.0}"#;
        assert_eq!(set_timeouts(&id, changes, &sessions).unwrap(), Json::Null);
        for invalid in [
            "null",
            "1",
            "[]",
            "{} extra",
            r#"{"implicit":42,"script":false}"#,
            r#"{"pageLoad":"10"}"#,
            r#"{"script":9007199254740992}"#,
            r#"{"implicit":-1}"#,
            r#"{"pageLoad":2.5}"#,
        ] {
            let error = set_timeouts(&id, invalid, &sessions).unwrap_err();
            assert_eq!(
                (error.status, error.code),
                (400, "invalid argument"),
                "{invalid}"
            );
        }
        set_timeouts(&id, r#"{"unknown":false}"#, &sessions).unwrap();
        assert_eq!(
            get_timeouts(&id, &sessions).unwrap(),
            parse(changes).unwrap()
        );
        let other = create_session(&sessions, r#"{"capabilities":{}}"#);
        assert_eq!(
            get_timeouts(&other, &sessions).unwrap(),
            Timeouts::default().json()
        );
    }

    #[test]
    fn navigation_does_not_fast_forward_delayed_page_timers() {
        let mut engine = window_engine(320, 200, 1.).unwrap();
        let path =
            std::env::temp_dir().join(format!("webdriver-timer-{}.html", std::process::id()));
        std::fs::write(&path, "<title>initial</title><script>setTimeout(() => document.title = 'early', 3000)</script>").unwrap();
        let status = engine.load_url(&format!("file://{}", path.display()));
        std::fs::remove_file(path).unwrap();
        assert_eq!(status, 0);
        engine.tick();
        assert_eq!(engine.title().as_deref(), Some("initial"));
    }

    #[test]
    fn implicit_wait_ticks_the_page_for_single_and_plural_lookups() {
        let sessions = Mutex::default();
        let id = create_session(&sessions, r#"{"capabilities":{}}"#);
        let selector = r##"{"using":"css selector","value":"#late"}"##;
        assert_eq!(
            find_elements(&id, selector, &sessions, false)
                .unwrap_err()
                .code,
            "no such element"
        );
        assert_eq!(
            find_elements(&id, selector, &sessions, true).unwrap(),
            Json::Arr(vec![])
        );
        set_timeouts(&id, r#"{"implicit":2000}"#, &sessions).unwrap();
        for all in [false, true] {
            with_session(&id, &sessions, |s| {
                s.engine.console_eval("document.body.innerHTML = ''; setTimeout(() => document.body.innerHTML = '<div id=late></div>', 25)");
                Ok(())
            }).unwrap();
            let found = find_elements(&id, selector, &sessions, all).unwrap();
            let element = if all {
                &found.as_array().unwrap()[0]
            } else {
                &found
            };
            assert!(element.get(ELEMENT_KEY).is_some());
        }
    }

    #[test]
    fn page_load_deadline_includes_the_initial_request() {
        let sessions = Mutex::default();
        let id = create_session(&sessions, r#"{"capabilities":{}}"#);
        // Accept TCP connections in the OS backlog, but never send response headers.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let body = format!(
            r#"{{"url":"http://{}/slow"}}"#,
            listener.local_addr().unwrap()
        );
        set_timeouts(&id, r#"{"pageLoad":50}"#, &sessions).unwrap();
        let start = Instant::now();
        let error = navigate(&id, &body, &sessions).unwrap_err();
        assert_eq!((error.status, error.code), (500, "timeout"));
        assert!(start.elapsed() < Duration::from_secs(5));
        set_timeouts(&id, r#"{"pageLoad":null}"#, &sessions).unwrap();
        navigate(&id, r#"{"url":"about:blank"}"#, &sessions).unwrap();
    }

    #[test]
    fn async_arguments_resolve_live_elements_before_the_script_runs() {
        let sessions = Mutex::new(Sessions::default());
        let id = create_session(&sessions, r#"{"capabilities":{}}"#);
        let element = execute_sync(
            &id,
            r#"{"script":"window.runs = 0; return document.body;"}"#,
            &sessions,
        )
        .unwrap();
        let eid = element.get(ELEMENT_KEY).unwrap().as_str().unwrap();
        let run = |reference| {
            let args = Json::Arr(vec![obj(vec![("nested", Json::Arr(vec![reference]))])]);
            let script = "window.runs++; arguments[1](arguments[0].nested[0] === document.body)";
            let request = obj(vec![("script", Json::Str(script.into())), ("args", args)]);
            execute_async(&id, &request.to_string(), &sessions)
        };
        let unknown = format!("{}-999", eid.rsplit_once('-').unwrap().0);
        let error = run(obj(vec![(ELEMENT_KEY, Json::Str(unknown))])).unwrap_err();
        assert_eq!((error.status, error.code), (404, "no such element"));
        let error = run(obj(vec![(ELEMENT_KEY, Json::Num(0.))])).unwrap_err();
        assert_eq!((error.status, error.code), (400, "invalid argument"));
        assert_eq!(
            run(obj(vec![
                ("extra", Json::Null),
                (ELEMENT_KEY, Json::Str(eid.into()))
            ]))
            .unwrap(),
            Json::Bool(true)
        );
        execute_sync(&id, r#"{"script":"document.body.remove();"}"#, &sessions).unwrap();
        let error = run(element).unwrap_err();
        assert_eq!((error.status, error.code), (404, "stale element reference"));
        let count = execute_sync(&id, r#"{"script":"return window.runs;"}"#, &sessions).unwrap();
        assert_eq!(count, Json::Num(1.));
    }

    #[test]
    fn script_references_round_trip_without_walking_window_cycles() {
        let sessions = Mutex::new(Sessions::default());
        let id = create_session(&sessions, r#"{"capabilities":{}}"#);
        let script = r#"document.body.innerHTML = '<iframe></iframe><div></div>';
            const root = document.querySelector('div').attachShadow({mode:'open'});
            arguments[0]([window, window.frames[0], root, document.body]);"#;
        let request = obj(vec![("script", Json::Str(script.into()))]);
        let refs = execute_async(&id, &request.to_string(), &sessions).unwrap();
        assert_eq!(refs.as_array().unwrap().len(), 4);
        let script = "return arguments[0] === window && arguments[1] === window.frames[0] && arguments[2] === document.querySelector('div').shadowRoot && arguments[3] === document.body;";
        let request = obj(vec![("script", Json::Str(script.into())), ("args", refs)]);
        assert_eq!(
            execute_sync(&id, &request.to_string(), &sessions).unwrap(),
            Json::Bool(true)
        );
    }

    #[test]
    fn completed_content_leaves_pending_timers_for_the_server_loop() {
        let mut engine = window_engine(320, 240, 1.).unwrap();
        engine.console_eval(
            r#"let turns = 0; function step() {
            document.body.textContent = String(++turns);
            if (turns < 25) setTimeout(step, 0);
        } step();"#,
        );
        engine.render();
        let initial = engine.visible_text();
        assert_ne!(initial.trim(), "25");
        assert_eq!(engine.document_ready_state().as_deref(), Some("complete"));
        assert!(engine.has_layout_content());
        settle_initial_content(&mut engine, Instant::now(), Duration::from_secs(5));
        assert_eq!(engine.visible_text(), initial);
        engine.tick();
        assert_ne!(engine.visible_text(), initial);
    }

    #[test]
    fn offscreen_skip_link_does_not_finish_startup_before_the_location_chooser() {
        let mut engine = window_engine(320, 240, 1.).ok().unwrap();
        engine.console_eval(
            r##"
            document.body.innerHTML = '<a href="#main" style="position:absolute;top:-80px">Skip to main content</a><main id="main" style="height:100vh"></main>';
            let turns = 0;
            function step() {
                document.body.dataset.turn = ++turns;
                if (turns === 18) {
                    document.querySelector('main').innerHTML =
                        '<label>Select your location<select><option>Albania</option><option>Japan</option></select></label>';
                }
                if (turns < 24) setTimeout(step, 0);
            }
            setTimeout(step, 0);
            "##,
        );
        engine.render();
        assert!(!engine.has_layout_content());
        settle_initial_content(&mut engine, Instant::now(), Duration::from_secs(5));
        assert!(engine.has_layout_content());
        assert_eq!(engine.console_eval("turns"), "18");
        assert_eq!(
            engine.console_eval("document.querySelector('select').options.length"),
            "2"
        );
    }

    #[test]
    fn async_script_timeout_can_be_cleared() {
        let sessions = Mutex::default();
        let id = create_session(&sessions, r#"{"capabilities":{}}"#);
        set_timeouts(&id, r#"{"script":10}"#, &sessions).unwrap();
        assert_eq!(
            execute_async(&id, r#"{"script":"void 0"}"#, &sessions)
                .unwrap_err()
                .code,
            "script timeout"
        );
        set_timeouts(&id, r#"{"script":null}"#, &sessions).unwrap();
        assert_eq!(
            execute_async(
                &id,
                r#"{"script":"setTimeout(arguments[0], 25, 42)"}"#,
                &sessions
            )
            .unwrap(),
            Json::Num(42.)
        );
    }

    #[test]
    fn async_script_stops_waiting_when_the_page_is_interrupted() {
        let sessions = Mutex::new(Sessions::default());
        let response = new_session(r#"{"capabilities":{}}"#, &sessions)
            .ok()
            .unwrap();
        let id = response.get("sessionId").unwrap().as_str().unwrap();
        {
            let mut sessions = sessions.lock().unwrap();
            let session = sessions.map.get_mut(id).unwrap();
            session.timeouts.script = Some(Duration::from_secs(10));
            session.engine.interrupt_handle().interrupt();
            assert!(session.engine.script_execution_stopped());
        }
        let start = Instant::now();
        let err = execute_async(id, r#"{"script":"","args":[]}"#, &sessions).unwrap_err();
        assert_eq!(err.code, "script timeout");
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn scroll_commands_yield_between_screenshots_on_an_animating_page() {
        let sessions = Mutex::default();
        let id = create_session(
            &sessions,
            r#"{"capabilities":{"alwaysMatch":{"windowRect":{"width":180,"height":100}}}}"#,
        );
        let run = |script: &str| {
            execute_sync(
                &id,
                &serde_json::json!({"script":script,"args":[]}).to_string(),
                &sessions,
            )
            .unwrap()
        };
        run("document.title='Scroll';document.body.innerHTML='<div style=\"height:3600px;background:linear-gradient(red,blue)\"></div>';window.framesRun=0;window.addEventListener('message',()=>window.delivered=true)");
        assert_eq!(
            get_title(&id, &sessions).unwrap(),
            Json::Str("Scroll".into())
        );
        get_source(&id, &sessions).unwrap();
        let first = screenshot(&id, &sessions).unwrap();
        run("window.postMessage('ready','*'); requestAnimationFrame(function step(){framesRun++; if(framesRun<10) requestAnimationFrame(step)}); window.scrollTo(0,750)");
        let second = screenshot(&id, &sessions).unwrap();
        assert!(first.as_str() != second.as_str());
        assert_eq!(
            run("return [scrollY,framesRun <= 1,window.delivered].join()"),
            Json::Str("750,true,true".into())
        );
        run("window.scrollTo(0,1750)");
        assert_eq!(run("return scrollY"), Json::Num(1750.));
    }

    #[test]
    fn empty_shell_settles_until_content_then_yields() {
        let mut engine = window_engine(160, 100, 1.).ok().unwrap();
        engine.console_eval(
            r#"
            let turns = 0;
            function step() {
                document.body.setAttribute('data-step', ++turns);
                if (turns === 18) document.body.textContent = 'ready';
                if (turns < 25) setTimeout(step, 0);
            }
            setTimeout(step, 0);
        "#,
        );
        assert!(!engine.has_layout_content());
        settle_initial_content(&mut engine, Instant::now(), Duration::from_secs(5));
        assert_eq!(engine.visible_text(), "ready");
        assert_eq!(engine.console_eval("turns"), "18");
    }

    #[test]
    fn backdrop_filter_edge_regions_reach_screenshot_capture() {
        let mut engine = window_engine(64, 48, 1.).ok().unwrap();
        let geometry = engine.console_eval(
            r#"
            document.body.style.margin = "0";
            document.body.innerHTML = `
                <div style="position:relative;width:64px;height:48px;overflow:clip;background:blue">
                    <div style="position:absolute;left:0;top:0;width:1px;height:1px;backdrop-filter:blur(3px)"></div>
                    <div style="position:absolute;left:56px;top:44px;width:8px;height:4px;backdrop-filter:blur(96px)"></div>
                </div>`;
            const clip = document.body.firstElementChild;
            // Blur reference pages walk offset parents to position mirrored copies.
            // A cyclic chain stalls the script before WebDriver can take a screenshot.
            Array.from(clip.children, box => {
                let node = box, x = 0, y = 0;
                const seen = new Set();
                while (node) {
                    if (seen.has(node)) throw new Error("cyclic offsetParent");
                    seen.add(node);
                    x += node.offsetLeft;
                    y += node.offsetTop;
                    node = node.offsetParent;
                }
                return [x, y, box.offsetWidth, box.offsetHeight].join(",");
            }).join("|")
            "#,
        );
        assert_eq!(geometry, "0,0,1,1|56,44,8,4");
        let encoded = framebuffer_png_base64(&mut engine).ok().unwrap();
        let png = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        let image = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .unwrap()
            .into_rgba8();
        assert_eq!(image.dimensions(), (64, 48));
        for (x, y) in [(0, 0), (32, 24), (63, 47)] {
            assert_eq!(image.get_pixel(x, y).0, [0, 0, 255, 255]);
        }
    }
}
