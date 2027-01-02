use crate::*;

/// Tags whose subtrees contribute no visible text.
pub(crate) const SKIP_SUBTREE: &[&str] = &["script", "style", "head", "title", "noscript"];

/// Block-ish tags that introduce a line break around their content.
pub(crate) const BLOCK_TAGS: &[&str] = &[
    "p", "div", "h1", "h2", "h3", "h4", "h5", "h6", "li", "br", "section", "article", "header",
    "footer", "ul", "ol", "tr",
];

/// Walk the DOM depth-first and collect visible text, skipping non-rendered subtrees,
/// collapsing ASCII whitespace runs to single spaces, and inserting `\n` around block
/// elements. The result is a reasonable approximation of the page's plain text.
pub fn extract_visible_text(doc: &dom::Document) -> String {
    let mut out = String::new();
    collect_text(doc, doc.root(), &mut out);
    collapse_whitespace(&out)
}

/// Maximum number of external stylesheets fetched per page (including transitively `@import`ed
/// files); the rest are skipped with a note. Sized to accommodate `@import` manifests (a single
/// `<link>` can pull in many component CSS files) while still capping runaway / cyclic imports.
pub(crate) const MAX_EXTERNAL_STYLESHEETS: usize = 100;
/// Split bundles can put the startup script after more than a hundred small chunks.
/// Bound request count separately from the aggregate external source size.
pub(crate) const MAX_EXTERNAL_SCRIPTS: usize = 256;
/// Preserve the previous worst-case source budget (24 scripts of 32 MiB each).
pub(crate) const MAX_EXTERNAL_SCRIPT_BYTES: usize = 768 * 1024 * 1024;
/// Skip fetched script bodies larger than this (mirrors the inline-script cap). Large SPA
/// frameworks ship multi-MB bundles (e.g. youtube's main app bundle is ~10.5 MB), so the cap is
/// generous; script execution runs on a dedicated session thread.
pub(crate) const MAX_SCRIPT_BYTES: usize = 32 * 1024 * 1024;

/// One author stylesheet source in document order: either an inline `<style>` body or an
/// external `<link rel=stylesheet href>` whose `href` resolved to an absolute URL.
#[derive(Debug, PartialEq, Eq)]
pub enum StyleSource {
    Inline(String, Option<String>, Option<dom::NodeId>),
    External(String, Option<String>, Option<dom::NodeId>),
}

/// Fetch on the request thread and transfer ownership of the HTTP response to JS.
pub(crate) fn build_request_fetcher() -> js::RequestFetcher {
    let observer = net::NetworkObserver::current();
    std::sync::Arc::new(move |method, url, body, headers_json| {
        let _scope = observer.enter();
        if url
            .get(..5)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
        {
            return data_response(method, url).map(Into::into);
        }
        let mut headers = parse_headers_json(headers_json);
        let body_opt: Option<&[u8]> = if body.is_empty() { None } else { Some(body) };
        // The CORS layer follows redirects itself (per-hop CORS checks), so it marks requests that
        // must NOT be auto-followed with an internal `X-Lucid-No-Redirect` sentinel. Strip it here so
        // it never reaches the network, and use it to disable redirect-following for that request.
        let mut no_redirect = false;
        let mut no_credentials = false;
        headers.retain(|(name, _)| {
            if name.eq_ignore_ascii_case("x-lucid-no-redirect") {
                no_redirect = true;
                false
            } else if name.eq_ignore_ascii_case("x-lucid-no-credentials") {
                no_credentials = true;
                false
            } else {
                true
            }
        });
        // Fetch semantics: a 4xx/5xx is a real response (`ok:false`), not a transport error. A CORS
        // preflight (OPTIONS) likewise must not follow redirects, and is always uncredentialed.
        let opts = net::RequestOpts {
            allow_error_status: true,
            follow_redirects: !no_redirect && !method.eq_ignore_ascii_case("OPTIONS"),
            credentials: !no_credentials && !method.eq_ignore_ascii_case("OPTIONS"),
        };
        // The transport forwards custom headers on redirects. Never forward
        // a frame referrer to an unexamined target (including a downgrade).
        let resp = if opts.follow_redirects
            && method == "GET"
            && matches!(headers.as_slice(),[(name,_)] if name.eq_ignore_ascii_case("referer"))
        {
            let first = net::request_ext(
                method,
                url,
                body_opt,
                &headers,
                net::RequestOpts {
                    follow_redirects: false,
                    ..opts
                },
            )
            .ok()?;
            if let Some((_, location)) = first.headers.iter().find(|(k, _)| {
                k.eq_ignore_ascii_case("location")
                    && matches!(first.status, 301 | 302 | 303 | 307 | 308)
            }) {
                let next = wurl::resolve(location, url)?;
                if !matches!(wurl::Url::parse(&next).ok()?.scheme(), "http" | "https") {
                    return None;
                }
                net::request_ext("GET", &next, None, &[], opts).ok()?
            } else {
                first
            }
        } else {
            net::request_ext(method, url, body_opt, &headers, opts).ok()?
        };

        // The server's verbatim reason phrase; fall back to a synthesized one only when absent.
        let status_text = if resp.status_text.is_empty() {
            reason_phrase(resp.status).to_string()
        } else {
            resp.status_text.clone()
        };
        Some(js::FetchResponse::Http {
            status: resp.status,
            status_text,
            url: resp.final_url,
            content_type: resp.content_type,
            headers: resp.headers,
            body: resp.body,
        })
    })
}

/// Build the cookie getter passed to the JS runtime: given the document URL, returns the
/// cookies that should be visible to `document.cookie` (name=value; ...).
pub(crate) fn build_cookie_getter() -> std::sync::Arc<dyn Fn(&str) -> String + Send + Sync> {
    std::sync::Arc::new(|url: &str| net::cookies_for_document(url))
}

/// Build the cookie setter passed to the JS runtime: given the document URL and a cookie
/// string (from `document.cookie = "..."`), stores it in the shared jar. Returns true on success.
pub(crate) fn build_cookie_setter() -> std::sync::Arc<dyn Fn(&str, &str) -> bool + Send + Sync> {
    std::sync::Arc::new(|url: &str, cookie: &str| net::set_cookie(url, cookie))
}

/// Build the host WebSocket *connector* passed into the JS [`js::Session`]: it backs the real
/// `WebSocket` class. Given `(url, id, evt_tx)` it spawns a dedicated thread running [`net::ws_run`]
/// for the lifetime of that socket and returns the `out` sender the JS side uses to send/close.
/// Returns `Err` only if the thread can't be spawned (in which case the JS object fires
/// onerror/onclose synthetically). Crosses the `js` crate boundary with PRIMITIVE tuple channels
/// only (just like `request_fetcher`), so `js` never depends on `net`.
///
/// Tuple protocol (see [`net::ws_run`]): events `(id, kind, payload)` flow over `evt_tx`; outgoing
/// commands `(kind, payload)` flow over the returned sender.
pub(crate) type WsConnector = std::sync::Arc<
    dyn Fn(
            String,
            String,
            u64,
            std::sync::mpsc::Sender<(u64, u8, String)>,
        ) -> Result<std::sync::mpsc::Sender<(u8, String)>, String>
        + Send
        + Sync,
>;

pub(crate) fn build_ws_connector() -> WsConnector {
    std::sync::Arc::new(
        |url: String,
         protocols: String,
         id: u64,
         evt_tx: std::sync::mpsc::Sender<(u64, u8, String)>|
         -> Result<std::sync::mpsc::Sender<(u8, String)>, String> {
            // The JS side sends/closes through `out_tx`; the worker thread owns `out_rx`.
            let (out_tx, out_rx) = std::sync::mpsc::channel::<(u8, String)>();
            std::thread::Builder::new()
                .name("ws".to_string())
                .spawn(move || {
                    net::ws_run_with_protocols(url, protocols, id, evt_tx, out_rx);
                })
                .map_err(|e| format!("could not start WebSocket thread: {e}"))?;
            Ok(out_tx)
        },
    )
}

/// Parse a flat JSON object of `name -> string-value` (the headers JSON `fetch` builds with
/// `JSON.stringify`) into a `Vec<(name, value)>`. Tolerant: returns an empty vec on any parse
/// problem (a malformed header map shouldn't abort the request).
pub(crate) fn parse_headers_json(s: &str) -> Vec<(String, String)> {
    let s = s.trim();
    let inner = match s.strip_prefix('{').and_then(|r| r.strip_suffix('}')) {
        Some(i) => i.trim(),
        None => return Vec::new(),
    };
    let mut out = Vec::new();
    let bytes = inner.as_bytes();
    let mut i = 0usize;
    // Parse a JSON string starting at `bytes[i] == '"'`, returning (decoded, next_index).
    fn parse_str(bytes: &[u8], mut i: usize) -> Option<(String, usize)> {
        if bytes.get(i) != Some(&b'"') {
            return None;
        }
        i += 1;
        let mut out = String::new();
        while i < bytes.len() {
            let c = bytes[i];
            if c == b'\\' {
                i += 1;
                match bytes.get(i)? {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b't' => out.push('\t'),
                    b'r' => out.push('\r'),
                    b'b' => out.push('\u{8}'),
                    b'f' => out.push('\u{c}'),
                    b'u' => {
                        let hex = std::str::from_utf8(bytes.get(i + 1..i + 5)?).ok()?;
                        let cp = u32::from_str_radix(hex, 16).ok()?;
                        out.push(char::from_u32(cp).unwrap_or('\u{fffd}'));
                        i += 4;
                    }
                    other => out.push(*other as char),
                }
                i += 1;
            } else if c == b'"' {
                return Some((out, i + 1));
            } else {
                // Copy a UTF-8 byte run up to the next escape/quote.
                let start = i;
                while i < bytes.len() && bytes[i] != b'\\' && bytes[i] != b'"' {
                    i += 1;
                }
                out.push_str(std::str::from_utf8(&bytes[start..i]).ok()?);
            }
        }
        None
    }
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] as char).is_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let (key, ni) = match parse_str(bytes, i) {
            Some(r) => r,
            None => break,
        };
        i = ni;
        while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b':') {
            i += 1;
        }
        let (val, ni) = match parse_str(bytes, i) {
            Some(r) => r,
            None => break,
        };
        i = ni;
        out.push((key, val));
        while i < bytes.len() && (bytes[i] == b',' || (bytes[i] as char).is_whitespace()) {
            i += 1;
        }
    }
    out
}

/// JSON-escape a string into `out` (control chars, quotes, backslash). No surrounding quotes.
/// A `"`-quoted, escaped JSON string literal.
pub(crate) fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    json_escape(s, &mut out);
    out.push('"');
    out
}

pub(crate) fn json_escape(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
}

pub(crate) fn append_base64(data: &[u8], out: &mut String) {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    out.reserve(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(A[(n >> 18 & 63) as usize] as char);
        out.push(A[(n >> 12 & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            A[(n >> 6 & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            A[(n & 63) as usize] as char
        } else {
            '='
        });
    }
}

/// Build the JSON response envelope the JS `fetch()` parses into a `Response`. `headers` is the full
/// response header block (lowercased names, combined values); it is emitted as a `headers` array of
/// `[name, value]` pairs so the JS side can populate `Response.headers` / XHR `getResponseHeader`
/// and run the CORS layer (which reads `Access-Control-*` off the response).
pub(crate) fn build_response_envelope(
    ok: bool,
    status: u16,
    status_text: &str,
    url: &str,
    content_type: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> String {
    let mut s = String::with_capacity(body.len() + 256);
    s.push_str("{\"ok\":");
    s.push_str(if ok { "true" } else { "false" });
    s.push_str(",\"status\":");
    s.push_str(&status.to_string());
    s.push_str(",\"statusText\":\"");
    json_escape(status_text, &mut s);
    s.push_str("\",\"url\":\"");
    json_escape(url, &mut s);
    s.push_str("\",\"contentType\":\"");
    json_escape(content_type, &mut s);
    s.push_str("\",\"headers\":[");
    for (i, (name, value)) in headers.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push('[');
        s.push_str(&json_str(name));
        s.push(',');
        s.push_str(&json_str(value));
        s.push(']');
    }
    s.push_str("],\"body\":\"");
    // Keep the text field for XHR and frame/script consumers. Fetch only needs
    // a separate byte representation when UTF-8 decoding would lose data.
    let text = String::from_utf8_lossy(body);
    json_escape(&text, &mut s);
    if matches!(text, std::borrow::Cow::Owned(_)) {
        s.push_str("\",\"bodyBase64\":\"");
        append_base64(body, &mut s);
    }
    s.push_str("\"}");
    s
}

/// A minimal reason-phrase for common HTTP status codes (empty when unknown).
pub(crate) fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "",
    }
}

/// Resolve `href` against `base` using the `url` crate, returning an absolute
/// `http(s)`/`file` URL. Returns `None` for empty/fragment-only hrefs and for non-fetchable
/// schemes (`data:`, `javascript:`, `mailto:`, …) or anything that fails to parse/join.
pub fn resolve_url(base: &str, href: &str) -> Option<String> {
    let trimmed = href.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    for bad in ["javascript:", "data:", "mailto:", "tel:", "blob:", "about:"] {
        if lower.starts_with(bad) {
            return None;
        }
    }
    let base = wurl::Url::parse(base).ok()?;
    let joined = wurl::Url::parse_with_base(trimmed, &base).ok()?;
    match joined.scheme() {
        "ipfs" if base.scheme() == "ipfs" => Some(joined.href()),
        "http" | "https" | "file" => Some(joined.href()),
        _ => None,
    }
}

/// Immediate HTTP(S) redirects only. A delayed refresh requires a timer,
/// and a reload without a new target must not spin the host's load loop.
pub(crate) fn immediate_refresh(doc: &dom::Document, base: &str, current: &str) -> Option<String> {
    let mut stack = vec![doc.root()];
    while let Some(id) = stack.pop() {
        let node = doc.get(id);
        if let dom::NodeData::Element(el) = &node.data {
            if matches!(el.tag.as_str(), "template" | "noscript") {
                continue;
            }
            if el.tag == "meta"
                && el
                    .attrs
                    .get("http-equiv")
                    .is_some_and(|v| v.eq_ignore_ascii_case("refresh"))
            {
                if let Some(target) = el
                    .attrs
                    .get("content")
                    .and_then(|v| refresh_target(v, base))
                {
                    return (target != current).then_some(target);
                }
            }
        }
        stack.extend(node.children.iter().rev().copied());
    }
    None
}

fn refresh_target(content: &str, base: &str) -> Option<String> {
    let (delay, rest) = content.split_once([';', ','])?;
    let delay = delay.trim();
    if delay.is_empty() || !delay.bytes().all(|b| b == b'0') {
        return None;
    }
    let mut raw = rest.trim();
    if let Some(value) = raw
        .get(..3)
        .filter(|s| s.eq_ignore_ascii_case("url"))
        .and_then(|_| raw[3..].trim_start().strip_prefix('='))
    {
        raw = value.trim_start();
    }
    if let Some(quote @ ('\'' | '"')) = raw.chars().next() {
        raw = raw[1..].split(quote).next()?;
    }
    resolve_url(base, raw).filter(|url| url.starts_with("https://") || url.starts_with("http://"))
}

/// Determine the page's base URL: the response's `final_url`, overridden by the `href` of the
/// first `<base href>` element (resolved against `final_url`) if one is present.
pub fn base_url(doc: &dom::Document, final_url: &str) -> String {
    match doc.base_href() {
        Some(href) => resolve_url(final_url, href).unwrap_or_else(|| final_url.to_string()),
        None => final_url.to_string(),
    }
}

/// Walk the DOM in document order, classifying each author style contribution as an inline
/// `<style>` body or an external `<link rel=stylesheet href>` (resolved against `base`).
/// Pure: no fetching, so the ordering/classification is unit-testable without network.
/// Concatenate a `<style>`/`<script>` element's character-data children, stripping an XHTML
/// `<![CDATA[ … ]]>` wrapper (and the legacy `<!-- … -->` comment guard). XHTML files (e.g. WPT's
/// `.xht` reftests) wrap inline CSS/JS in CDATA so the XML parser doesn't treat `&`/`<` as markup,
/// and the wrapper reaches us in one of two shapes depending on which parser ran.
///
/// Served as `text/html`, the lenient HTML parser captures `<style>` as raw text and the markers
/// land literally in the CSS — where they break `@import` extraction (the leading `<![CDATA[` makes
/// the scanner read `@import …;` as a normal rule's prelude and skip it, so the imported sheet is
/// never fetched). Stripping the surrounding wrapper handles that; markers never appear mid-CSS in
/// practice, so the CSS is otherwise intact.
///
/// Served as `application/xhtml+xml`, the XML parser resolves the section properly into a
/// [`dom::NodeData::Cdata`] child, so there is no wrapper to strip but the body is no longer a
/// `Text` node. Both kinds must be concatenated or the entire stylesheet silently vanishes.
pub(crate) fn raw_text_content(doc: &dom::Document, id: dom::NodeId) -> String {
    let mut src = String::new();
    for &child in &doc.get(id).children {
        match &doc.get(child).data {
            dom::NodeData::Text(t) | dom::NodeData::Cdata(t) => src.push_str(t),
            _ => {}
        }
    }
    let trimmed = src.trim();
    for (open, close) in [("<![CDATA[", "]]>"), ("<!--", "-->")] {
        if let Some(inner) = trimmed.strip_prefix(open) {
            return inner.strip_suffix(close).unwrap_or(inner).to_string();
        }
    }
    src
}

pub fn collect_style_sources(doc: &dom::Document, base: &str) -> Vec<StyleSource> {
    style_sources_with_links(doc, base, |_, _, _| {})
}

pub(crate) fn style_sources_with_links(
    doc: &dom::Document,
    base: &str,
    mut link: impl FnMut(dom::NodeId, &str, &str),
) -> Vec<StyleSource> {
    fn walk(
        doc: &dom::Document,
        id: dom::NodeId,
        base: &str,
        out: &mut Vec<StyleSource>,
        link: &mut impl FnMut(dom::NodeId, &str, &str),
    ) {
        if let dom::NodeData::Element(e) = &doc.get(id).data {
            if doc.disabled_stylesheets.contains(&id) {
                return;
            }
            match e.tag.as_str() {
                "style" => {
                    out.push(StyleSource::Inline(
                        raw_text_content(doc, id),
                        e.attrs.get("media").cloned(),
                        doc.stylesheet_root(id),
                    ));
                    return;
                }
                "link" => {
                    if let Some((href, _)) = e.stylesheet_link() {
                        let href = href.trim();
                        let url = if href.starts_with("data:") {
                            Some(href.to_owned())
                        } else {
                            resolve_url(base, href)
                        };
                        if let Some(abs) = url {
                            link(id, href, &abs);
                            out.push(StyleSource::External(
                                abs,
                                e.attrs.get("media").cloned(),
                                doc.stylesheet_root(id),
                            ));
                        }
                    }
                    return;
                }
                _ => {}
            }
        }
        for &child in &doc.get(id).children {
            walk(doc, child, base, out, link);
        }
    }
    let mut out = Vec::new();
    walk(doc, doc.root(), base, &mut out, &mut link);
    out
}

/// Collect author stylesheets in document order: inline `<style>` bodies parsed directly, and
/// external `<link rel=stylesheet>` sheets fetched (against `base`) then parsed. Returns the
/// ordered sheets plus any console notes (skipped/failed/over-limit). External fetches are
/// sequential. The cascade order UA < these (DOM order) < inline `style=""` is preserved
/// because this list is interleaved by document position.
pub fn collect_stylesheets(doc: &dom::Document, base: &str) -> (Vec<css::Stylesheet>, Vec<String>) {
    let mut css = NavigationCss::default();
    let sources = css.document_sources(doc, base, false);
    css.collect(sources, base)
}

/// Reuse downloaded styles across font discovery, navigation and later stylesheet edits.
/// Each pass walks the current sources with its own import cycle guard and limit.
#[derive(Default)]
pub(crate) struct NavigationCss {
    cache_only: bool,
    sources: Vec<StyleSource>,
    base: String,
    bodies: HashMap<String, std::sync::Arc<str>>,
    css_types: HashMap<String, (String, &'static str)>,
    document_encoding: Option<&'static str>,
    link_encodings: HashMap<String, &'static str>,
    // Match parsed external sheets to their decoded source, even when a
    // script inserts a style before them and changes their cascade order.
    external_slots: Vec<(usize, String)>,
    reusable: HashMap<String, (std::sync::Arc<str>, css::Stylesheet)>,
    // Keep one generation of unused parses for Back. Source bytes are
    // compared again after fetching, never used as a response cache.
    previous: HashMap<String, (std::sync::Arc<str>, css::Stylesheet)>,
    // Resource bytes are shared, but each link has its own load lifecycle.
    delivered: HashMap<dom::NodeId, (String, String)>,
    pending: Vec<(dom::NodeId, String, String)>,
}

/// Share downloaded bytes by URL, but keep import deduplication and cycle
/// detection scoped to the enclosing media list.
#[derive(Default)]
struct SheetVisits {
    encoding: Option<&'static str>,
    media: Option<String>,
    shadow_root: Option<dom::NodeId>,
    imports: Vec<std::sync::Arc<str>>,
    active: std::collections::HashSet<String>,
    seen: std::collections::HashSet<SheetKey>,
}

#[derive(Hash, Eq, PartialEq)]
struct SheetKey {
    url: String,
    media: Option<String>,
    imports: Vec<std::sync::Arc<str>>,
    root: Option<dom::NodeId>,
}

// Keep import discovery, fetch limits, and diagnostics on the navigation
// thread. Independent downloads and body parses may finish out of order.
const PARALLEL_SHEET_BYTES: usize = 32 * 1024;
const SHEET_LOOKAHEAD: usize = 5;
type ParseJob = Box<dyn FnOnce() + Send>;

fn can_share_https_connection(first: &str, next: &str) -> bool {
    first != next
        && first.starts_with("https://")
        && wurl::Url::parse(first)
            .is_ok_and(|a| wurl::Url::parse(next).is_ok_and(|b| a.origin() == b.origin()))
}

struct SheetParsers<'scope, 'env> {
    scope: &'scope std::thread::Scope<'scope, 'env>,
    downloads:
        HashMap<String, std::thread::ScopedJoinHandle<'scope, Result<net::Response, String>>>,
    // Wake one same-origin sibling as soon as the first response is drained.
    waiting: Option<(String, std::sync::mpsc::Sender<()>)>,
    limit: usize,
    workers: Vec<std::sync::mpsc::SyncSender<ParseJob>>,
    sheets: Vec<css::Stylesheet>,
    pending: Vec<(usize, std::sync::mpsc::Receiver<css::Stylesheet>)>,
}

impl<'scope, 'env> SheetParsers<'scope, 'env> {
    fn new(scope: &'scope std::thread::Scope<'scope, 'env>) -> Self {
        Self {
            scope,
            downloads: HashMap::new(),
            waiting: None,
            limit: std::thread::available_parallelism().map_or(0, |n| (n.get() - 1).min(3)),
            workers: vec![],
            sheets: vec![],
            pending: vec![],
        }
    }

    // The caller fetches the first sheet. Start up to five siblings while
    // it waits, reserving one visit per outstanding URL against the import cap.
    fn start_siblings<'a>(
        &mut self,
        mut urls: impl Iterator<Item = &'a str>,
        css: &NavigationCss,
        visits: &SheetVisits,
    ) {
        if css.cache_only {
            return;
        }
        let Some(first) = urls.next() else { return };
        let mut siblings = urls.peekable();
        let mut index = 0;
        while let Some(url) = siblings.next() {
            let only_sibling = index == 0 && siblings.peek().is_none();
            index += 1;
            if self.downloads.len() >= SHEET_LOOKAHEAD
                || visits.seen.len() + self.downloads.len() + 1 >= MAX_EXTERNAL_STYLESHEETS
            {
                break;
            }
            if !(url.starts_with("https://") || url.starts_with("http://"))
                || css.bodies.contains_key(url)
                || self.downloads.contains_key(url)
                || visits.seen.iter().any(|key| key.url == url)
            {
                continue;
            }
            let observer = net::NetworkObserver::current();
            let target = url.to_owned();
            // A new TLS connection can cost several round trips. Give just
            // a single sibling a chance to reuse the first socket. Larger
            // groups open parallel connections anyway, so do not serialize
            // a blocking sheet behind the first response.
            let wait = if only_sibling
                && self.waiting.is_none()
                && !css.bodies.contains_key(first)
                && can_share_https_connection(first, url)
            {
                let (tx, rx) = std::sync::mpsc::channel();
                self.waiting = Some((first.to_owned(), tx));
                Some(rx)
            } else {
                None
            };
            if let Ok(job) = std::thread::Builder::new().spawn_scoped(self.scope, move || {
                let _guard = observer.enter();
                if let Some(rx) = wait {
                    // A stalled first sheet must not serialize the downloads.
                    let _ = rx.recv_timeout(std::time::Duration::from_millis(200));
                }
                // Even an independent sibling may reuse the document socket,
                // e.g. when a third-party font sheet precedes the site's CSS.
                net::fetch_page_resource(&target)
            }) {
                self.downloads.insert(url.to_owned(), job);
            }
        }
    }

    fn push(&mut self, text: &str, base: &str, media: &Option<String>) {
        if text.len() >= PARALLEL_SHEET_BYTES && self.limit > 0 {
            // One queued body per worker at most. If all queues are full,
            // parse on the caller instead of accumulating unbounded copies.
            if self.workers.len() < self.limit {
                let (tx, rx) = std::sync::mpsc::sync_channel::<ParseJob>(1);
                if std::thread::Builder::new()
                    .spawn_scoped(self.scope, move || {
                        for parse in rx {
                            parse();
                        }
                    })
                    .is_ok()
                {
                    self.workers.push(tx);
                } else {
                    self.limit = self.workers.len();
                }
            }
            let (tx, rx) = std::sync::mpsc::channel();
            let body = text.to_owned();
            let url = base.to_owned();
            let mut job: ParseJob = Box::new(move || {
                let _ = tx.send(css::parse_with_base(&body, &url));
            });
            // A newly started worker should receive this job even if an older worker has freed its queue slot.
            for worker in self.workers.iter().rev() {
                match worker.try_send(job) {
                    Ok(()) => {
                        self.pending.push((self.sheets.len(), rx));
                        self.sheets.push(css::Stylesheet {
                            owner_media: media.clone(),
                            ..Default::default()
                        });
                        return;
                    }
                    Err(
                        std::sync::mpsc::TrySendError::Full(task)
                        | std::sync::mpsc::TrySendError::Disconnected(task),
                    ) => job = task,
                }
            }
        }
        let mut sheet = css::parse_with_base(text, base);
        sheet.owner_media.clone_from(media);
        self.sheets.push(sheet);
    }

    fn finish(mut self) -> Vec<css::Stylesheet> {
        drop(self.workers);
        for (i, result) in self.pending {
            let mut sheet = result.recv().expect("stylesheet parser stopped");
            sheet.owner_media = self.sheets[i].owner_media.take();
            sheet.import_media = std::mem::take(&mut self.sheets[i].import_media);
            sheet.shadow_root = self.sheets[i].shadow_root;
            self.sheets[i] = sheet;
        }
        self.sheets
    }
}

impl NavigationCss {
    pub(crate) fn recycle(&mut self, styles: &mut [css::Stylesheet]) {
        for (slot, url) in self.external_slots.drain(..) {
            if let (Some(text), Some(sheet)) = (self.bodies.get(&url), styles.get_mut(slot)) {
                self.reusable
                    .insert(url, (text.clone(), std::mem::take(sheet)));
            }
        }
    }

    pub(crate) fn for_navigation(self) -> Self {
        Self {
            reusable: self.reusable,
            previous: self.previous,
            ..Self::default()
        }
    }

    /// Never wait for a stylesheet (including imports) while receiving
    /// the document. Fall back to normal loading on any cache miss.
    pub(crate) fn preview(
        mut self,
        doc: &dom::Document,
        base: &str,
    ) -> Option<(Self, Vec<css::Stylesheet>)> {
        self.cache_only = true;
        let sources = self.document_sources(doc, base, false);
        let (sheets, errors) = self.collect(sources, base);
        self.cache_only = false;
        errors.is_empty().then_some((self, sheets))
    }

    pub(crate) fn refresh(
        &mut self,
        doc: &dom::Document,
        base: &str,
        styles: &mut Vec<css::Stylesheet>,
        console: &mut Vec<String>,
    ) -> bool {
        let sources = self.layout_sources(doc, base);
        if self.base != base || self.sources != sources {
            self.recycle(styles);
            let (updated, messages) = self.collect(sources, base);
            *styles = updated;
            console.extend(messages);
            return true;
        }
        false
    }

    pub(crate) fn layout_sources(&mut self, doc: &dom::Document, base: &str) -> Vec<StyleSource> {
        self.document_sources(doc, base, true)
    }

    /// Read link hints alongside the URL walk, including during preload so a
    /// cached source cannot be decoded differently from the final layout.
    pub(crate) fn document_sources(
        &mut self,
        doc: &dom::Document,
        base: &str,
        track_events: bool,
    ) -> Vec<StyleSource> {
        if track_events {
            self.pending.clear();
        }
        let mut active = std::collections::HashSet::new();
        let mut hints = HashMap::new();
        let sources = style_sources_with_links(doc, base, |id, href, url| {
            if let dom::NodeData::Element(el) = &doc.get(id).data {
                if let Some(name) = el
                    .attrs
                    .get("charset")
                    .and_then(|label| html::encoding_name(label))
                {
                    hints.insert(url.to_owned(), name);
                }
            }
            if !track_events || url.starts_with("data:") {
                return;
            }
            active.insert(id);
            if !self
                .delivered
                .get(&id)
                .is_some_and(|(old_href, old_url)| old_href == href && old_url == url)
            {
                self.pending.push((id, href.to_owned(), url.to_owned()));
            }
        });
        if track_events {
            self.delivered.retain(|id, _| active.contains(id));
        }
        if self.document_encoding != doc.source_encoding || hints != self.link_encodings {
            // CSS imports can depend transitively on their parent's encoding.
            self.bodies.clear();
            self.css_types.clear();
            // Force refresh if the same links acquired a new encoding hint.
            // Keep the old list when removing the last stylesheet so refresh
            // still observes the removal.
            if !sources.is_empty() {
                self.sources.clear();
            }
            self.document_encoding = doc.source_encoding;
            self.link_encodings = hints;
        }
        sources
    }

    // Seed only links from this navigation. The script session checks the
    // element identity, resolved URL and MIME type before using the body.
    pub(crate) fn seed_links(&self, snapshot: &mut js::LayoutSnapshot, styles: &[css::Stylesheet]) {
        let mut slots: HashMap<_, _> = self
            .external_slots
            .iter()
            .map(|(slot, url)| (url, *slot))
            .collect();
        for (id, _, url) in &self.pending {
            if let (Some(text), Some((mime, _))) = (self.bodies.get(url), self.css_types.get(url)) {
                let parsed = slots.remove(url).and_then(|slot| styles.get(slot)).cloned();
                snapshot.linked_styles.push(js::LinkedStyle {
                    node: *id,
                    url: url.clone(),
                    mime: mime.clone(),
                    text: text.clone(),
                    parsed,
                });
            }
        }
    }

    pub(crate) fn take_events(&mut self) -> Vec<(usize, String, bool)> {
        self.pending
            .drain(..)
            .map(|(id, href, url)| {
                let ok = self.bodies.contains_key(&url);
                self.delivered.insert(id, (href.clone(), url));
                (id.0, href, ok)
            })
            .collect()
    }

    pub(crate) fn collect(
        &mut self,
        sources: Vec<StyleSource>,
        base: &str,
    ) -> (Vec<css::Stylesheet>, Vec<String>) {
        let mut console = Vec::new();
        self.external_slots.clear();
        let mut visits = SheetVisits::default();
        let sheets = std::thread::scope(|scope| {
            let mut sheets = SheetParsers::new(scope);
            sheets.start_siblings(
                sources.iter().filter_map(|source| match source {
                    StyleSource::External(url, ..) => Some(url.as_str()),
                    _ => None,
                }),
                self,
                &visits,
            );
            for source in &sources {
                let first = sheets.sheets.len();
                match source {
                    StyleSource::Inline(src, media, root) => {
                        visits.encoding = self.document_encoding;
                        visits.shadow_root = *root;
                        visits.media.clone_from(media);
                        self.process_css_text(src, base, &mut sheets, &mut console, &mut visits);
                    }
                    StyleSource::External(url, media, root) => {
                        visits.encoding = self
                            .link_encodings
                            .get(url)
                            .copied()
                            .or(self.document_encoding);
                        visits.shadow_root = *root;
                        visits.media.clone_from(media);
                        self.fetch_css(url, &mut sheets, &mut console, &mut visits);
                    }
                }
                for sheet in &mut sheets.sheets[first..] {
                    sheet.shadow_root = visits.shadow_root.map(|id| id.0);
                }
            }
            sheets.finish()
        });
        // Bound retention by both the existing sheet count and decoded
        // source size. Larger pages simply reparse on a later revisit.
        const RETURN_SOURCE_BUDGET: usize = 512 * 1024;
        self.previous = std::mem::take(&mut self.reusable);
        if self
            .previous
            .values()
            .map(|(text, _)| text.len())
            .sum::<usize>()
            > RETURN_SOURCE_BUDGET
        {
            self.previous.clear();
        }
        self.sources = sources;
        self.base = base.to_owned();
        self.bodies
            .retain(|url, _| visits.seen.iter().any(|key| &key.url == url));
        self.css_types
            .retain(|url, _| self.bodies.contains_key(url));
        (sheets, console)
    }

    /// Parse `text` (a CSS body fetched/found at URL `base_url`) and append its stylesheet to
    /// `sheets`, but FIRST follow each top-level `@import`: resolve the specifier against `base_url`,
    /// recursively fetch+process it, and include its rules before `text`'s own (CSS precedence:
    /// imported styles come first / lower precedence, in import order). `visits` tracks the
    /// global file count cap and dedup.
    fn process_css_text(
        &mut self,
        text: &str,
        base_url: &str,
        sheets: &mut SheetParsers<'_, '_>,
        console: &mut Vec<String>,
        visits: &mut SheetVisits,
    ) {
        let imports: Vec<_> = style::stylesheet_imports(text)
            .into_iter()
            .map(|(spec, media)| {
                let url = if spec.starts_with("data:") {
                    Ok(spec)
                } else {
                    resolve_url(base_url, &spec).ok_or(spec)
                };
                (url, media)
            })
            .collect();
        let mut imports = imports.into_iter();
        while let Some((import, media)) = imports.next() {
            match import {
                Ok(abs) => {
                    // Refill the download window as earlier imports are consumed.
                    // Only the fetches overlap. Recursion and cascade order stay serial.
                    if !imports.as_slice().is_empty() && sheets.downloads.len() < SHEET_LOOKAHEAD {
                        let next = imports
                            .as_slice()
                            .iter()
                            .take(SHEET_LOOKAHEAD)
                            .filter_map(|(r, _)| r.as_deref().ok());
                        sheets.start_siblings(
                            std::iter::once(abs.as_str()).chain(next),
                            self,
                            visits,
                        );
                    }
                    if let Some(query) = media {
                        visits.imports.push(query.into());
                        self.fetch_css(&abs, sheets, console, visits);
                        visits.imports.pop();
                    } else {
                        self.fetch_css(&abs, sheets, console, visits);
                    }
                }
                Err(spec) => console.push(format!("[skipped @import (unresolvable): {spec}]")),
            }
        }
        // Always fetch through the current navigation and walk imports.
        // Reuse only the parse of identical text with the same URL base.
        if let Some((old, mut sheet)) = self
            .reusable
            .remove(base_url)
            .or_else(|| self.previous.remove(base_url))
        {
            if old.as_ref() == text {
                sheet.owner_media.clone_from(&visits.media);
                sheets.sheets.push(sheet);
                return;
            }
        }
        sheets.push(text, base_url, &visits.media);
    }

    /// Fetch the external CSS at absolute URL `url`, then process it (following its own `@import`s).
    /// Dedups against `visits` and enforces the [`MAX_EXTERNAL_STYLESHEETS`] fetch cap. A failed fetch
    /// is a console note, not a panic.
    fn fetch_css(
        &mut self,
        url: &str,
        sheets: &mut SheetParsers<'_, '_>,
        console: &mut Vec<String>,
        visits: &mut SheetVisits,
    ) {
        // A cycle can add another condition on each traversal, so check
        // ancestors by URL before deduplicating independent import paths.
        if visits.active.contains(url) {
            return;
        }
        let key = SheetKey {
            url: url.to_owned(),
            media: visits.media.clone(),
            imports: visits.imports.clone(),
            root: visits.shadow_root,
        };
        if visits.seen.contains(&key) {
            return;
        }
        let download = sheets.downloads.remove(url);
        if visits.seen.len() + sheets.downloads.len() >= MAX_EXTERNAL_STYLESHEETS {
            console.push(format!(
                "[skipped stylesheet (limit {MAX_EXTERNAL_STYLESHEETS} reached): {url}]"
            ));
            return;
        }
        visits.seen.insert(key);
        let text = if let Some(text) = self.bodies.get(url) {
            std::sync::Arc::clone(text)
        } else {
            let (body, mime) = if let Some(data) = url.strip_prefix("data:") {
                let Some(bytes) = decode_data_url(url) else {
                    return;
                };
                let mime = data.split(',').next().unwrap_or_default().to_owned();
                (bytes, mime)
            } else if self.cache_only {
                let Some(body) = net::cached_body_with_type(url) else {
                    console.push(format!("[uncached stylesheet: {url}]"));
                    return;
                };
                body
            } else {
                let result = match download {
                    Some(job) => job.join().expect("stylesheet download stopped"),
                    None => net::fetch_page_resource(url),
                };
                if let Some((_, tx)) = sheets.waiting.take_if(|(first, _)| first == url) {
                    let _ = tx.send(());
                }
                match result {
                    Ok(resp) => (resp.body, resp.content_type),
                    Err(e) => {
                        console.push(format!("[failed to load stylesheet: {url} — {e}]"));
                        return;
                    }
                }
            };
            let essence = mime.split(';').next().unwrap_or_default().trim();
            if !essence.is_empty() && !essence.eq_ignore_ascii_case("text/css") {
                console.push(format!("[ignored non-CSS stylesheet ({essence}): {url}]"));
                return;
            }
            let (source, encoding) = html::decode_stylesheet(&body, &mime, visits.encoding);
            let text: std::sync::Arc<str> = source.as_ref().into();
            self.css_types.insert(url.to_owned(), (mime, encoding));
            self.bodies.insert(url.to_owned(), text.clone());
            text
        };
        visits.active.insert(url.to_owned());
        let parent_encoding = visits.encoding;
        if let Some((_, encoding)) = self.css_types.get(url) {
            visits.encoding = Some(*encoding);
        }
        self.process_css_text(&text, url, sheets, console, visits);
        visits.encoding = parent_encoding;
        visits.active.remove(url);
        sheets
            .sheets
            .last_mut()
            .unwrap()
            .import_media
            .clone_from(&visits.imports);
        self.external_slots
            .push((sheets.sheets.len() - 1, url.to_owned()));
    }
}

/// Collect ONLY inline `<style>` stylesheets, parsed directly — NO `<link>`/`@import` network
/// fetches. Used for PARTIAL frames during a streaming load so early paints never block on the
/// network: they show page structure plus inline-CSS styling, and the final frame (built with the
/// full [`collect_stylesheets`]) adds external CSS. Inline `@import`s are intentionally NOT followed
/// here (they'd fetch); the cascade still applies its UA stylesheet on top of these.
pub(crate) fn collect_inline_stylesheets(doc: &dom::Document, base: &str) -> Vec<css::Stylesheet> {
    fn walk(doc: &dom::Document, id: dom::NodeId, base: &str, out: &mut Vec<css::Stylesheet>) {
        if let dom::NodeData::Element(e) = &doc.get(id).data {
            if e.tag == "style" && !doc.disabled_stylesheets.contains(&id) {
                // Inline `<style>` resolves relative `url(...)` against the document base URL.
                let mut sheet = css::parse_with_base(&raw_text_content(doc, id), base);
                sheet.owner_media = e.attrs.get("media").cloned();
                sheet.shadow_root = doc.stylesheet_root(id).map(|id| id.0);
                out.push(sheet);
                return; // a <style>'s text body isn't markup
            }
        }
        for &child in &doc.get(id).children {
            walk(doc, child, base, out);
        }
    }
    let mut out = Vec::new();
    walk(doc, doc.root(), base, &mut out);
    out
}

/// Heuristic HTML sniff for responses with an absent/generic `content_type`: true if the parsed
/// document contains any of the structural html/head/body/`<!doctype html>`-derived elements (the
/// lenient parser synthesizes `<html>`/`<head>`/`<body>` for real markup, but a plain-text body
/// parses to bare text under the root with no such elements).
pub(crate) fn document_looks_like_html(doc: &dom::Document) -> bool {
    fn walk(doc: &dom::Document, id: dom::NodeId) -> bool {
        if let dom::NodeData::Element(e) = &doc.get(id).data {
            let t = e.tag.as_str();
            if t == "html" || t == "head" || t == "body" || t == "p" || t == "div" {
                return true;
            }
        }
        doc.get(id).children.iter().any(|&c| walk(doc, c))
    }
    walk(doc, doc.root())
}

/// Walk the DOM in document order collecting `<img>` elements with a resolvable `src`, then
/// fetch + decode each into a [`DecodedImage`] keyed by its DOM node. External images share
/// a bounded worker pool and decoded byte budget. Decode/fetch failures
/// are skipped (with a console note) and never panic. `data:` URLs are decoded inline (base64
/// or percent-encoded); SVG payloads decode but don't raster (`image` has no SVG support).
pub(crate) fn collect_images(
    doc: &dom::Document,
    base: &str,
    console: &mut Vec<String>,
) -> PageImages {
    let mut images = HashMap::new();
    refresh_images(
        doc,
        base,
        console,
        &mut ImageSources::new(),
        &mut images,
        None,
    );
    images
}

impl js::ImagePixels for DecodedImage {
    fn rgba(&self) -> (&[u8], u32, u32) {
        (&self.rgba, self.w, self.h)
    }
    fn svg_texture_size(&self, [width, height]: [Option<u32>; 2]) -> Option<[u32; 2]> {
        self.svg_bytes.as_ref()?;
        let size = match (width, height, self.vector_size.and_then(|s| s.ratio)) {
            (None, None, Some(_)) => [0, 0],
            (Some(w), None, Some(ratio)) => [w, (w as f32 / ratio).round() as u32],
            (None, Some(h), Some(ratio)) => [(h as f32 * ratio).round() as u32, h],
            _ => [width.unwrap_or(self.w), height.unwrap_or(self.h)],
        };
        Some(size)
    }
    fn rasterize_svg(&self, width: u32, height: u32) -> Option<Vec<u8>> {
        let image = decode_svg_sized(self.svg_bytes.as_ref()?, width, height, None)?;
        ((image.w, image.h) == (width, height)).then_some(image.rgba)
    }
}

// Keep response permissions local to this document and request. Identical
// decoded pixels may be reused by the raster cache across different origins.
#[derive(Default)]
struct ImageRequest {
    // None for no-cors, Some(false) for anonymous, Some(true) for credentials.
    cors: Option<bool>,
    read_origin: std::sync::OnceLock<String>,
}
type ImageRequests = HashMap<dom::NodeId, std::sync::Arc<ImageRequest>>;

pub(crate) fn http_origin(url: &str) -> Option<String> {
    let u = wurl::Url::parse(url).ok()?;
    matches!(u.scheme(), "http" | "https").then(|| u.origin())
}

impl ImageRequest {
    fn cors_fetch(&self, url: &str, origin: Option<&str>) -> Option<Result<net::Response, String>> {
        let credentials = self.cors?;
        let origin = origin?;
        if http_origin(url)? == origin {
            return None;
        }
        Some(net::request_ext(
            "GET",
            url,
            None,
            &[("Origin".into(), origin.to_owned())],
            net::RequestOpts {
                credentials,
                follow_redirects: false,
                ..Default::default()
            },
        ))
    }

    fn record(&self, url: &str, response: &net::Response, document: Option<&str>) {
        // The image fetcher does not retain intermediate redirect permissions.
        // Never infer read access from the requested URL alone.
        if response.final_url != url || !(200..300).contains(&response.status) {
            return;
        }
        let Some(origin) = http_origin(url) else {
            return;
        };
        let header = |name: &str| {
            response
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.trim())
        };
        if let (Some(credentials), Some(page)) = (self.cors, document) {
            if origin != page {
                let allowed = header("access-control-allow-origin");
                if (allowed == Some(page)
                    && (!credentials || header("access-control-allow-credentials") == Some("true")))
                    || (!credentials && allowed == Some("*"))
                {
                    let _ = self.read_origin.set(page.to_owned());
                }
                return;
            }
        }
        let _ = self.read_origin.set(origin);
    }
}

#[derive(Default)]
pub(crate) struct ImageSources {
    requests: ImageRequests,
    document_origin: Option<String>,
    pub(crate) sprites: crate::svg::SpriteSheets,
    active: HashMap<dom::NodeId, (String, bool)>,
    lazy: Option<LazyImages>,
    // Once a request has participated in the document walk, removing its
    // element must release the bitmap. A new src can start a detached load.
    connected_revision: HashMap<dom::NodeId, u64>,
}

#[derive(Default)]
struct LazyImages {
    pending: std::collections::HashSet<dom::NodeId>,
    started: std::collections::HashSet<dom::NodeId>,
    last_view: Option<(f32, f32)>,
    downloads: Option<LazyDownloads>,
}

// Workers hold the queue only while taking a URL. Dropping a document
// cancels the remaining queue and disconnects its private result channel.
struct LazyDownloads {
    pending: std::collections::HashSet<String>,
    _queue: std::sync::Arc<std::sync::Mutex<std::vec::IntoIter<String>>>,
    results: std::sync::mpsc::Receiver<(String, Result<DecodedImage, String>)>,
}

impl LazyDownloads {
    fn start(batch: &ImageBatch, images: &PageImages) -> Option<Self> {
        use std::sync::{mpsc, Arc, Mutex};
        // CORS requests carry per-element credentials and must go through
        // the normal request path instead of the URL-only lazy queue.
        if batch
            .targets
            .iter()
            .any(|(id, _, _)| batch.requests.get(id).is_some_and(|r| r.cors.is_some()))
        {
            return None;
        }
        let requests: HashMap<_, _> = batch
            .targets
            .iter()
            .filter_map(|(id, url, _)| Some((url.clone(), batch.requests.get(id)?.clone())))
            .collect();
        let requests = Arc::new(requests);
        let urls: Vec<_> = batch
            .targets
            .iter()
            .map(|(_, url, _)| url.clone())
            .collect();
        let count = urls.len().min(MAX_CONCURRENT_IMAGE_FETCHES);
        let pending = urls.iter().cloned().collect();
        let queue = Arc::new(Mutex::new(urls.into_iter()));
        let budget = Arc::new(ImageBudget::new(images));
        let (send, results) = mpsc::channel();
        let mut started = false;
        for _ in 0..count {
            let queue = Arc::downgrade(&queue);
            let send = send.clone();
            let budget = budget.clone();
            let requests = requests.clone();
            let observer = net::NetworkObserver::current();
            let worker = std::thread::Builder::new()
                .name("lazy-image".into())
                .spawn(move || {
                    let _guard = observer.enter();
                    while let Some(url) = queue.upgrade().and_then(|q| q.lock().ok()?.next()) {
                        let result = net::fetch(&url)
                            .and_then(|response| {
                                if let Some(req) = requests.get(&url) {
                                    req.record(&url, &response, None);
                                }
                                decode_any_image(&response.body, &response.content_type, &url)
                                    .ok_or_else(|| "decode failed".to_owned())
                            })
                            .and_then(|image| budget.retain(image));
                        if send.send((url, result)).is_err() {
                            break;
                        }
                    }
                });
            started |= worker.is_ok();
        }
        started.then_some(Self {
            pending,
            _queue: queue,
            results,
        })
    }
}

impl LazyImages {
    fn admit(&mut self, doc: &dom::Document, id: dom::NodeId) -> bool {
        let dom::NodeData::Element(el) = &doc.get(id).data else {
            return true;
        };
        // Without a reserved box there may be no geometry to observe.
        if el.tag == "img"
            && el
                .attrs
                .get("loading")
                .is_some_and(|s| s.eq_ignore_ascii_case("lazy"))
            && ["width", "height"].iter().all(|key| {
                el.attrs
                    .get(*key)
                    .and_then(|v| v.trim().parse::<u32>().ok())
                    .is_some_and(|n| n > 0)
            })
            && !self.started.contains(&id)
        {
            self.pending.insert(id);
            return false;
        }
        true
    }
}

impl ImageSources {
    pub(crate) fn for_document(url: &str) -> Self {
        Self {
            document_origin: http_origin(url),
            ..Self::for_viewport()
        }
    }

    pub(crate) fn readbacks(
        &self,
        page: &str,
        doc: &dom::Document,
        images: &PageImages,
    ) -> HashMap<usize, js::ImageReadback> {
        let origin = http_origin(page);
        self.active
            .iter()
            .filter_map(|(&id, (url, object))| {
                let image = images.get(&id)?;
                let dom::NodeData::Element(el) = &doc.get(id).data else {
                    return None;
                };
                if *object || el.tag != "img" {
                    return None;
                }
                let clean = url.starts_with("data:")
                    || self
                        .requests
                        .get(&id)
                        .and_then(|r| r.read_origin.get())
                        .is_some_and(|granted| Some(granted) == origin.as_ref());
                Some((
                    id.0,
                    if clean {
                        js::ImageReadback::Clean(image.clone())
                    } else {
                        js::ImageReadback::Restricted
                    },
                ))
            })
            .collect()
    }

    // The active table retains failed requests as well as decoded images.
    // Offscreen candidates are absent and nearby ones can still be in flight.
    pub(crate) fn failed_images(&self, images: &PageImages) -> std::collections::HashSet<usize> {
        let downloads = self.lazy.as_ref().and_then(|lazy| lazy.downloads.as_ref());
        self.active
            .iter()
            .filter_map(|(id, (url, object))| {
                (!object
                    && !images.contains_key(id)
                    && !downloads.is_some_and(|batch| batch.pending.contains(url)))
                .then_some(id.0)
            })
            .collect()
    }

    pub(crate) fn for_viewport() -> Self {
        Self {
            lazy: Some(LazyImages::default()),
            ..Self::default()
        }
    }

    // Only the viewport pass calls this, after the ordinary eager batch.
    // Local images and aliases of ready resources can still resolve inline.
    pub(crate) fn start_nearby(
        &mut self,
        doc: &dom::Document,
        base: &str,
        console: &mut Vec<String>,
        images: &mut PageImages,
    ) -> bool {
        let batch = prepare_images(doc, base, console, self, images);
        if let Some(lazy) = &mut self.lazy {
            if !batch.targets.is_empty()
                && batch.targets.iter().all(|(id, url, object)| {
                    !object
                        && lazy.started.contains(id)
                        && (url.starts_with("https://") || url.starts_with("http://"))
                })
            {
                if let Some(downloads) = LazyDownloads::start(&batch, images) {
                    lazy.downloads = Some(downloads);
                    let mut needs_layout = false;
                    for (id, owner) in batch.aliases {
                        if let Some(bitmap) = images.get(&owner).cloned() {
                            images.insert(id, bitmap);
                            needs_layout = true;
                        }
                    }
                    return !needs_layout;
                }
            }
        }
        load_images(batch, base, console, images);
        false
    }

    pub(crate) fn poll_lazy(&mut self, console: &mut Vec<String>, images: &mut PageImages) -> bool {
        use std::sync::mpsc::TryRecvError;
        let Some(lazy) = &mut self.lazy else {
            return false;
        };
        let Some(downloads) = &mut lazy.downloads else {
            return false;
        };
        let mut changed = false;
        let mut budget = None;
        loop {
            let (url, result) = match downloads.results.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    lazy.downloads = None;
                    lazy.last_view = None;
                    break;
                }
            };
            downloads.pending.remove(&url);
            // A script may have replaced the candidate or removed the node.
            // Match the current request, including any new aliases, and
            // account for other bitmaps added while the download ran.
            let mut nodes = self
                .active
                .iter()
                .filter_map(|(&id, (current, object))| (!object && current == &url).then_some(id))
                .peekable();
            if nodes.peek().is_none() {
                continue;
            }
            match result.and_then(|image| {
                budget
                    .get_or_insert_with(|| ImageBudget::new(images))
                    .retain(image)
            }) {
                Ok(image) => {
                    let bitmap = std::sync::Arc::new(image);
                    for id in nodes {
                        if let std::collections::hash_map::Entry::Vacant(entry) = images.entry(id) {
                            entry.insert(bitmap.clone());
                            changed = true;
                        }
                    }
                }
                Err(error) => {
                    changed = true;
                    console.push(format!("[failed to load image: {url} — {error}]"));
                }
            }
        }
        changed
    }

    pub(crate) fn admit_nearby(
        &mut self,
        root: &layout::LayoutBox,
        x: f32,
        y: f32,
        resized: bool,
    ) -> bool {
        let Some(lazy) = &mut self.lazy else {
            return false;
        };
        if lazy.downloads.is_some()
            || lazy.pending.is_empty()
            || (!resized && lazy.last_view == Some((x, y)))
        {
            return false;
        }
        lazy.last_view = Some((x, y));
        // Prefetch a viewport ahead in either direction. Once started an
        // image stays available when the user scrolls away and back.
        let (w, h, scale) = style::viewport_metrics();
        let (w, h) = (w * scale, h * scale);
        let mut changed = false;
        let mut stack = vec![root];
        while let Some(b) = stack.pop() {
            stack.extend(&b.children);
            let Some(id) = b.node else { continue };
            if !lazy.pending.contains(&id) {
                continue;
            }
            let r = b.dimensions.border_box();
            if r.x + r.width >= x - w
                && r.x <= x + 2. * w
                && r.y + r.height >= y - h
                && r.y <= y + 2. * h
            {
                lazy.pending.remove(&id);
                lazy.started.insert(id);
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn new() -> Self {
        Self::default()
    }
}

pub(crate) fn refresh_images(
    doc: &dom::Document,
    base: &str,
    console: &mut Vec<String>,
    sources: &mut ImageSources,
    images: &mut PageImages,
    cache: Option<&RasterCache>,
) {
    let batch = prepare_images(doc, base, console, sources, images);
    load_images_cached(batch, base, console, images, cache);
}

// A fresh HTTPS connection costs multiple round trips. Give CSS roughly
// half the observed navigation time to release its connection, retaining
// the short-page grace period and bounding the cost of stalled sheets.
fn stylesheet_wait(navigation: std::time::Duration) -> std::time::Duration {
    use std::time::Duration;
    (navigation / 2).clamp(Duration::from_millis(200), Duration::from_millis(500))
}

#[derive(Default)]
pub(crate) struct ImageBatch {
    requests: ImageRequests,
    document_origin: Option<String>,
    pub(crate) after_css: Option<(std::sync::mpsc::Receiver<()>, std::time::Duration)>,
    pub(crate) prefetched: HashMap<String, Result<net::Response, String>>,
    targets: Vec<(dom::NodeId, String, bool)>,
    aliases: Vec<(dom::NodeId, dom::NodeId)>,
}

impl ImageBatch {
    pub(crate) fn has_network_request(&self) -> bool {
        self.targets.iter().any(|(_, url, _)| {
            (url.starts_with("https://") || url.starts_with("http://"))
                && !self.prefetched.contains_key(url)
        })
    }

    pub(crate) fn lone_request(&self) -> Option<String> {
        match self.targets.as_slice() {
            [(_, url, false)]
                if self.aliases.is_empty()
                    && (url.starts_with("http://") || url.starts_with("https://")) =>
            {
                Some(url.clone())
            }
            _ => None,
        }
    }

    // A script can add eager images while the lone parser image is still
    // downloading. Use the normal candidate selection, including lazy loading
    // and aliases. Only overlap the network part of a small batch so decoding
    // and memory accounting still happen after the parser bitmap is installed.
    pub(crate) fn fetch_additions(
        doc: &dom::Document,
        base: &str,
        pending: &str,
    ) -> HashMap<String, Result<net::Response, String>> {
        let batch = prepare_images(
            doc,
            base,
            &mut Vec::new(),
            &mut ImageSources::for_viewport(),
            &mut PageImages::new(),
        );
        if batch.targets.len() > MAX_CONCURRENT_IMAGE_FETCHES {
            return HashMap::new();
        }
        std::thread::scope(|scope| {
            let mut jobs = Vec::new();
            for (_, url, object) in batch.targets {
                if object
                    || url == pending
                    || !(url.starts_with("https://") || url.starts_with("http://"))
                {
                    continue;
                }
                let observer = net::NetworkObserver::current();
                jobs.push(scope.spawn(move || {
                    let _guard = observer.enter();
                    let result = net::fetch_page_image(&url);
                    (url, result)
                }));
            }
            jobs.into_iter().map(|job| job.join().unwrap()).collect()
        })
    }

    // Reserve the document connection for the first image in a small
    // batch. Large batches already use a separate pool.
    pub(crate) fn can_follow_stylesheet(&self, doc: &dom::Document, base: &str) -> bool {
        let [(.., url, false), ..] = self.targets.as_slice() else {
            return false;
        };
        if self.targets.len() > MAX_CONCURRENT_IMAGE_FETCHES
            || !can_share_https_connection(base, url)
        {
            return false;
        }
        (0..doc.len()).any(|i| {
            let dom::NodeData::Element(e) = &doc.get(dom::NodeId(i)).data else {
                return false;
            };
            e.tag == "link"
                && e.stylesheet_link()
                    .and_then(|(href, _)| resolve_url(base, href))
                    .is_some_and(|sheet| can_share_https_connection(&sheet, url))
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.targets.is_empty() && self.aliases.is_empty()
    }
}

// Select responsive candidates on the layout thread, where the viewport
// is installed. Only owned requests cross the worker boundary.
pub(crate) fn prepare_images(
    doc: &dom::Document,
    base: &str,
    console: &mut Vec<String>,
    sources: &mut ImageSources,
    images: &mut PageImages,
) -> ImageBatch {
    // Gather (node, absolute-url) pairs in document order.
    fn walk(
        doc: &dom::Document,
        id: dom::NodeId,
        base: &str,
        out: &mut Vec<(dom::NodeId, String, bool)>,
    ) {
        if let dom::NodeData::Element(e) = &doc.get(id).data {
            // Selected image candidates, and `<object data>` / `<embed src>` (an SVG document context that, unlike
            // an image, loads its external resources — tracked by the `is_object` flag).
            let (attr_url, is_object) = if e.tag.eq_ignore_ascii_case("img") {
                (style::selected_image_source(doc, id), false)
            } else if e.tag == "image"
                && e.namespace.as_deref() == Some("http://www.w3.org/2000/svg")
            {
                // Inline SVG images use the document image loader. External SVG
                // documents remain inert and cannot start nested requests.
                (
                    layout::svg::attr(e, "href").or_else(|| layout::svg::attr(e, "xlink:href")),
                    false,
                )
            } else if e.is_image_input() {
                (
                    e.attrs
                        .get("src")
                        .map(String::as_str)
                        .filter(|url| !url.trim().is_empty()),
                    false,
                )
            } else if e.tag.eq_ignore_ascii_case("video") {
                // A poster is an image request. Never send the video source to the decoder.
                (
                    e.attrs
                        .get("poster")
                        .map(String::as_str)
                        .filter(|url| !url.trim().is_empty()),
                    false,
                )
            } else if e.tag.eq_ignore_ascii_case("object") {
                (e.attrs.get("data").map(String::as_str), true)
            } else if e.tag.eq_ignore_ascii_case("embed") {
                (e.attrs.get("src").map(String::as_str), true)
            } else {
                (None, false)
            };
            if let Some(src) = attr_url {
                let src = src.trim();
                if src.starts_with("data:") {
                    out.push((id, src.to_string(), is_object));
                } else if let Some(abs) = resolve_url(base, src) {
                    out.push((id, abs, is_object));
                }
            }
        }
        for &child in &doc.get(id).children {
            walk(doc, child, base, out);
        }
    }
    let mut targets = Vec::new();
    walk(doc, doc.root(), base, &mut targets);
    // Include explicitly constructed images, but leave inert DOM fragments
    // alone. An image that was subsequently inserted is already in the walk.
    let connected: std::collections::HashSet<_> = targets.iter().map(|t| t.0).collect();
    for (&id, &revision) in doc.constructed_images.iter() {
        if connected.contains(&id) {
            sources.connected_revision.insert(id, revision);
            continue;
        }
        if sources.connected_revision.get(&id) == Some(&revision) {
            continue;
        }
        let Some(src) = style::selected_image_source(doc, id) else {
            continue;
        };
        if src.starts_with("data:") {
            targets.push((id, src.to_owned(), false));
        } else if let Some(url) = resolve_url(base, src) {
            targets.push((id, url, false));
        }
    }
    if let Some(lazy) = &mut sources.lazy {
        lazy.pending.clear();
        targets.retain(|(id, url, object)| {
            *object
                || url.starts_with("data:")
                || sources.active.contains_key(id)
                || lazy.admit(doc, *id)
        });
    }
    // Within each priority, keep unchanged decoded requests ahead of new ones.
    // Otherwise inserting images earlier in the DOM can erase visible bitmaps.
    // Stable sorting preserves document order among equally ranked requests.
    let requests = &mut sources.requests;
    let document_origin = sources.document_origin.clone();
    let mode = |id: dom::NodeId| match &doc.get(id).data {
        dom::NodeData::Element(el) if el.tag == "img" => el
            .attrs
            .get("crossorigin")
            .map(|v| v.eq_ignore_ascii_case("use-credentials")),
        _ => None,
    };
    let sources = &mut sources.active;
    if targets.len() > MAX_IMAGES {
        targets.sort_by_key(|(id, url, object)| {
            let dom::NodeData::Element(el) = &doc.get(*id).data else {
                return (1, true);
            };
            let priority = match el.attrs.get("fetchpriority") {
                Some(p) if p.eq_ignore_ascii_case("high") => 0,
                Some(p) if p.eq_ignore_ascii_case("low") => 2,
                _ => 1,
            };
            let loaded = images.contains_key(id)
                && sources
                    .get(id)
                    .is_some_and(|(old, kind)| old == url && kind == object);
            (priority, !loaded)
        });
    }
    // Repeated raster data URLs (for example, texture atlas tiles) share
    // a decode and a budget slot. SVG and embedded documents keep their
    // independent contexts. Include request mode in both alias keys.
    let inline_raster = |url: &str| {
        url.strip_prefix("data:")
            .and_then(|data| data.split([';', ',']).next())
            .is_some_and(|mime| {
                [
                    "image/png",
                    "image/jpeg",
                    "image/webp",
                    "image/gif",
                    "image/avif",
                    "image/bmp",
                ]
                .iter()
                .any(|m| mime.eq_ignore_ascii_case(m))
            })
    };
    let mut slots = 0;
    let mut admitted = std::collections::HashSet::new();
    targets.retain(|(id, url, object)| {
        if !object {
            if !url.starts_with("data:") {
                return true;
            }
            if inline_raster(url) {
                let key = (url.clone(), mode(*id));
                if admitted.contains(&key) {
                    return true;
                }
                if slots < MAX_IMAGES {
                    admitted.insert(key);
                }
            }
        }
        if slots == MAX_IMAGES {
            if sources.is_empty() {
                console.push(format!(
                    "[skipped image (limit {MAX_IMAGES} reached): {url}]"
                ));
            }
            return false;
        }
        slots += 1;
        true
    });
    if targets.len() == sources.len()
        && targets.iter().all(|(id, url, object)| {
            sources
                .get(id)
                .is_some_and(|(old, kind)| old == url && kind == object)
                && requests.get(id).is_some_and(|r| r.cors == mode(*id))
        })
    {
        return ImageBatch::default();
    }
    // Keep failed attempts too, so unrelated layout changes don't retry broken URLs.
    // Remove only managed entries: the same bitmap table also holds child frames.
    let next: HashMap<_, _> = targets
        .iter()
        .map(|(id, url, object)| (*id, (url.clone(), *object)))
        .collect();
    requests.retain(|id, req| {
        next.contains_key(id) && next.get(id) == sources.get(id) && req.cors == mode(*id)
    });
    for id in sources.keys() {
        if !requests.contains_key(id) {
            images.remove(id);
        }
    }
    // Prefer an unchanged node as the owner, including a previous
    // failed attempt. Otherwise the first requester performs the fetch.
    let mut owners = HashMap::new();
    targets.retain(|(id, url, object)| {
        if !requests.contains_key(id) {
            return true;
        }
        if !object && (!url.starts_with("data:") || inline_raster(url)) {
            owners.insert((url.clone(), mode(*id)), *id);
        }
        false
    });
    let mut aliases = Vec::new();
    targets.retain(|(id, url, object)| {
        if *object || (url.starts_with("data:") && !inline_raster(url)) {
            return true;
        }
        let owner = *owners.entry((url.clone(), mode(*id))).or_insert(*id);
        if owner == *id {
            return true;
        }
        aliases.push((*id, owner));
        false
    });
    let mut batch_requests = ImageRequests::new();
    for (id, _, _) in &targets {
        let req = std::sync::Arc::new(ImageRequest {
            cors: mode(*id),
            ..Default::default()
        });
        requests.insert(*id, req.clone());
        batch_requests.insert(*id, req);
    }
    for (id, owner) in &aliases {
        requests.insert(*id, requests[owner].clone());
    }
    *sources = next;
    ImageBatch {
        requests: batch_requests,
        document_origin,
        targets,
        aliases,
        ..Default::default()
    }
}

// Limit retained raster data across refreshes. Temporary decoder allocations
// and compressed responses are separate from this budget.
struct ImageBudget(std::sync::Mutex<usize>);

pub(crate) fn remaining_image_bytes(images: &PageImages) -> usize {
    let mut seen = std::collections::HashSet::new();
    images
        .values()
        .filter(|image| seen.insert(std::sync::Arc::as_ptr(image)))
        .fold(MAX_IMAGE_BYTES, |left, image| {
            left.saturating_sub(ImageBudget::bytes(image))
        })
}

impl ImageBudget {
    fn new(images: &PageImages) -> Self {
        Self(remaining_image_bytes(images).into())
    }

    fn bytes(image: &DecodedImage) -> usize {
        image.rgba.len()
            + image.svg_bytes.as_ref().map_or(0, |bytes| bytes.len())
            + image
                .animation
                .as_ref()
                .map_or(0, gif::Playback::frame_bytes)
    }

    fn retain<T: std::borrow::Borrow<DecodedImage>>(&self, image: T) -> Result<T, String> {
        let bytes = Self::bytes(image.borrow());
        let mut left = self.0.lock().unwrap();
        *left = left
            .checked_sub(bytes)
            .ok_or_else(|| "decoded image budget exceeded".to_string())?;
        Ok(image)
    }
}

// Per-engine reuse of immutable raster images. Fetch first so freshness,
// credentials and network observation stay with net. Compare the encoded
// bytes too, since a URL can return different images on every navigation.
#[derive(Default)]
pub(crate) struct RasterCache(std::sync::Mutex<std::collections::VecDeque<CachedRaster>>);

struct CachedRaster {
    svg: bool,
    url: String,
    encoded: std::sync::Arc<[u8]>,
    image: std::sync::Arc<DecodedImage>,
}

impl CachedRaster {
    fn bytes(&self) -> usize {
        self.url.len() + self.encoded.len() + self.image.rgba.len()
    }
}

impl RasterCache {
    fn eligible(url: &str, headers: &[(String, String)]) -> bool {
        (url.starts_with("https://") || url.starts_with("http://"))
            && !headers.iter().any(|(name, value)| {
                name.eq_ignore_ascii_case("cache-control")
                    && value.split(',').any(|v| {
                        v.split('=')
                            .next()
                            .unwrap_or_default()
                            .trim()
                            .eq_ignore_ascii_case("no-store")
                    })
            })
    }

    fn decode(&self, url: &str, bytes: &[u8], svg: bool) -> Option<std::sync::Arc<DecodedImage>> {
        // Keep the usual quarter-page budget for small images. Allow one
        // larger raster to share a hard half-page ceiling on revisits.
        self.decode_with_limit(url, bytes, svg, MAX_IMAGE_BYTES / 4, MAX_IMAGE_BYTES / 2)
    }

    fn decode_with_limit(
        &self,
        url: &str,
        bytes: &[u8],
        svg: bool,
        limit: usize,
        ceiling: usize,
    ) -> Option<std::sync::Arc<DecodedImage>> {
        {
            let mut entries = self.0.lock().unwrap();
            if let Some(i) = entries.iter().position(|e| e.url == url) {
                let entry = entries.remove(i).unwrap();
                if entry.svg == svg && &*entry.encoded == bytes {
                    let hit = entry.image.clone();
                    entries.push_back(entry);
                    return Some(hit);
                }
            }
        }
        // Keep decoding outside the lock so parallel downloads stay independent.
        let image = std::sync::Arc::new(if svg {
            decode_any_image(bytes, "image/svg+xml", url)?
        } else {
            decode_image(bytes)?
        });
        if image.animation.is_none() && bytes.len() + image.rgba.len() + url.len() <= ceiling {
            let entry = CachedRaster {
                svg,
                url: url.to_owned(),
                encoded: image.svg_bytes.clone().unwrap_or_else(|| bytes.into()),
                image: image.clone(),
            };
            let mut entries = self.0.lock().unwrap();
            // Two oversized entries cannot coexist. Replace the old one
            // directly so it doesn't force eviction of all smaller icons.
            if entry.bytes() > limit {
                entries.retain(|e| e.bytes() <= limit);
            }
            let mut total = entry.bytes();
            // A single photo can consume most of the normal budget and
            // evict its neighbouring images every visit. Give the largest
            // raster its own allowance even when it fits the budget alone.
            let mut largest = total;
            for cached in entries.iter() {
                let size = cached.bytes();
                total += size;
                largest = largest.max(size);
            }
            while entries.len() >= 256
                || total > ceiling
                || (total > limit && (largest <= limit / 2 || total - largest > limit))
            {
                let size = entries.pop_front().unwrap().bytes();
                total -= size;
                if size == largest {
                    largest = entries
                        .iter()
                        .map(CachedRaster::bytes)
                        .fold(entry.bytes(), usize::max);
                }
            }
            entries.push_back(entry);
        }
        Some(image)
    }
}

pub(crate) fn load_images(
    batch: ImageBatch,
    base: &str,
    console: &mut Vec<String>,
    images: &mut PageImages,
) {
    load_images_cached(batch, base, console, images, None);
}

pub(crate) fn load_images_cached(
    ImageBatch {
        targets,
        aliases,
        requests,
        document_origin,
        mut after_css,
        mut prefetched,
    }: ImageBatch,
    base: &str,
    console: &mut Vec<String>,
    images: &mut PageImages,
    cache: Option<&RasterCache>,
) {
    if targets.is_empty() && aliases.is_empty() {
        return;
    }

    // An object/embed SVG (vs a raster/img source) is decoded with its background applied.
    fn decode_src(
        bytes: &[u8],
        ctype: &str,
        url: &str,
        is_object: bool,
        base: &str,
        cache: Option<&RasterCache>,
    ) -> Option<std::sync::Arc<DecodedImage>> {
        let ct = ctype.to_ascii_lowercase();
        let path = url
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let svg = is_svg_source(&ct, &path, bytes);
        // Object backgrounds can depend on external resources and the
        // document base. Only standalone image SVGs are self-contained.
        if svg && is_object {
            return decode_svg_object(bytes, base).map(Into::into);
        }
        match cache {
            Some(cache) => cache.decode(url, bytes, svg),
            None if svg => decode_any_image(bytes, ctype, url).map(Into::into),
            None => decode_image(bytes).map(Into::into),
        }
    }

    // `data:` images decode inline (no I/O); network images are fetched concurrently across a
    // small pool of scoped threads, since they're independent and order doesn't matter.
    let (data_targets, net_targets): (Vec<_>, Vec<_>) = targets
        .into_iter()
        .partition(|(_, url, _)| url.starts_with("data:"));

    let mut results = Vec::new();
    let budget = ImageBudget::new(images);
    for (node, url, is_object) in data_targets {
        let r = decode_data_url(&url)
            .ok_or_else(|| "malformed data: URL".to_string())
            .and_then(|b| {
                decode_src(&b, "", &url, is_object, base, None)
                    .ok_or_else(|| "decode failed".to_string())
            });
        results.push((node, url, r.and_then(|image| budget.retain(image))));
    }

    if !net_targets.is_empty() {
        // Share work so a slow response doesn't stall a whole chunk of thumbnails.
        // While CSS owns the document connection, start the other images
        // in the batch pool. Only one worker waits, outside the queue lock.
        let separate = after_css.is_some() || net_targets.len() > MAX_CONCURRENT_IMAGE_FETCHES;
        let n_threads = net_targets.len().min(MAX_CONCURRENT_IMAGE_FETCHES + 1);
        let queue = std::sync::Mutex::new(net_targets.into_iter().map(move |target| {
            let response = if target.2 {
                None
            } else {
                prefetched.remove(&target.1)
            };
            (target, after_css.take(), response)
        }));
        std::thread::scope(|s| {
            let handles: Vec<_> = (0..n_threads)
                .map(|_| {
                    let (queue, budget) = (&queue, &budget);
                    let requests = &requests;
                    let origin = document_origin.as_deref();
                    let observer = net::NetworkObserver::current();
                    s.spawn(move || {
                        let _scope = observer.enter();
                        std::iter::from_fn(|| queue.lock().unwrap().next())
                            .map(|((node, url, is_object), wait, response)| {
                                let fetch = if let Some((rx, navigation)) = wait {
                                    if net::has_resource_validator(&url) {
                                        // Revalidate in the image pool without competing for
                                        // the blocking stylesheet's connection.
                                        net::fetch_batch_image
                                    } else {
                                        let _ = rx.recv_timeout(stylesheet_wait(navigation));
                                        net::fetch_page_image
                                    }
                                } else if separate {
                                    net::fetch_batch_image
                                } else {
                                    net::fetch_page_image
                                };
                                let request = requests.get(&node);
                                let r = request
                                    .and_then(|req| req.cors_fetch(&url, origin))
                                    .or(response)
                                    .unwrap_or_else(|| fetch(&url))
                                    .and_then(|resp| {
                                        if is_object && !(200..300).contains(&resp.status) {
                                            return Err(format!(
                                                "HTTP error status {}",
                                                resp.status
                                            ));
                                        }
                                        if let Some(req) = request {
                                            req.record(&url, &resp, origin);
                                        }
                                        decode_src(
                                            &resp.body,
                                            &resp.content_type,
                                            &url,
                                            is_object,
                                            base,
                                            cache.filter(|_| {
                                                RasterCache::eligible(&url, &resp.headers)
                                            }),
                                        )
                                        .ok_or_else(|| "decode failed".to_string())
                                    });
                                (node, url, r.and_then(|image| budget.retain(image)))
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            for h in handles {
                results.extend(h.join().unwrap_or_default());
            }
        });
    }

    for (node, url, r) in results {
        match r {
            Ok(img) => {
                images.insert(node, img);
            }
            Err(e) => {
                let label = if url.starts_with("data:") {
                    "data: image"
                } else {
                    &url
                };
                console.push(format!("[failed to load image: {label} — {e}]"));
            }
        }
    }
    for (node, owner) in aliases {
        if let Some(bitmap) = images.get(&owner).cloned() {
            images.insert(node, bitmap);
        }
    }
}

/// Keep a PNG's intrinsic size if its metadata is valid but the frame cannot be decoded.
fn decode_png(bytes: &[u8]) -> Option<image::DynamicImage> {
    use image::{ImageDecoder, ImageError};

    let reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if u64::from(w) * u64::from(h) > MAX_IMAGE_PIXELS {
        return None;
    }
    match image::DynamicImage::from_decoder(decoder) {
        Ok(image) => Some(image),
        Err(ImageError::Decoding(_)) => Some(image::DynamicImage::new_rgba8(w, h)),
        Err(ImageError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
            Some(image::DynamicImage::new_rgba8(w, h))
        }
        Err(_) => None,
    }
}

/// Decode raster image bytes into straight-alpha RGBA8. Returns `None` on unrecoverable failure or if
/// the decoded image would exceed [`MAX_IMAGE_PIXELS`]. Never panics.
pub(crate) fn decode_image(bytes: &[u8]) -> Option<DecodedImage> {
    if bytes.get(4..12) == Some(b"ftypavif") {
        return crate::avif::decode(bytes);
    }
    // The `image` crate has no JPEG XL decoder, so route `.jxl` bytes to `jxl-oxide` (pure Rust).
    if is_jxl(bytes) {
        return decode_jxl(bytes);
    }
    if bytes.starts_with(b"GIF89a") || bytes.starts_with(b"GIF87a") {
        return crate::gif::decode(bytes);
    }
    let dynimg = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        decode_png(bytes)?
    } else {
        use image::ImageDecoder;
        let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()?
            .into_decoder()
            .ok()?;
        let (w, h) = decoder.dimensions();
        if u64::from(w) * u64::from(h) > MAX_IMAGE_PIXELS {
            return None;
        }
        let orientation = decoder.orientation().ok();
        let mut image = image::DynamicImage::from_decoder(decoder).ok()?;
        if let Some(orientation) = orientation {
            image.apply_orientation(orientation);
        }
        image
    };
    let w = dynimg.width();
    let h = dynimg.height();
    if (w as u64) * (h as u64) > MAX_IMAGE_PIXELS {
        return None;
    }
    let rgba = dynimg.into_rgba8();
    Some(DecodedImage {
        half: Default::default(),
        vector_size: None,
        svg_bytes: None,
        animation: None,
        rgba: rgba.into_raw(),
        w,
        h,
    })
}

/// Max favicon download size — favicons are tiny; this caps abuse without rejecting real icons.
pub(crate) const MAX_FAVICON_BYTES: usize = 2 * 1024 * 1024;
/// Pixel size favicons are decoded/rasterized to for the tab + address-bar slot (covers 2× of the
/// ~16pt UI icon; the shell downsamples to fit).
pub(crate) const FAVICON_PX: u32 = 32;

/// Whether `url`'s path has a known image extension (used to render direct image navigations even
/// when the server sends a generic content-type).
pub(crate) fn url_has_image_extension(url: &str) -> bool {
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    [
        ".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".ico", ".svg", ".avif", ".jxl", ".tif",
        ".tiff",
    ]
    .iter()
    .any(|ext| path.ends_with(ext))
}

/// Whether `url`'s path ends with an XML-document extension (used only when the server sends no
/// usable content type — otherwise the content type decides).
pub(crate) fn url_has_xml_extension(url: &str) -> bool {
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    [".svg", ".xhtml", ".xml", ".xht"]
        .iter()
        .any(|ext| path.ends_with(ext))
}

/// Append the response as a single text node. Parsing it as markup would
/// interpret tags and entities and lose a leading newline inside the pre.
pub(crate) fn plain_text_document(bytes: &[u8]) -> dom::Document {
    let mut doc = html::parse(
        r#"<!doctype html><html><head></head><body><pre style="white-space:pre-wrap;overflow-wrap:break-word;font:13px monospace"></pre></body></html>"#,
    );
    let pre = (0..doc.len())
        .map(dom::NodeId)
        .find(|&id| matches!(&doc.get(id).data, dom::NodeData::Element(el) if el.tag == "pre"))
        .expect("plain text viewer has a pre");
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    let text = String::from_utf8_lossy(bytes)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    doc.append_child(pre, dom::NodeData::Text(text));
    doc
}

/// A minimal generated document that displays `url` as a centered image on a neutral backdrop —
/// the "image viewer" real browsers show when you navigate straight to an image file.
pub(crate) fn image_viewer_html(url: &str) -> String {
    // Escape the few characters that would break the `src="..."` attribute.
    let safe = url.replace('&', "&amp;").replace('"', "&quot;");
    format!(
        "<!DOCTYPE html><html><head><meta name=\"color-scheme\" content=\"light dark\"></head>\
         <body style=\"margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:#2b2b2b\">\
         <img src=\"{safe}\" style=\"max-width:100%;height:auto\"></body></html>"
    )
}

/// Resolve the page's favicon URL: the first `<link rel~="icon">` href (or a `data:` icon),
/// resolved against `base`; otherwise the origin's `/favicon.ico`. `None` when no http(s) origin can
/// be derived (e.g. a `file://` page with no explicit icon link).
pub(crate) fn resolve_favicon_url(doc: &dom::Document, base: &str, page: &str) -> Option<String> {
    let mut stack = vec![doc.root()];
    while let Some(id) = stack.pop() {
        let node = doc.get(id);
        stack.extend(node.children.iter().rev().copied());
        let dom::NodeData::Element(e) = &node.data else {
            continue;
        };
        if !e.tag.eq_ignore_ascii_case("link")
            || !e.attrs.get("rel").is_some_and(|rel| {
                rel.split_ascii_whitespace()
                    .any(|t| t.eq_ignore_ascii_case("icon"))
            })
        {
            continue;
        }
        let Some(href) = e.attrs.get("href").map(|h| h.trim()) else {
            continue;
        };
        if href.starts_with("data:") {
            return Some(href.to_owned());
        }
        if let Some(url) = resolve_url(base, href) {
            if !url.starts_with("file:") || page.starts_with("file:") {
                return Some(url);
            }
        }
    }
    // Fallback to <origin>/favicon.ico, but only for http(s) pages.
    let parsed = wurl::Url::parse(page).ok()?;
    match parsed.scheme() {
        "http" | "https" => wurl::Url::parse_with_base("/favicon.ico", &parsed)
            .ok()
            .map(|u| u.href()),
        _ => None,
    }
}

/// Decode a local or inline favicon. Handles raster formats (ICO/PNG/JPEG/GIF/WebP)
/// via the image decoder and SVG via the engine's own rasterizer; `data:` icons decode inline.
/// Best-effort: any failure (network, unsupported format, decode error) returns `None`.
pub(crate) fn fetch_favicon(url: &str, font: Option<&SystemFont>) -> Option<DecodedImage> {
    // Bytes + a lowercased content-type/MIME hint.
    let (bytes, ctype) = if url.starts_with("data:") {
        let mime = url
            .get("data:".len()..)?
            .split([';', ','])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if url.len() > MAX_FAVICON_BYTES * 3 {
            return None;
        }
        (decode_data_url(url)?, mime)
    } else {
        let resp = net::fetch(url).ok()?;
        if !(200..300).contains(&resp.status) {
            return None;
        }
        (resp.body, resp.content_type.to_ascii_lowercase())
    };
    decode_favicon(url, bytes, &ctype, font)
}

pub(crate) fn decode_favicon(
    url: &str,
    bytes: Vec<u8>,
    ctype: &str,
    font: Option<&SystemFont>,
) -> Option<DecodedImage> {
    if bytes.is_empty() || bytes.len() > MAX_FAVICON_BYTES {
        return None;
    }
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if is_svg_source(ctype, &path, &bytes) {
        decode_svg_sized(&bytes, FAVICON_PX, FAVICON_PX, font)
    } else {
        let mut icon = decode_image(&bytes)?;
        if icon.w.max(icon.h) > FAVICON_PX {
            let pixels = image::RgbaImage::from_raw(icon.w, icon.h, icon.rgba)?;
            let small = image::DynamicImage::ImageRgba8(pixels).thumbnail(FAVICON_PX, FAVICON_PX);
            icon.w = small.width();
            icon.h = small.height();
            icon.rgba = small.into_rgba8().into_raw();
        }
        Some(icon)
    }
}

/// Decode image bytes whose format may be SVG (which the `image` crate can't handle) — used by
/// `<img>` collection. Raster formats go through [`decode_image`]; SVG is parsed and rasterized at
/// its intrinsic size via the engine's own renderer (text in SVG images isn't drawn — no font is
/// threaded into the off-main-thread image fetch). `ctype` is the response content-type (may be
/// empty for `data:` URLs), `url` the source URL (for the `.svg` extension hint).
pub(crate) fn decode_any_image(bytes: &[u8], ctype: &str, url: &str) -> Option<DecodedImage> {
    let source = decode_image_source(bytes, ctype, url)?;
    let mut bitmap = std::sync::Arc::unwrap_or_clone(source.bitmap);
    if bitmap.vector_size.is_none() && (source.ratio_only || source.ratio.is_none()) {
        bitmap.vector_size = Some(layout::VectorSize {
            width: source.natural_size.0,
            height: source.natural_size.1,
            ratio: source.ratio,
        });
    }
    Some(bitmap)
}

/// The bitmap is a bounded sample. Its rounded dimensions need not have
/// the intrinsic aspect ratio used by CSS to size a vector background.
pub(crate) struct ImageSource {
    /// Small SVGs can discard their DOM after rasterization.
    pub(crate) is_svg: bool,
    pub(crate) ratio_only: bool,
    pub(crate) natural_size: (Option<f32>, Option<f32>),
    pub(crate) vector: Option<Box<VectorBackground>>,
    pub(crate) bitmap: std::sync::Arc<DecodedImage>,
    pub(crate) ratio: Option<f32>,
}

pub(crate) struct VectorBackground {
    pub doc: dom::Document,
    pub root: dom::NodeId,
    pub font: Option<SystemFont>,
}

pub(crate) fn decode_image_source(bytes: &[u8], ctype: &str, url: &str) -> Option<ImageSource> {
    decode_source(bytes, ctype, url, None, true)
}

pub(crate) fn decode_image_source_with_font(
    bytes: &[u8],
    ctype: &str,
    url: &str,
    font: Option<&SystemFont>,
) -> Option<ImageSource> {
    decode_source(bytes, ctype, url, font, false)
}

fn decode_source(
    bytes: &[u8],
    ctype: &str,
    url: &str,
    font: Option<&SystemFont>,
    retain_svg: bool,
) -> Option<ImageSource> {
    let ct = ctype.to_ascii_lowercase();
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if is_svg_source(&ct, &path, bytes) {
        decode_svg_image(bytes, font, retain_svg)
    } else {
        Some(ImageSource::raster(decode_image(bytes)?.into()))
    }
}

impl ImageSource {
    fn raster(bitmap: std::sync::Arc<DecodedImage>) -> Self {
        Self {
            is_svg: false,
            ratio_only: false,
            natural_size: (Some(bitmap.w as f32), Some(bitmap.h as f32)),
            vector: None,
            ratio: Some(bitmap.w as f32 / bitmap.h.max(1) as f32),
            bitmap,
        }
    }
}

// Raster pixels are independent of document state. Keep SVG text and
// vector geometry on the layout thread with the current page's font.
pub(crate) enum BackgroundDownload {
    Raster(std::sync::Arc<DecodedImage>),
    Svg(Vec<u8>),
}

impl BackgroundDownload {
    pub(crate) fn fetch(url: &str, cache: &RasterCache) -> Option<Self> {
        // Reuse idle parser image connections without taking the document's
        // stylesheet and font socket during a preview.
        let response = net::fetch_batch_image(url).ok()?;
        let path = url.split(['?', '#']).next()?.to_ascii_lowercase();
        if is_svg_source(
            &response.content_type.to_ascii_lowercase(),
            &path,
            &response.body,
        ) {
            return Some(Self::Svg(response.body));
        }
        let bitmap = if RasterCache::eligible(url, &response.headers) {
            cache.decode(url, &response.body, false)?
        } else {
            decode_image(&response.body)?.into()
        };
        Some(Self::Raster(bitmap))
    }

    pub(crate) fn finish(self, font: Option<&SystemFont>) -> Option<ImageSource> {
        match self {
            Self::Raster(bitmap) => Some(ImageSource::raster(bitmap)),
            Self::Svg(bytes) => decode_svg_image(&bytes, font, false),
        }
    }
}

/// Whether a fetched resource is SVG, by content-type, `.svg` extension, or a markup sniff.
fn is_svg_source(ctype: &str, path: &str, bytes: &[u8]) -> bool {
    ctype.contains("svg") || path.ends_with(".svg") || bytes_look_like_svg(bytes)
}

/// Heuristic sniff for SVG markup (covers responses served with a wrong/missing content-type).
fn bytes_look_like_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(512)];
    let s = String::from_utf8_lossy(head);
    let s = s.trim_start();
    s.starts_with("<svg")
        || ((s.starts_with("<?xml") || s.starts_with("<!--")) && s.contains("<svg"))
}

/// The node id of the first `<svg>` element anywhere in `doc`.
fn find_svg_root(doc: &dom::Document, id: dom::NodeId) -> Option<dom::NodeId> {
    if let dom::NodeData::Element(e) = &doc.get(id).data {
        if e.tag.eq_ignore_ascii_case("svg") {
            return Some(id);
        }
    }
    for &c in &doc.get(id).children {
        if let Some(s) = find_svg_root(doc, c) {
            return Some(s);
        }
    }
    None
}

/// Parse standalone SVG markup and rasterize its first `<svg>` element to a `w`×`h` bitmap.
pub(crate) fn decode_svg_sized(
    bytes: &[u8],
    w: u32,
    h: u32,
    font: Option<&SystemFont>,
) -> Option<DecodedImage> {
    let markup = String::from_utf8_lossy(bytes);
    let doc = html::parse(&markup);
    let svg_id = find_svg_root(&doc, doc.root())?;
    Some(crate::svg::rasterize_svg(&doc, svg_id, w, h, font, None))
}

pub(crate) const SVG_SAMPLE_EDGE: u32 = 1024;

/// Bound raster memory while preserving the aspect ratio used by image layout.
fn svg_bitmap_size(width: f32, height: f32) -> (u32, u32) {
    let scale = (SVG_SAMPLE_EDGE as f32 / width.max(height)).min(1.);
    let pixels = |length: f32| ((length * scale).round() as u32).clamp(1, SVG_SAMPLE_EDGE);
    (pixels(width), pixels(height))
}

/// Parse standalone SVG markup and rasterize it at its intrinsic size (from width/height/viewBox),
/// clamped so a missing/huge size can't blow up memory. For `<img src="*.svg">`.
fn decode_svg_image(
    bytes: &[u8],
    font: Option<&SystemFont>,
    retain_svg: bool,
) -> Option<ImageSource> {
    let markup = String::from_utf8_lossy(bytes);
    let doc = html::parse(&markup);
    let svg_id = find_svg_root(&doc, doc.root())?;
    let dom::NodeData::Element(el) = &doc.get(svg_id).data else {
        return None;
    };
    let length = |name| layout::svg::attr(el, name).and_then(layout::svg::parse_len);
    let natural_size = (length("width"), length("height"));
    let ratio = crate::svg::intrinsic_ratio(el);
    let ratio_only = ratio.is_some() && natural_size == (None, None);
    // A single definite dimension and a viewBox determine the other
    // dimension. Rasterize in that aspect ratio to avoid letterboxing.
    let (iw, ih) = match (natural_size, ratio) {
        ((Some(w), None), Some(r)) => (w, w / r),
        ((None, Some(h)), Some(r)) => (h * r, h),
        _ => crate::svg::intrinsic_size(el),
    };
    let (w, h) = svg_bitmap_size(iw, ih);
    let mut bitmap = crate::svg::rasterize_svg(&doc, svg_id, w, h, font, None);
    if let (None, Some(width), Some(height), Some(ratio)) = (
        ratio,
        natural_size.0,
        natural_size.1,
        layout::svg::view_box_ratio(el),
    ) {
        bitmap.vector_size = Some(layout::VectorSize {
            width: Some(width),
            height: Some(height),
            ratio: Some(ratio),
        });
    }
    if retain_svg && w.max(h) < SVG_SAMPLE_EDGE {
        bitmap.svg_bytes = Some(bytes.into());
    }
    // Keep the vector geometry when the bounded sample lost detail.
    let vector = (iw.round() > w as f32 || ih.round() > h as f32).then(|| {
        Box::new(VectorBackground {
            doc,
            root: svg_id,
            font: font.cloned(),
        })
    });
    Some(ImageSource {
        natural_size,
        is_svg: true,
        ratio_only,
        ratio,
        bitmap: bitmap.into(),
        vector,
    })
}

/// Parse standalone SVG markup for an `<object>`/`<embed>` (a document context, unlike `<img>`):
/// rasterize the SVG and composite the CSS `background-color` / `background-image` declared by its
/// inline `<style>` underneath it (SVG-as-document loads external resources; SVG-as-image does not).
/// `base` resolves a relative `background-image` URL.
fn decode_svg_object(bytes: &[u8], base: &str) -> Option<DecodedImage> {
    let markup = String::from_utf8_lossy(bytes);
    let doc = html::parse(&markup);
    let svg_id = find_svg_root(&doc, doc.root())?;
    let dom::NodeData::Element(el) = &doc.get(svg_id).data else {
        return None;
    };
    let length = |name| layout::svg::attr(el, name).and_then(layout::svg::parse_len);
    let vector_size = layout::VectorSize {
        width: length("width"),
        height: length("height"),
        ratio: crate::svg::intrinsic_ratio(el),
    };
    let (iw, ih) = crate::svg::intrinsic_size(el);
    let (w, h) = svg_bitmap_size(iw, ih);
    let fg = crate::svg::rasterize_svg(&doc, svg_id, w, h, None, None);

    // Inline stylesheet → the SVG root's background. We don't run a full cascade here; scan the
    // collected `<style>` text for `background-color` / `background-image` declarations.
    let css = collect_svg_style_text(&doc, svg_id);
    let mut backdrop = vec![0u8; (w as usize) * (h as usize) * 4];
    if let Some((r, g, b, a)) = css_background_color(&css) {
        for px in backdrop.as_chunks_mut::<4>().0 {
            px[0] = r;
            px[1] = g;
            px[2] = b;
            px[3] = a;
        }
    }
    if let Some(url) = css_background_image_url(&css) {
        if let Some(abs) = resolve_url(base, &url) {
            if let Ok(resp) = net::fetch(&abs) {
                if let Some(bg) = decode_any_image(&resp.body, &resp.content_type, &abs) {
                    // background-position 0 0, natural size (background-size auto), drawn once.
                    for y in 0..h.min(bg.h) {
                        for x in 0..w.min(bg.w) {
                            let s = ((y * bg.w + x) * 4) as usize;
                            let d = ((y * w + x) * 4) as usize;
                            let sa = bg.rgba[s + 3] as u32;
                            if sa == 0 {
                                continue;
                            }
                            // Source-over onto the (possibly colored) backdrop.
                            for c in 0..3 {
                                let sc = bg.rgba[s + c] as u32;
                                let dc = backdrop[d + c] as u32;
                                let da = backdrop[d + 3] as u32;
                                let out = (sc * sa + dc * da * (255 - sa) / 255) / 255;
                                backdrop[d + c] = out.min(255) as u8;
                            }
                            let da = backdrop[d + 3] as u32;
                            backdrop[d + 3] = (sa + da * (255 - sa) / 255).min(255) as u8;
                        }
                    }
                }
            }
        }
    }
    // Composite the rasterized SVG foreground over the backdrop.
    for i in 0..(w as usize * h as usize) {
        let o = i * 4;
        let fa = fg.rgba[o + 3] as u32;
        if fa == 0 {
            continue;
        }
        for c in 0..3 {
            let fc = fg.rgba[o + c] as u32;
            let bc = backdrop[o + c] as u32;
            let ba = backdrop[o + 3] as u32;
            backdrop[o + c] = ((fc * fa + bc * ba * (255 - fa) / 255) / 255).min(255) as u8;
        }
        let ba = backdrop[o + 3] as u32;
        backdrop[o + 3] = (fa + ba * (255 - fa) / 255).min(255) as u8;
    }
    Some(DecodedImage {
        half: Default::default(),
        vector_size: Some(vector_size),
        svg_bytes: None,
        animation: None,
        rgba: backdrop,
        w,
        h,
    })
}

/// Concatenate the text of every `<style>` element within the SVG subtree (Text + CDATA bodies).
fn collect_svg_style_text(doc: &dom::Document, root: dom::NodeId) -> String {
    let mut out = String::new();
    fn walk(doc: &dom::Document, id: dom::NodeId, out: &mut String) {
        if let dom::NodeData::Element(e) = &doc.get(id).data {
            if e.tag.eq_ignore_ascii_case("style") {
                for &c in &doc.get(id).children {
                    match &doc.get(c).data {
                        dom::NodeData::Text(t) | dom::NodeData::Cdata(t) => out.push_str(t),
                        _ => {}
                    }
                }
            }
        }
        for &c in &doc.get(id).children {
            walk(doc, c, out);
        }
    }
    walk(doc, root, &mut out);
    out
}

/// Extract the first `background-image: url(...)` URL from a CSS string (quotes/whitespace stripped).
fn css_background_image_url(css: &str) -> Option<String> {
    let lower = css.to_ascii_lowercase();
    let i = lower.find("background-image")?;
    let rest = &css[i..];
    let u = rest.find("url(")?;
    let inner = &rest[u + 4..];
    let end = inner.find(')')?;
    let url = inner[..end]
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .trim();
    if url.is_empty() {
        None
    } else {
        Some(url.to_string())
    }
}

/// Extract a `background-color` value from a CSS string as RGBA (named/hex/rgb only).
fn css_background_color(css: &str) -> Option<(u8, u8, u8, u8)> {
    let lower = css.to_ascii_lowercase();
    let i = lower.find("background-color")?;
    let rest = &css[i + "background-color".len()..];
    let colon = rest.find(':')?;
    let val = &rest[colon + 1..];
    let end = val.find([';', '}']).unwrap_or(val.len());
    crate::canvas::parse_css_color_pub(val[..end].trim()).map(|c| (c.r, c.g, c.b, c.a))
}

/// Whether `bytes` look like a JPEG XL stream: either the raw codestream marker (`FF 0A`) or the
/// ISOBMFF container's signature box (`00000000C 'JXL ' 0D 0A 87 0A`).
pub(crate) fn is_jxl(bytes: &[u8]) -> bool {
    const CONTAINER: [u8; 12] = [
        0x00, 0x00, 0x00, 0x0C, b'J', b'X', b'L', b' ', 0x0D, 0x0A, 0x87, 0x0A,
    ];
    bytes.starts_with(&[0xFF, 0x0A]) || bytes.starts_with(&CONTAINER)
}

/// Decode a JPEG XL image to straight-alpha RGBA8 via `jxl-oxide`. The decoder yields interleaved
/// `f32` samples in `[0, 1]` with 1 (gray), 2 (gray+alpha), 3 (RGB) or 4 (RGBA) channels; we expand
/// each to RGBA8. Returns `None` on a decode failure or if the image exceeds [`MAX_IMAGE_PIXELS`].
pub(crate) fn decode_jxl(bytes: &[u8]) -> Option<DecodedImage> {
    let image = jxl_oxide::JxlImage::builder().read(bytes).ok()?;
    let w = image.width();
    let h = image.height();
    if (w as u64) * (h as u64) > MAX_IMAGE_PIXELS {
        return None;
    }
    let render = image.render_frame(0).ok()?;
    let fb = render.image_all_channels();
    let channels = fb.channels();
    if channels == 0 {
        return None;
    }
    let buf = fb.buf();
    let px = (w as usize).checked_mul(h as usize)?;
    if buf.len() < px * channels {
        return None;
    }
    let to_u8 = |f: f32| (f.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    let mut rgba = Vec::with_capacity(px * 4);
    for i in 0..px {
        let base = i * channels;
        let (r, g, b, a) = match channels {
            1 => {
                let v = to_u8(buf[base]);
                (v, v, v, 255)
            }
            2 => {
                let v = to_u8(buf[base]);
                (v, v, v, to_u8(buf[base + 1]))
            }
            3 => (
                to_u8(buf[base]),
                to_u8(buf[base + 1]),
                to_u8(buf[base + 2]),
                255,
            ),
            _ => (
                to_u8(buf[base]),
                to_u8(buf[base + 1]),
                to_u8(buf[base + 2]),
                to_u8(buf[base + 3]),
            ),
        };
        rgba.extend_from_slice(&[r, g, b, a]);
    }
    Some(DecodedImage {
        half: Default::default(),
        vector_size: None,
        svg_bytes: None,
        animation: None,
        rgba,
        w,
        h,
    })
}

/// The fragment is outside the payload and
/// percent escapes are decoded before interpreting a final base64 marker.
pub(crate) fn data_payload(url: &str) -> Option<(&str, Vec<u8>)> {
    let url = url.split('#').next()?;
    let (meta, payload) = url.get(5..)?.split_once(',')?;
    let mut meta = meta.trim();
    let mut bytes = percent_decode(payload);
    if let Some((mime, encoding)) = meta.rsplit_once(';') {
        if encoding.trim().eq_ignore_ascii_case("base64") {
            meta = mime.trim_end();
            bytes.retain(|b| !b.is_ascii_whitespace());
            let encoded = std::str::from_utf8(&bytes).ok()?;
            let unpadded = if encoded.len() % 4 == 0 {
                encoded
                    .strip_suffix("==")
                    .or_else(|| encoded.strip_suffix('='))
                    .unwrap_or(encoded)
            } else {
                encoded
            };
            if unpadded.len() % 4 == 1
                || !unpadded
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
            {
                return None;
            }
            bytes = base64_decode(unpadded)?;
        }
    }
    Some((meta, bytes))
}

fn data_response(method: &str, url: &str) -> Option<String> {
    let url = url.split('#').next()?;
    let (meta, mut bytes) = data_payload(url)?;
    let mime = if meta.starts_with(';') {
        format!("text/plain{meta}")
    } else if meta.contains('/') && !meta.contains(['\r', '\n']) {
        meta.to_owned()
    } else {
        "text/plain;charset=US-ASCII".to_owned()
    };
    if method == "HEAD" {
        bytes.clear();
    }
    Some(build_response_envelope(
        true,
        200,
        "OK",
        url,
        &mime,
        &[],
        &bytes,
    ))
}

/// Decode a `data:[<mediatype>][;base64],<data>` URL into its raw bytes. Returns `None` if it
/// isn't a well-formed data URL. (SVG data URLs decode fine here but won't raster — `image`
/// has no SVG support — and are dropped at the `decode_image` step.)
pub(crate) fn decode_data_url(url: &str) -> Option<Vec<u8>> {
    let rest = url.strip_prefix("data:")?;
    let comma = rest.find(',')?;
    let meta = &rest[..comma];
    let payload = &rest[comma + 1..];
    if meta.split(';').any(|t| t.eq_ignore_ascii_case("base64")) {
        if payload.contains('%') {
            base64_decode(std::str::from_utf8(&percent_decode(payload)).ok()?)
        } else {
            base64_decode(payload)
        }
    } else {
        Some(percent_decode(payload))
    }
}

/// Minimal standard/URL-safe base64 decoder (ignores padding/whitespace). No external dep.
pub(crate) fn base64_decode(s: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a' + 26) as u32,
            b'0'..=b'9' => (c - b'0' + 52) as u32,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        })
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut buf, mut bits) = (0u32, 0u32);
    for &c in s.as_bytes() {
        if c == b'=' || c.is_ascii_whitespace() {
            continue;
        }
        buf = (buf << 6) | val(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

/// Percent-decode bytes (`%HH`), passing other bytes through.
pub(crate) fn percent_decode(s: &str) -> Vec<u8> {
    fn hex(c: u8) -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// Draw a single run at `(x, baseline)` with optional synthetic weight
/// and `letter_spacing` px added per character.
/// Returns the final pen x (end of the run), used to size text-decoration underlines.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_run(
    fb: &mut Framebuffer,
    font: &dyn GlyphRasterizer,
    text: &str,
    x: f32,
    baseline_y: f32,
    px: f32,
    color: Color,
    bold: bool,
    italic: bool,
    letter_spacing: f32,
) -> f32 {
    draw_run_with_fill(
        fb,
        font,
        text,
        x,
        baseline_y,
        px,
        color,
        bold,
        italic,
        letter_spacing,
        0.,
        None,
        None,
        false,
        layout::GlyphRotation::None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_run_with_fill(
    fb: &mut Framebuffer,
    font: &dyn GlyphRasterizer,
    text: &str,
    x: f32,
    baseline_y: f32,
    px: f32,
    color: Color,
    bold: bool,
    italic: bool,
    letter_spacing: f32,
    word_spacing: f32,
    fill: Option<&dyn Fn(i32, i32) -> Color>,
    mut underline: Option<&mut Underline>,
    mask: bool,
    rotation: layout::GlyphRotation,
) -> f32 {
    let mut pen = x;
    font::emoji::runs(text, |text, emoji| {
        if let Some(id) = emoji {
            font::emoji::draw(fb, id, pen, baseline_y, px, color.a);
            pen += px + letter_spacing;
            return;
        }
        // Split only at spaced separators so shaping within words stays intact.
        let mut draw_part = |text: &str, start: f32| {
            draw_text_spaced(
                fb,
                font,
                text,
                start,
                baseline_y,
                px,
                color,
                bold,
                italic,
                letter_spacing,
                fill,
                underline.as_deref_mut(),
                mask,
                rotation,
            )
        };
        if word_spacing == 0. {
            pen = draw_part(text, pen);
        } else {
            for part in text.split_inclusive([' ', '\u{a0}']) {
                pen = draw_part(part, pen);
                if part.ends_with([' ', '\u{a0}']) {
                    pen += word_spacing;
                }
            }
        }
    });
    pen
}

#[cfg(test)]
mod image_budget_tests {
    use super::*;

    #[test]
    fn refreshed_images_reuse_decodes_but_still_fetch_each_document() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(2, 3)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            let bytes = png.into_inner();
            for policy in ["no-cache", "no-cache", "no-store", "no-cache", "no-store"] {
                let (mut socket, _) = listener.accept().unwrap();
                let mut buf = [0; 2048];
                assert!(socket.read(&mut buf).unwrap() > 0);
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nCache-Control: {policy}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len()).unwrap();
                socket.write_all(&bytes).unwrap();
            }
        });
        let cache = RasterCache::default();
        let doc = html::parse(r#"<img src="logo.png">"#);
        let load = || {
            let mut images = PageImages::new();
            refresh_images(
                &doc,
                &base,
                &mut Vec::new(),
                &mut ImageSources::new(),
                &mut images,
                Some(&cache),
            );
            images.into_values().next().unwrap()
        };
        let first = load();
        assert!(std::sync::Arc::ptr_eq(&first, &load()));
        assert!(!std::sync::Arc::ptr_eq(&first, &load()));
        let background = || {
            BackgroundDownload::fetch(&format!("{base}logo.png"), &cache)
                .unwrap()
                .finish(None)
                .unwrap()
                .bitmap
        };
        assert!(std::sync::Arc::ptr_eq(&first, &background()));
        assert!(!std::sync::Arc::ptr_eq(&first, &background()));
        server.join().unwrap();
    }

    #[test]
    fn cached_rasters_require_identical_bytes_and_count_toward_page_limit() {
        let png = |color: u8| {
            let mut data = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(1, 1, image::Rgba([color, 0, 0, 255]))
                .write_to(&mut data, image::ImageFormat::Png)
                .unwrap();
            data.into_inner()
        };
        let cache = RasterCache::default();
        let url = "https://example.org/image.png";
        let red = png(255);
        let first = cache.decode(url, &red, false).unwrap();
        let hit = cache.decode(url, &red, false).unwrap();
        assert!(std::sync::Arc::ptr_eq(&first, &hit));
        assert!(ImageBudget(3.into()).retain(hit).is_err());
        let changed = cache.decode(url, &png(0), false).unwrap();
        assert_eq!(changed.rgba[0], 0);
        assert_eq!(first.rgba[0], 255);
        assert!(cache.decode(url, b"broken", false).is_none());
        assert!(RasterCache::eligible(url, &[]));
        assert!(!RasterCache::eligible(
            url,
            &[("cache-control".into(), "private, NO-STORE".into())]
        ));
        assert!(!RasterCache::eligible("file:///photo.png", &[]));
    }

    #[test]
    fn sampled_svg_derives_the_missing_dimension_from_the_viewbox() {
        for (attr, expected) in [("width='20px'", (20., 40.)), ("height='20px'", (10., 20.))] {
            let markup = format!("<svg {attr} viewBox='0 0 50 100'></svg>");
            let doc = html::parse(&markup);
            let id = find_svg_root(&doc, doc.root()).unwrap();
            let dom::NodeData::Element(el) = &doc.get(id).data else {
                panic!()
            };
            assert_eq!(crate::svg::intrinsic_size(el), expected);
        }
    }

    #[test]
    fn sampled_svg_preserves_degenerate_dimensions_and_fallback_ratio() {
        let image = decode_any_image(
            br#"<svg width="0" height="20" viewBox="0 0 50 100"/>"#,
            "image/svg+xml",
            "",
        )
        .unwrap();
        assert_eq!(
            image.vector_size,
            Some(layout::VectorSize {
                width: Some(0.),
                height: Some(20.),
                ratio: Some(0.5)
            })
        );
    }

    #[test]
    fn sampled_svg_preserves_zero_and_missing_dimensions() {
        let image = decode_any_image(br#"<svg width="0px"/>"#, "image/svg+xml", "").unwrap();
        assert_eq!(
            image.vector_size,
            Some(layout::VectorSize {
                ratio: None,
                width: Some(0.),
                height: None
            })
        );
    }

    #[test]
    fn standalone_svg_cache_preserves_ratio_and_checks_decoder_and_content() {
        let cache = RasterCache::default();
        let url = "https://example.org/icon";
        let icon = br#"<svg viewBox="0 0 20 10"><rect width="20" height="10" fill="red"/></svg>"#;
        let first = cache.decode(url, icon, true).unwrap();
        assert_eq!(first.vector_size.and_then(|s| s.ratio), Some(2.));
        assert!(std::sync::Arc::ptr_eq(
            &first,
            &cache.decode(url, icon, true).unwrap()
        ));
        let changed = cache
            .decode(url, br#"<svg viewBox="0 0 10 20"/>"#, true)
            .unwrap();
        assert_eq!(changed.vector_size.and_then(|s| s.ratio), Some(0.5));
        assert_eq!(first.vector_size.and_then(|s| s.ratio), Some(2.));
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(1, 1)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        assert!(cache.decode(url, png.get_ref(), false).is_some());
        assert!(cache.decode(url, png.get_ref(), true).is_none());
    }

    #[test]
    fn raster_cache_bounds_encoded_and_decoded_bytes_together() {
        let cache = RasterCache::default();
        let svg = br#"<svg width="4" height="4"/>"#;
        let limit = svg.len() + 4 * 4 * 4 + 1;
        let load = |url| {
            cache
                .decode_with_limit(url, svg, true, limit, limit)
                .unwrap()
        };
        let first = load("a");
        assert!(std::sync::Arc::ptr_eq(&first, &load("a")));
        let second = load("b");
        assert!(!std::sync::Arc::ptr_eq(&first, &load("a")));
        assert!(!std::sync::Arc::ptr_eq(&second, &load("b")));
        // An oversized entry still decodes, without displacing a hot hit.
        let hot = load("b");
        let large = load("long");
        assert!(!std::sync::Arc::ptr_eq(&large, &load("long")));
        assert!(std::sync::Arc::ptr_eq(&hot, &load("b")));
    }

    #[test]
    fn raster_cache_shares_a_bounded_allowance_with_one_large_image() {
        let cache = RasterCache::default();
        let png = |side| {
            let mut data = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(side, side)
                .write_to(&mut data, image::ImageFormat::Png)
                .unwrap();
            data.into_inner()
        };
        let small = png(2);
        let large = png(16);
        let limit = small.len() + 16 + 1;
        let ceiling = limit + large.len() + 1024 + 1;
        let load = |url, bytes: &[u8]| {
            cache
                .decode_with_limit(url, bytes, false, limit, ceiling)
                .unwrap()
        };
        let icon = load("a", &small);
        let first = load("b", &large);
        assert!(std::sync::Arc::ptr_eq(&first, &load("b", &large)));
        let replacement = load("c", &large);
        assert!(std::sync::Arc::ptr_eq(&icon, &load("a", &small)));
        assert_eq!(std::sync::Arc::strong_count(&first), 1);
        let oversized = load("d", &png(32));
        assert_eq!(std::sync::Arc::strong_count(&oversized), 1);
        assert!(std::sync::Arc::ptr_eq(&replacement, &load("c", &large)));
        load("e", &small);
        assert_eq!(std::sync::Arc::strong_count(&icon), 1);
        assert!(std::sync::Arc::ptr_eq(&replacement, &load("c", &large)));
    }

    #[test]
    fn stylesheet_data_urls_respect_content_types() {
        let doc = html::parse("<link rel='appendix stylesheet' href='data:text/css,p%7Bcolor:green%7D'><link rel=stylesheet href='data:text/html,p%7Bcolor:red%7D'>");
        let (sheets, messages) = collect_stylesheets(&doc, "https://example.test/");
        assert_eq!(sheets.len(), 1);
        assert_eq!(sheets[0].rules.len(), 1);
        assert!(messages.iter().any(|s| s.contains("non-CSS")));
    }

    #[test]
    fn favicon_resolves_links_against_base_and_fallback_against_page() {
        let page = "https://example.test/path/";
        let base = "https://cdn.test/assets/";
        let doc = html::parse("<link rel=apple-touch-icon href='touch.png'><link rel=icon href='file:///private.png'><link rel='shortcut Icon' href='tab.ico'>");
        assert_eq!(
            resolve_favicon_url(&doc, base, page).as_deref(),
            Some("https://cdn.test/assets/tab.ico")
        );
        let empty = html::parse("<title>No icon</title>");
        assert_eq!(
            resolve_favicon_url(&empty, base, page).as_deref(),
            Some("https://example.test/favicon.ico")
        );
        assert!(resolve_favicon_url(&empty, base, "file:///index.html").is_none());
    }

    #[test]
    fn favicon_downsamples_large_ico_and_ignores_invalid_data() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(64, 64, image::Rgba([20, 40, 80, 255]))
            .write_to(&mut bytes, image::ImageFormat::Ico)
            .unwrap();
        let mut url = String::from("data:image/x-icon;base64,");
        append_base64(bytes.get_ref(), &mut url);
        let icon = fetch_favicon(&url, None).unwrap();
        assert_eq!((icon.w, icon.h), (32, 32));
        assert_eq!(&icon.rgba[..4], &[20, 40, 80, 255]);
        assert!(fetch_favicon("data:image/png,broken", None).is_none());
    }

    #[test]
    fn data_url_decodes_percent_escapes_before_base64() {
        assert_eq!(
            decode_data_url("data:image/png;base64,%2Fw%3D%3D"),
            Some(vec![255])
        );
    }

    #[test]
    fn dominant_raster_shares_space_with_smaller_images_on_revisit() {
        let cache = RasterCache::default();
        let photo = br#"<svg width="8" height="8"/>"#;
        let icon = br#"<svg width="4" height="4"/>"#;
        let limit = photo.len() + 8 * 8 * 4 + 2;
        let load = |url, bytes: &[u8]| {
            cache
                .decode_with_limit(url, bytes, true, limit, 2 * limit)
                .unwrap()
        };
        let first = load("a", icon);
        let large = load("b", photo);
        let last = load("c", icon);
        assert!(std::sync::Arc::ptr_eq(&first, &load("a", icon)));
        assert!(std::sync::Arc::ptr_eq(&large, &load("b", photo)));
        assert!(std::sync::Arc::ptr_eq(&last, &load("c", icon)));
        // Once the photo ages out, small images stay within the normal budget.
        for url in ["d", "e", "f", "g"] {
            load(url, icon);
        }
        let entries = cache.0.lock().unwrap();
        assert!(!entries.iter().any(|e| e.url == "b"));
        assert!(entries.iter().map(CachedRaster::bytes).sum::<usize>() <= limit);
    }

    #[test]
    fn raster_cache_evicts_cold_entries_first() {
        let mut data = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(1, 1)
            .write_to(&mut data, image::ImageFormat::Png)
            .unwrap();
        let bytes = data.into_inner();
        let cache = RasterCache::default();
        for i in 0..256 {
            cache.decode(&i.to_string(), &bytes, false).unwrap();
        }
        cache.decode("0", &bytes, false).unwrap();
        cache.decode("256", &bytes, false).unwrap();
        let entries = cache.0.lock().unwrap();
        assert_eq!(entries.len(), 256);
        assert!(entries.iter().any(|e| e.url == "0"));
        assert!(!entries.iter().any(|e| e.url == "1"));
    }

    #[test]
    fn webgl_inline_raster_sources_share_a_decode_across_the_image_limit() {
        let red = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
        let doc = html::parse(&format!(
            "<body>{}",
            format!("<img src='{red}'>").repeat(MAX_IMAGES + 8)
        ));
        let mut log = vec![];
        let mut images = PageImages::new();
        let batch = prepare_images(
            &doc,
            "https://example.org/",
            &mut log,
            &mut ImageSources::new(),
            &mut images,
        );
        assert_eq!(batch.targets.len(), 1);
        assert_eq!(batch.aliases.len(), MAX_IMAGES + 7);
        load_images(batch, "https://example.org/", &mut log, &mut images);
        assert_eq!(images.len(), MAX_IMAGES + 8);
        assert!(images
            .values()
            .all(|image| std::sync::Arc::ptr_eq(image, images.values().next().unwrap())));
        assert!(log.is_empty());
    }

    #[test]
    fn catalog_admits_distinct_thumbnails_and_aliases_beyond_256() {
        let mut html = String::from("<body>");
        for i in 0..300 {
            html.push_str(&format!("<img src='{i}.png'>"));
        }
        html.push_str("<img src='0.png'>");
        let doc = html::parse(&html);
        let mut log = Vec::new();
        let batch = prepare_images(
            &doc,
            "https://example.org/",
            &mut log,
            &mut ImageSources::new(),
            &mut PageImages::new(),
        );
        assert_eq!(batch.targets.len(), 300);
        assert_eq!(batch.aliases.len(), 1);
        assert_eq!(batch.aliases[0].1, batch.targets[0].0);
        assert!(log.is_empty());
    }

    #[test]
    fn retained_aliases_count_once_and_failed_reservations_leave_room() {
        let image = std::sync::Arc::new(DecodedImage {
            rgba: vec![0; 4],
            w: 1,
            h: 1,
            half: Default::default(),
            vector_size: None,
            svg_bytes: None,
            animation: None,
        });
        let images = PageImages::from([
            (dom::NodeId(1), image.clone()),
            (dom::NodeId(2), image.clone()),
        ]);
        let budget = ImageBudget::new(&images);
        assert_eq!(budget.0.into_inner().unwrap(), MAX_IMAGE_BYTES - 4);
        let budget = ImageBudget(4.into());
        let mut large = (*image).clone();
        large.rgba.resize(8, 0);
        large.w = 2;
        assert!(budget.retain(large).is_err());
        assert!(budget.retain((*image).clone()).is_ok());
        assert!(budget.retain((*image).clone()).is_err());
    }
}

#[cfg(test)]
mod sheet_parser_tests {
    use super::*;

    #[test]
    fn leading_utf8_signature_does_not_hide_stylesheet_imports() {
        let (text, _) = html::decode_stylesheet(
            b"\xef\xbb\xbf@import url(//example.test/font.css);.book{}",
            "",
            None,
        );
        assert_eq!(css::extract_imports(&text), ["//example.test/font.css"]);
        assert_eq!(
            &*html::decode_stylesheet("a\u{feff}{}".as_bytes(), "", None).0,
            "a\u{feff}{}"
        );
    }

    #[test]
    fn stylesheet_links_and_imports_inherit_their_resource_encoding() {
        let doc = html::parse(
            r#"<link rel="stylesheet" charset="Shift_JIS" href="data:text/css,.%95%BD%98a%7Bcolor:green%7D">
            <link rel="stylesheet" href="data:text/css;charset=windows-1252,%40import%20%27data:text/css,.caf%25E9%257Bcolor:lime%257D%27;%20.a%7Bcolor:red%7D">"#,
        );
        let (sheets, errors) = collect_stylesheets(&doc, "https://example.test/");
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(sheets.len(), 3);
        assert_eq!(sheets[0].rules[0].selectors, [".平和"]);
        assert_eq!(sheets[1].rules[0].selectors, [".café"]);
    }

    #[test]
    fn refresh_removes_the_last_link_with_a_charset_hint() {
        let doc = html::parse(
            r#"<link rel="stylesheet" charset="Shift_JIS" href="data:text/css,a%7Bcolor:red%7D">"#,
        );
        let mut css = NavigationCss::default();
        let mut sheets = Vec::new();
        let mut messages = Vec::new();
        let base = "https://example.test/";
        assert!(css.refresh(&doc, base, &mut sheets, &mut messages));
        assert_eq!(sheets.len(), 1);
        assert!(css.refresh(&html::parse(""), base, &mut sheets, &mut messages));
        assert!(sheets.is_empty());
    }

    #[test]
    fn stylesheet_wait_tracks_navigation_but_bounds_slow_sheets() {
        use std::time::Duration;
        for (navigation, expected) in [(0, 200), (180, 200), (640, 320), (5000, 500)] {
            assert_eq!(
                stylesheet_wait(Duration::from_millis(navigation)),
                Duration::from_millis(expected)
            );
        }
    }

    #[test]
    fn leading_image_can_follow_css_only_on_the_same_https_origin() {
        let base = "https://example.org/";
        let doc = html::parse("<link rel=stylesheet href=/site.css><img src=/logo.png>");
        let mut batch = ImageBatch::default();
        let image = (
            dom::NodeId(1),
            "https://example.org/logo.png".to_owned(),
            false,
        );
        batch.targets.push(image.clone());
        assert!(batch.can_follow_stylesheet(&doc, base));
        assert!(!batch.can_follow_stylesheet(&html::parse("<img src=/logo.png>"), base));
        assert!(!batch.can_follow_stylesheet(
            &html::parse("<link rel=stylesheet href=https://cdn.example.org/a.css>"),
            base
        ));
        batch.targets.push((
            dom::NodeId(2),
            "https://example.org/other.png".into(),
            false,
        ));
        assert!(batch.can_follow_stylesheet(&doc, base));
        batch
            .targets
            .resize(MAX_CONCURRENT_IMAGE_FETCHES + 1, image);
        assert!(!batch.can_follow_stylesheet(&doc, base));
    }

    #[test]
    fn only_distinct_https_siblings_can_wait_for_socket_reuse() {
        let first = "https://example.org/a.css";
        assert!(can_share_https_connection(
            first,
            "https://example.org/b.css"
        ));
        for other in [
            first,
            "https://other.org/b.css",
            "https://example.org:444/b.css",
            "http://example.org/b.css",
        ] {
            assert!(!can_share_https_connection(first, other));
        }
        assert!(!can_share_https_connection(
            "http://example.org/a.css",
            "http://example.org/b.css"
        ));
    }

    fn serve_on_one_connection(
        responses: [(&'static str, &'static str); 2],
    ) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            drop(listener); // Only the original connection can serve the second request.
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            for (path, body) in responses {
                let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
                assert_eq!(lines.next().unwrap().split_whitespace().nth(1), Some(path));
                lines.take_while(|line| !line.is_empty()).for_each(drop);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        (base, server)
    }

    #[test]
    fn css_background_reuses_a_batch_image_connection() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="3"/>"#;
        let (base, server) = serve_on_one_connection([("/first.svg", svg), ("/tile.svg", svg)]);
        net::fetch_batch_image(&format!("{base}first.svg")).unwrap();
        let tile = BackgroundDownload::fetch(&format!("{base}tile.svg"), &RasterCache::default());
        server.join().unwrap();
        assert!(matches!(tile, Some(BackgroundDownload::Svg(bytes)) if bytes == svg.as_bytes()));
    }

    #[test]
    fn independent_sheet_reuses_the_document_connection() {
        let (base, server) =
            serve_on_one_connection([("/", "document"), ("/site.css", "p{color:red}")]);
        assert!(net::navigate_with_body(&base, None, None, &mut |_, _| {}).is_ok());
        let url = format!("{base}site.css");
        std::thread::scope(|scope| {
            let mut sheets = SheetParsers::new(scope);
            sheets.start_siblings(
                ["https://fonts.example.org/font.css", url.as_str()].into_iter(),
                &NavigationCss::default(),
                &SheetVisits::default(),
            );
            let response = sheets
                .downloads
                .remove(&url)
                .unwrap()
                .join()
                .unwrap()
                .unwrap();
            assert_eq!(response.body, b"p{color:red}");
        });
        server.join().unwrap();
    }

    #[test]
    fn concurrent_sheets_keep_import_order_and_share_the_linked_body() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            // Neither request can finish until both have reached the server.
            let mut requests = HashMap::new();
            for stream in listener.incoming().take(2).map(Result::unwrap) {
                let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
                let request = lines.next().unwrap();
                lines.take_while(|line| !line.is_empty()).for_each(drop);
                let path = request.split_whitespace().nth(1).unwrap();
                requests.insert(path.to_owned(), stream);
            }
            drop(listener);
            for (path, body) in [
                ("/b.css", ".b{color:blue}"),
                ("/a.css", "@import 'b.css';.a{color:red}"),
            ] {
                let mut stream = requests.remove(path).unwrap();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/css\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        let mut css = NavigationCss::default();
        let (sheets, notes) = css.collect(
            vec![
                StyleSource::External(format!("{base}a.css"), None, None),
                StyleSource::External(format!("{base}b.css"), Some("print".into()), None),
            ],
            &base,
        );
        server.join().unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        let order: Vec<_> = sheets
            .iter()
            .map(|s| (s.rules[0].selectors[0].as_str(), s.owner_media.as_deref()))
            .collect();
        assert_eq!(order, [(".b", None), (".a", None), (".b", Some("print"))]);
    }

    #[test]
    fn imports_beyond_the_first_download_window_overlap_in_source_order() {
        use std::io::{BufRead, BufReader, Write};
        use std::time::{Duration, Instant};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let count = SHEET_LOOKAHEAD + 3;
        let server = std::thread::spawn(move || {
            // Hold both requests beyond the initial window until they overlap.
            // Bound the wait so a serial implementation fails without hanging.
            listener.set_nonblocking(true).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut late = Vec::new();
            let respond = |mut stream: std::net::TcpStream, index| {
                let body = format!(".s{index}{{color:red}}");
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/css\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            };
            for _ in 0..count {
                let stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(Instant::now() < deadline, "imports did not overlap");
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(e) => panic!("{e}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
                let request = lines.next().unwrap();
                lines.take_while(|line| !line.is_empty()).for_each(drop);
                let index = request.split_whitespace().nth(1).unwrap()[1..]
                    .parse::<usize>()
                    .unwrap();
                if index >= count - 2 {
                    late.push((index, stream));
                } else {
                    respond(stream, index);
                }
            }
            assert_eq!(late.len(), 2);
            late.sort_by_key(|(index, _)| *index);
            for (index, stream) in late.into_iter().rev() {
                respond(stream, index);
            }
        });
        let imports = (0..count)
            .map(|i| format!("@import '{i}';"))
            .collect::<String>();
        let (sheets, notes) =
            NavigationCss::default().collect(vec![StyleSource::Inline(imports, None, None)], &base);
        server.join().unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        for (i, sheet) in sheets[..count].iter().enumerate() {
            assert_eq!(sheet.rules[0].selectors[0], format!(".s{i}"));
        }
    }

    #[test]
    fn unused_stylesheet_syntax_expires_after_one_intervening_page() {
        let mut css = NavigationCss::default();
        let base = "https://example.test/";
        css.reusable.insert(
            "small".into(),
            ("body{}".into(), css::Stylesheet::default()),
        );
        css.collect(vec![], base);
        assert!(css.previous.contains_key("small"));
        css.collect(vec![], base);
        assert!(css.previous.is_empty());
        css.reusable.insert(
            "large".into(),
            (" ".repeat(1024 * 1024).into(), css::Stylesheet::default()),
        );
        css.collect(vec![], base);
        assert!(css.previous.is_empty());
    }

    #[test]
    fn reuse_external_syntax_only_after_checking_each_current_body() {
        let base = "https://example.test/";
        let url = "https://example.test/a.css";
        let child = "https://example.test/b.css";
        let source = |media: &str| StyleSource::External(url.into(), Some(media.into()), None);
        let mut old = NavigationCss::default();
        let text: std::sync::Arc<str> = "@import 'b.css';.a{color:red}".into();
        old.bodies.insert(url.into(), text.clone());
        old.bodies.insert(child.into(), ".old{color:blue}".into());
        let (mut first, notes) = old.collect(vec![source("print")], base);
        assert!(notes.is_empty());
        let rules = first[1].rules.as_ptr();
        old.delivered
            .insert(dom::NodeId(1), (url.into(), url.into()));
        old.recycle(&mut first);
        let mut next = old.for_navigation();
        assert!(next.bodies.is_empty() && next.delivered.is_empty());
        // An intervening page with unrelated CSS must not evict the
        // matched syntax or carry over link events and fetched bytes.
        let (mut middle, _) = next.collect(
            vec![StyleSource::Inline("body{margin:0}".into(), None, None)],
            "https://other.test/",
        );
        next.recycle(&mut middle);
        let mut next = next.for_navigation();
        assert!(next.bodies.is_empty() && next.delivered.is_empty());
        next.bodies.insert(url.into(), text);
        next.bodies.insert(child.into(), ".new{color:green}".into());
        let (second, notes) = next.collect(
            vec![
                StyleSource::Inline("p{margin:0}".into(), None, None),
                source("screen"),
            ],
            base,
        );
        assert!(notes.is_empty());
        assert_eq!(second[1].rules[0].selectors[0], ".new");
        assert_eq!(second[2].rules.as_ptr(), rules);
        assert_eq!(second[2].owner_media.as_deref(), Some("screen"));
        assert!(next.reusable.is_empty());
    }

    #[test]
    fn conditional_imports_follow_the_full_path_across_theme_changes() {
        let mut css = NavigationCss::default();
        let base = "https://example.test/";
        css.bodies.insert(
            format!("{base}theme.css"),
            "@import 'ink.css' (prefers-color-scheme: dark);".into(),
        );
        css.bodies.insert(
            format!("{base}ink.css"),
            format!(
                "@import 'theme.css' screen; p {{color:blue}} /*{}*/",
                "x".repeat(PARALLEL_SHEET_BYTES)
            )
            .into(),
        );
        let doc = html::parse("<p>text");
        let p = (0..doc.len())
            .map(dom::NodeId)
            .find(|id| matches!(&doc.get(*id).data, dom::NodeData::Element(el) if el.tag == "p"))
            .unwrap();
        for owner in ["screen", "print"] {
            let (mut sheets, notes) = css.collect(
                vec![
                    StyleSource::Inline("p {color:red}".into(), None, None),
                    StyleSource::Inline(
                        "@import 'theme.css' print; @import 'theme.css' print, screen;".into(),
                        Some(owner.into()),
                        None,
                    ),
                ],
                base,
            );
            assert!(notes.is_empty(), "{notes:?}");
            assert_eq!(sheets.len(), 6);
            for dark in [false, true, false] {
                let (styles, _) = style::cascade_with_root_scheme(&doc, &sheets, dark);
                assert_eq!(
                    styles[&p].color,
                    if dark && owner == "screen" {
                        (0, 0, 255)
                    } else {
                        (255, 0, 0)
                    }
                );
            }
            css.recycle(&mut sheets);
        }
    }

    #[test]
    fn large_sheets_preserve_import_order_media_and_base_on_refresh() {
        let mut css = NavigationCss::default();
        let base = "https://example.test/page";
        let pad = format!("/*{}*/", "x".repeat(PARALLEL_SHEET_BYTES));
        let url = "https://example.test/css/a.css";
        let child = "https://example.test/css/b.css";
        css.bodies.insert(
            url.into(),
            format!("@import 'b.css';{pad}.a{{color:red}}").into(),
        );
        css.bodies.insert(
            child.into(),
            format!("@import 'a.css';{pad}.b{{color:blue}}").into(),
        );
        for last in [".last", ".changed"] {
            let (sheets, notes) = css.collect(
                vec![
                    StyleSource::Inline(".first{color:green}".into(), None, None),
                    StyleSource::External(url.into(), Some("screen".into()), None),
                    StyleSource::Inline(
                        format!("@import 'css/b.css';{pad}{last}{{color:red}}"),
                        Some("print".into()),
                        None,
                    ),
                ],
                base,
            );
            assert!(notes.is_empty(), "{notes:?}");
            let order: Vec<_> = sheets
                .iter()
                .map(|s| {
                    (
                        s.rules[0].selectors[0].as_str(),
                        s.owner_media.as_deref(),
                        s.rules[0].base_url.as_deref(),
                    )
                })
                .collect();
            assert_eq!(
                order,
                [
                    (".first", None, Some(base)),
                    (".b", Some("screen"), Some(child)),
                    (".a", Some("screen"), Some(url)),
                    (".a", Some("print"), Some(url)),
                    (".b", Some("print"), Some(child)),
                    (last, Some("print"), Some(base)),
                ]
            );
        }
    }
}
